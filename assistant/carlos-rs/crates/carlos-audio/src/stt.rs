//! Cliente híbrido de transcripción de voz a texto (STT).
//!
//! Envía audio a `whisper-server` local por HTTP y usa `whisper-cli` vía `memfd` como respaldo sin escribir WAV temporales en disco.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use serde_json::Value;
use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const DEFAULT_WHISPER_URL: &str = "http://127.0.0.1:8178/inference";
pub const DEFAULT_PROMPT: &str = "Transcripción en español peruano. Nombres propios: Carlos, Zen, Firefox, Brave, Kitty, Nemo, VS Code, Steam, Hyprland, Lima, Arequipa, Misti, Perú, OpenCode, Classroom, Gmail, compiladores, gramática, analizador sintáctico.";

#[derive(Debug, Clone, PartialEq)]
pub struct WavMetrics {
    pub duration_sec: f64,
    pub peak_dbfs: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SttStrategy {
    pub model: PathBuf,
    pub use_server: bool,
    pub anti_clip: bool,
    pub duration_sec: f64,
    pub peak_dbfs: f64,
    pub reason: &'static str,
}

fn home_dir() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/home/usuario".into()))
}

pub fn default_base_model() -> PathBuf {
    home_dir().join(".local/share/dictado/models/ggml-base-q5_1.bin")
}

pub fn default_small_model() -> PathBuf {
    home_dir().join(".local/share/dictado/models/ggml-small-q5_1.bin")
}

pub fn default_vad_model() -> PathBuf {
    home_dir().join(".local/share/dictado/models/ggml-silero-v5.1.2.bin")
}

/// Inspect duration (sec) and peak dBFS of a 16-bit PCM WAV file.
pub fn inspect_wav_metrics(wav_bytes: &[u8]) -> WavMetrics {
    if wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
        return WavMetrics {
            duration_sec: 0.0,
            peak_dbfs: -90.0,
        };
    }
    let channels = u16::from_le_bytes([wav_bytes[22], wav_bytes[23]]).max(1) as f64;
    let sample_rate = u32::from_le_bytes([wav_bytes[24], wav_bytes[25], wav_bytes[26], wav_bytes[27]]).max(1) as f64;
    let bits_per_sample = u16::from_le_bytes([wav_bytes[34], wav_bytes[35]]);

    // Locate `data` chunk
    let mut pos = 12usize;
    let mut data_slice: &[u8] = &[];
    while pos + 8 <= wav_bytes.len() {
        let id = &wav_bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            wav_bytes[pos + 4],
            wav_bytes[pos + 5],
            wav_bytes[pos + 6],
            wav_bytes[pos + 7],
        ]) as usize;
        let start = pos + 8;
        let end = start.saturating_add(size).min(wav_bytes.len());
        if id == b"data" {
            data_slice = &wav_bytes[start..end];
            break;
        }
        pos = end + (size & 1);
    }

    if bits_per_sample != 16 || data_slice.is_empty() {
        return WavMetrics {
            duration_sec: 0.0,
            peak_dbfs: -90.0,
        };
    }

    let n_samples = data_slice.len() / 2;
    let duration_sec = (n_samples as f64) / (sample_rate * channels);
    let mut peak: i32 = 0;
    for chunk in data_slice.chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as i32;
        let a = s.abs();
        if a > peak {
            peak = a;
        }
    }
    let peak_dbfs = if peak <= 0 {
        -90.0
    } else {
        20.0 * ((peak as f64) / 32768.0).log10()
    };
    WavMetrics {
        duration_sec,
        peak_dbfs,
    }
}

/// Append `pad_sec` of trailing silence to a 16-bit mono 16kHz WAV in memory.
pub fn pad_wav_bytes(wav_bytes: &[u8], pad_sec: f64) -> Vec<u8> {
    if pad_sec <= 0.0 || wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" {
        return wav_bytes.to_vec();
    }
    let sample_rate = u32::from_le_bytes([wav_bytes[24], wav_bytes[25], wav_bytes[26], wav_bytes[27]]).max(1);
    let block_align = u16::from_le_bytes([wav_bytes[32], wav_bytes[33]]).max(2) as usize;
    let pad_len = ((sample_rate as f64 * pad_sec) as usize) * block_align;

    let mut out = Vec::with_capacity(wav_bytes.len() + pad_len);
    out.extend_from_slice(wav_bytes);
    out.resize(wav_bytes.len() + pad_len, 0u8);

    // Update RIFF chunk size
    let riff_size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&riff_size.to_le_bytes());

    // Update `data` chunk size
    let mut pos = 12usize;
    while pos + 8 <= wav_bytes.len() {
        let id = &wav_bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            wav_bytes[pos + 4],
            wav_bytes[pos + 5],
            wav_bytes[pos + 6],
            wav_bytes[pos + 7],
        ]);
        if id == b"data" {
            let new_size = size.saturating_add(pad_len as u32);
            out[pos + 4..pos + 8].copy_from_slice(&new_size.to_le_bytes());
            break;
        }
        pos = pos + 8 + (size as usize) + ((size as usize) & 1);
    }
    out
}

/// Select base (fast) vs small (long >4.5s or clipped >=-1.0 dBFS) STT strategy.
pub fn select_stt_strategy(
    wav_bytes: &[u8],
    explicit_model: Option<&Path>,
    auto_hybrid: bool,
) -> SttStrategy {
    let metrics = inspect_wav_metrics(wav_bytes);
    let force = std::env::var("ASISTENTE_WHISPER_FORCE_MODEL").ok().as_deref() == Some("1");
    let base_model = explicit_model
        .map(PathBuf::from)
        .or_else(|| std::env::var("ASISTENTE_WHISPER_MODEL").ok().map(PathBuf::from))
        .unwrap_or_else(default_base_model);
    let small_model = default_small_model();

    if auto_hybrid && !force && small_model.is_file() {
        let is_clipped = metrics.peak_dbfs >= -1.0;
        let is_long = metrics.duration_sec > 4.5;
        if is_long || is_clipped {
            return SttStrategy {
                model: small_model,
                use_server: false,
                anti_clip: is_clipped,
                duration_sec: metrics.duration_sec,
                peak_dbfs: metrics.peak_dbfs,
                reason: if is_clipped { "clipped" } else { "long_audio" },
            };
        }
    }

    SttStrategy {
        model: base_model,
        use_server: true,
        anti_clip: false,
        duration_sec: metrics.duration_sec,
        peak_dbfs: metrics.peak_dbfs,
        reason: "short_clean",
    }
}

/// Apply `highpass=f=80,alimiter=limit=0.9` in RAM via `ffmpeg pipe:0 -> pipe:1`.
pub fn apply_anti_clip_ffmpeg_pipe(wav_bytes: &[u8]) -> Vec<u8> {
    let Ok(mut child) = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-i",
            "pipe:0",
            "-af",
            "highpass=f=80,alimiter=limit=0.9",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-f",
            "wav",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return wav_bytes.to_vec();
    };
    let stdin_opt = child.stdin.take();
    let out_res = std::thread::scope(|s| {
        if let Some(mut stdin) = stdin_opt {
            s.spawn(move || {
                let _ = stdin.write_all(wav_bytes);
            });
        }
        child.wait_with_output()
    });
    match out_res {
        Ok(out) if out.status.success() && !out.stdout.is_empty() => out.stdout,
        _ => wav_bytes.to_vec(),
    }
}

fn build_multipart(wav_bytes: &[u8], filename: &str, prompt: &str) -> (Vec<u8>, String) {
    let boundary = format!("----carlosrs{}", carlos_types::monotonic_ms());
    let mut body = Vec::with_capacity(wav_bytes.len() + 512);
    for (k, v) in [
        ("language", "es"),
        ("response_format", "json"),
        ("temperature", "0.0"),
        ("prompt", prompt),
    ] {
        if !v.is_empty() {
            let _ = write!(
                body,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
            );
        }
    }
    let _ = write!(
        body,
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: audio/wav\r\n\r\n"
    );
    body.extend_from_slice(wav_bytes);
    let _ = write!(body, "\r\n--{boundary}--\r\n");
    (body, boundary)
}

pub fn transcribe_wav_bytes_server(
    wav_bytes: &[u8],
    filename: &str,
    url: Option<&str>,
    prompt: &str,
) -> Result<String, String> {
    let target = url
        .map(str::to_string)
        .or_else(|| std::env::var("CARLOS_WHISPER_URL").ok())
        .unwrap_or_else(|| DEFAULT_WHISPER_URL.to_string());
    let (body, boundary) = build_multipart(wav_bytes, filename, prompt);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build();
    let resp = agent
        .post(&target)
        .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(&body)
        .map_err(|e| format!("whisper-server error: {e}"))?;
    let val: Value = resp
        .into_json()
        .map_err(|e| format!("whisper-server JSON inválido: {e}"))?;
    let text = val
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Ok(text)
}

/// Fallback transcription via `libc::memfd_create` + `/proc/self/fd/<fd>` to `/usr/bin/whisper-cli`.
pub fn transcribe_wav_bytes_cli(
    wav_bytes: &[u8],
    model: Option<&Path>,
    prompt: &str,
) -> Result<String, String> {
    let cname = CString::new("carlos_stt").unwrap();
    // SAFETY: valid C string and flags=0 (not CLOEXEC so child inherits fd).
    let fd = unsafe { libc::memfd_create(cname.as_ptr(), 0) };
    if fd < 0 {
        return Err("No pude crear memfd para whisper-cli.".into());
    }

    let result = (|| {
        // Write all bytes into memfd
        let mut written = 0usize;
        while written < wav_bytes.len() {
            // SAFETY: valid fd and buffer slice.
            let n = unsafe {
                libc::write(
                    fd,
                    wav_bytes[written..].as_ptr() as *const libc::c_void,
                    wav_bytes.len() - written,
                )
            };
            if n <= 0 {
                return Err("Error escribiendo WAV en memfd.".into());
            }
            written += n as usize;
        }
        // SAFETY: rewind fd to start.
        unsafe {
            libc::lseek(fd, 0, libc::SEEK_SET);
        }

        let mem_path = format!("/proc/self/fd/{fd}");
        let model_path = model.map(PathBuf::from).unwrap_or_else(default_base_model);
        let vad_path = default_vad_model();

        let mut cmd = Command::new("/usr/bin/whisper-cli");
        cmd.args([
            "-m",
            &model_path.display().to_string(),
            "-f",
            &mem_path,
            "-l",
            "es",
            "-t",
            "4",
            "-nt",
            "-np",
            "-sns",
        ]);
        if !prompt.is_empty() {
            cmd.args(["--prompt", prompt]);
        }
        if vad_path.is_file() {
            cmd.args([
                "--vad",
                "-vm",
                &vad_path.display().to_string(),
                "--vad-speech-pad-ms",
                "100",
            ]);
        }
        let out = cmd
            .output()
            .map_err(|e| format!("Error ejecutando whisper-cli: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "whisper-cli falló: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "))
    })();

    // SAFETY: close memfd owned by this function.
    unsafe {
        libc::close(fd);
    }
    result
}

pub fn transcribe_file(
    wav_path: &Path,
    url: Option<&str>,
    model: Option<&Path>,
    prompt: &str,
    auto_hybrid: Option<bool>,
) -> Result<(String, &'static str), String> {
    let raw = fs::read(wav_path).map_err(|e| format!("No pude leer WAV: {e}"))?;
    let use_hybrid = auto_hybrid.unwrap_or(url.is_none() && model.is_none());
    let strategy = select_stt_strategy(&raw, model, use_hybrid);
    let padded = pad_wav_bytes(&raw, 0.25);

    if !strategy.use_server {
        let audio = if strategy.anti_clip {
            apply_anti_clip_ffmpeg_pipe(&padded)
        } else {
            padded
        };
        let text = transcribe_wav_bytes_cli(&audio, Some(&strategy.model), prompt)?;
        return Ok((text, "cli_hybrid"));
    }

    let fname = wav_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("audio.wav");
    if let Ok(text) = transcribe_wav_bytes_server(&padded, fname, url, prompt) {
        return Ok((text, "server"));
    }
    let text = transcribe_wav_bytes_cli(&padded, Some(&strategy.model), prompt)?;
    Ok((text, "cli"))
}
