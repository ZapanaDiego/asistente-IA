//! Máquina de estados de escucha por palabra clave.
//!
//! Detecta la frase de activación, controla transiciones de escucha/procesamiento y evita auto-activaciones mientras Carlos habla.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_types::{atomic_write_0600, fold_text, monotonic_ms};
use regex::Regex;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

pub const CONTINUATION_WINDOW_MS: u64 = 1_800;
pub const POST_TTS_COOLDOWN_MS: u64 = 250;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerState {
    Apagado,
    Espera,
    VentanaContinuacion,
    Capturando,
    Despachando,
    Inhibido,
}

impl ListenerState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Apagado => "apagado",
            Self::Espera => "espera",
            Self::VentanaContinuacion => "ventana_continuacion",
            Self::Capturando => "capturando",
            Self::Despachando => "despachando",
            Self::Inhibido => "inhibido",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeAction {
    Cancel,
    WakeOnly,
    Command(String),
    Ignore,
}

fn is_cancel_phrase(folded: &str) -> bool {
    matches!(
        folded,
        "para"
            | "parate"
            | "callate"
            | "deja de hablar"
            | "silencio"
            | "cancela"
            | "cancelar"
            | "detente"
            | "basta"
    )
}

pub fn extract_wake_command(text: &str, in_continuation: bool) -> WakeAction {
    static PUNCT_RE: OnceLock<Regex> = OnceLock::new();
    static WAKE_RE: OnceLock<Regex> = OnceLock::new();

    let punct = PUNCT_RE.get_or_init(|| Regex::new(r#"[,;:¡!¿?…"'«»()\[\]—–.]+"#).unwrap());
    let wake = WAKE_RE.get_or_init(|| Regex::new(r"^(?:(?:oye|hola|ey|eh)\s+)?carlos\b(?:\s+(.*))?$").unwrap());

    let folded = fold_text(&punct.replace_all(text, " "));
    if folded.is_empty() {
        return WakeAction::Ignore;
    }
    if is_cancel_phrase(&folded) {
        return WakeAction::Cancel;
    }

    if let Some(caps) = wake.captures(&folded) {
        let rest = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        if rest.is_empty() {
            return WakeAction::WakeOnly;
        }
        if is_cancel_phrase(rest) {
            return WakeAction::Cancel;
        }
        return WakeAction::Command(rest.to_string());
    }

    if in_continuation {
        return WakeAction::Command(text.trim().to_string());
    }
    WakeAction::Ignore
}

pub fn write_state_atomic(state_dir: &Path, state: ListenerState, reason: &str) -> std::io::Result<()> {
    let payload = json!({
        "estado": state.as_str(),
        "razon": reason,
        "pid": std::process::id(),
        "ts_ms": monotonic_ms(),
    });
    let mut s = serde_json::to_string(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    s.push('\n');
    atomic_write_0600(&state_dir.join("escucha.state.json"), s.as_bytes())?;
    Ok(())
}

pub fn pid_file_alive(path: &Path) -> bool {
    let Ok(raw) = fs::read_to_string(path) else {
        return false;
    };
    let Ok(pid) = raw.trim().parse::<i32>() else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    // SAFETY: signal 0 probes existence.
    unsafe { libc::kill(pid, 0) == 0 }
}

pub fn default_mic_muted() -> bool {
    Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .output()
        .ok()
        .map(|out| String::from_utf8_lossy(&out.stdout).contains("[MUTED]"))
        .unwrap_or(false)
}
