//! Segmentador de frases en español y cliente streaming del LLM actual (`agy`).
//!
//! Divide la salida en streaming respetando abreviaturas, decimales y bloques de código para voz; base que será migrada al trait intercambiable `LlmExecutor`.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use regex::Regex;
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

pub const DEFAULT_AGY_MODEL: &str = "gemini-4-hydrogen-low";

const ABBREVIATIONS: &[&str] = &[
    "sr.", "sra.", "dr.", "dra.", "ing.", "lic.", "etc.", "pág.", "pag.", "aprox.", "ej.",
];

fn is_valid_boundary(pending: &str, end_pos: usize) -> bool {
    let prefix = &pending[..end_pos];
    let Some(last_tok) = prefix.split_whitespace().last() else {
        return false;
    };
    let lower = last_tok.to_lowercase();
    if ABBREVIATIONS.contains(&lower.as_str()) {
        return false;
    }
    if let Some(num) = lower.strip_suffix('.') {
        if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
            let line_prefix = prefix.rsplit('\n').next().unwrap_or("").trim();
            if line_prefix == last_tok {
                return false;
            }
        }
    }
    true
}

/// Incremental Spanish phrase segmenter preserving abbreviations, decimals, numbered lists, and code blocks.
#[derive(Default)]
pub struct PhraseSegmenter {
    pending: String,
}

impl PhraseSegmenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        static BOUNDARY_RE: OnceLock<Regex> = OnceLock::new();
        let boundary_re = BOUNDARY_RE.get_or_init(|| Regex::new(r"[.!?…]\s|\n").unwrap());

        self.pending.push_str(chunk);
        let mut emitted = Vec::new();

        loop {
            if self.pending.starts_with("```") {
                if let Some(close_rel) = self.pending[3..].find("```") {
                    let mut end_idx = 3 + close_rel + 3;
                    if self.pending.as_bytes().get(end_idx) == Some(&b'\n') {
                        end_idx += 1;
                    }
                    let phrase = self.pending[..end_idx].trim().to_string();
                    self.pending = self.pending[end_idx..].trim_start().to_string();
                    if !phrase.is_empty() {
                        emitted.push(phrase);
                    }
                    continue;
                }
                break;
            }

            let fence_count = self.pending.matches("```").count();
            if fence_count % 2 == 1 {
                break;
            }

            let mut found_end = None;
            for m in boundary_re.find_iter(&self.pending) {
                let end = if m.as_str() == "\n" {
                    m.end()
                } else {
                    // Exclude the trailing whitespace after punctuation
                    m.end() - 1
                };
                if is_valid_boundary(&self.pending, end) {
                    found_end = Some(end);
                    break;
                }
            }

            let Some(end) = found_end else { break };
            let phrase = self.pending[..end].trim().to_string();
            self.pending = self.pending[end..].trim_start().to_string();
            if !phrase.is_empty() {
                emitted.push(phrase);
            }
        }
        emitted
    }

    pub fn finish(&mut self) -> Option<String> {
        let tail = self.pending.trim().to_string();
        self.pending.clear();
        if tail.is_empty() { None } else { Some(tail) }
    }
}

/// Stream phrases from `agy --output-format stream-json`, honoring mid-stream cancellation.
pub fn stream_agy_phrases<F>(
    prompt: &str,
    context: &str,
    state_dir: Option<&Path>,
    req_id: Option<&str>,
    mut on_phrase: F,
) -> Result<String, i32>
where
    F: FnMut(&str),
{
    let agy_bin = std::env::var("CARLOS_AGY_BIN").unwrap_or_else(|_| "agy".into());
    let model = std::env::var("CARLOS_GEMINI_MODEL").unwrap_or_else(|_| DEFAULT_AGY_MODEL.into());
    let full_prompt = if context.trim().is_empty() {
        format!("[MODO VOZ · RUTA 2 CONVERSACIONAL]\n\nConsulta actual:\n{prompt}")
    } else {
        format!("[MODO VOZ · RUTA 2 CONVERSACIONAL]\n\nHistorial reciente:\n{context}\n\nConsulta actual:\n{prompt}")
    };

    let mut child = Command::new(&agy_bin)
        .args([
            "--output-format",
            "stream-json",
            "--model",
            &model,
            "--disable-slash-commands",
            &format!("--print={full_prompt}"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| 1)?;

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return Err(1);
    };

    let mut seg = PhraseSegmenter::new();
    let mut full_text = String::new();
    let mut emitted_delta = false;

    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let (Some(sd), Some(rid)) = (state_dir, req_id) {
            if carlos_control::is_cancelled(sd, rid) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(3);
            }
        }
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match frame.get("event").and_then(Value::as_str) {
            Some("step_update") => {
                let su = &frame["step_update"];
                if su.get("step_type").and_then(Value::as_str) == Some("agent_response") {
                    if let Some(delta) = su.get("text_delta").and_then(Value::as_str) {
                        emitted_delta = true;
                        full_text.push_str(delta);
                        for phrase in seg.push(delta) {
                            on_phrase(&phrase);
                        }
                    }
                }
            }
            Some("result") if !emitted_delta => {
                if let Some(resp) = frame["result"].get("response").and_then(Value::as_str) {
                    full_text.push_str(resp);
                    for phrase in seg.push(resp) {
                        on_phrase(&phrase);
                    }
                }
            }
            _ => {}
        }
    }

    if let Some(tail) = seg.finish() {
        on_phrase(&tail);
    }
    let status = child.wait().map_err(|_| 1)?;
    if !status.success() {
        return Err(1);
    }
    Ok(full_text)
}
