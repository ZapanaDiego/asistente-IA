//! Tipos de dominio y utilidades compartidas de Carlos.
//!
//! Define modelos de mensajes, decisiones de enrutamiento, tareas, normalización básica de texto (`fold_text`) y contratos comunes reutilizados por todos los crates del asistente.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

// ---------------------------------------------------------------------------
// Domain models (100% JSON compatible with Python models.py / intenciones.py / acciones.py)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntentStep {
    pub ruta: String,
    pub accion: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IntentResult {
    pub estado: String,
    #[serde(default)]
    pub pasos: Vec<IntentStep>,
    #[serde(default)]
    pub aclaracion: String,
    #[serde(default)]
    pub accion: String,
    #[serde(default)]
    pub argumento: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub estado: String,
    #[serde(default)]
    pub mensaje_voz: String,
    #[serde(default = "default_true")]
    pub cerrar_notice: bool,
    #[serde(default)]
    pub delegate_prompt: String,
    #[serde(default)]
    pub delegate_route: String,
    #[serde(default)]
    pub detalle_log: String,
    #[serde(default)]
    pub notice_dismissed: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteDecision {
    pub route: String,
    pub normalized_text: String,
    pub reason: String,
    #[serde(default)]
    pub target_course: String,
    #[serde(default)]
    pub should_background: bool,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CoordinationResult {
    pub status: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub route: String,
    #[serde(default)]
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub job_id: String,
    pub status: String,
    pub prompt: String,
    pub created_ms: u64,
    pub updated_ms: u64,
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub pgid: u32,
    #[serde(default)]
    pub output_path: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SemanticMatch {
    pub intent: String,
    pub score: f32,
    #[serde(default)]
    pub params: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgendaEvent {
    pub id: i64,
    pub source: String,
    pub title: String,
    pub start_ts: i64,
    pub end_ts: Option<i64>,
    pub all_day: bool,
    pub category: String,
    pub location: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeeklyClass {
    pub id: i64,
    pub weekday: i32,
    pub start_min: i32,
    pub end_min: i32,
    pub title: String,
    pub location: String,
    pub category: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcademicTask {
    pub id: i64,
    pub source: String,
    pub title: String,
    pub course: String,
    pub due_ts: Option<i64>,
    pub status: String,
    pub priority: i32,
    pub item_type: String,
    pub author: String,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudyTimerStatus {
    pub active: bool,
    pub label: String,
    pub start_ts: Option<i64>,
    pub elapsed_sec: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractionResult {
    pub path: String,
    pub format_name: String,
    pub text: String,
    pub pages_or_slides: usize,
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailSummary {
    pub id: String,
    pub thread_id: String,
    pub from: String,
    pub subject: String,
    pub date: String,
    pub snippet: String,
    pub unread: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailThreadMessage {
    pub id: String,
    pub from: String,
    pub to: String,
    pub date: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailThread {
    pub thread_id: String,
    pub subject: String,
    pub messages: Vec<MailThreadMessage>,
}

// ---------------------------------------------------------------------------
// Core utilities
// ---------------------------------------------------------------------------

/// Return monotonic clock timestamp in milliseconds (`CLOCK_MONOTONIC`).
pub fn monotonic_ms() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid mutable pointer to a `libc::timespec`.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc != 0 {
        return 0;
    }
    let secs = ts.tv_sec.max(0) as u64;
    let nsecs = ts.tv_nsec.max(0) as u64;
    secs.saturating_mul(1_000)
        .saturating_add(nsecs / 1_000_000)
}

/// Return America/Lima timezone.
pub fn lima_tz() -> Tz {
    chrono_tz::America::Lima
}

/// Return current datetime in America/Lima.
pub fn now_lima() -> DateTime<Tz> {
    Utc::now().with_timezone(&lima_tz())
}

/// Normalize text: NFD decompose, strip combining marks, lowercase, collapse whitespace.
pub fn fold_text(input: &str) -> String {
    let mut cleaned = String::with_capacity(input.len());
    for ch in input.nfd() {
        if !unicode_normalization::char::is_combining_mark(ch) {
            for lc in ch.to_lowercase() {
                cleaned.push(lc);
            }
        }
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Atomically write bytes to `target` with `0o600` permissions using a `.tmp` sibling + `rename`.
/// Preserves symlinks by resolving `canonicalize(target)` when `target` already exists.
pub fn atomic_write_0600(target: &Path, bytes: &[u8]) -> io::Result<PathBuf> {
    let real_target = if target.exists() {
        fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf())
    } else {
        target.to_path_buf()
    };

    if let Some(parent) = real_target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let file_name = real_target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("carlos");
    let tmp_path = real_target.with_file_name(format!("{file_name}.tmp"));

    let mut fh = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&tmp_path)?;
    fh.write_all(bytes)?;
    fh.sync_all()?;
    drop(fh);

    fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp_path, &real_target)?;
    Ok(real_target)
}

/// Detect ACPI power profile mapped to Carlos standard names (`power-saver`, `balanced`, `performance`).
pub fn detect_power_profile() -> String {
    let raw = fs::read_to_string("/sys/firmware/acpi/platform_profile")
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    match raw.as_str() {
        "low-power" | "power-saver" | "quiet" => "power-saver".to_string(),
        "balanced" | "balanced-performance" => "balanced".to_string(),
        "performance" => "performance".to_string(),
        "" => "balanced".to_string(),
        other => other.to_string(),
    }
}

/// Append a single JSONL trace event to `trazas.jsonl`.
pub fn emit_trace(trace_file: &Path, event: &str, fields: &Value) -> io::Result<()> {
    if let Some(parent) = trace_file.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut obj = Map::new();
    obj.insert("ts_ms".to_string(), Value::from(monotonic_ms()));
    obj.insert("evento".to_string(), Value::from(event));
    obj.insert("perfil_energia".to_string(), Value::from(detect_power_profile()));
    if let Some(map) = fields.as_object() {
        for (k, v) in map {
            obj.insert(k.clone(), v.clone());
        }
    }
    let line = serde_json::to_string(&Value::Object(obj))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let mut fh = OpenOptions::new()
        .create(true)
        .append(true)
        .open(trace_file)?;
    writeln!(fh, "{line}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn test_fold_text_and_monotonic_ms() {
        assert_eq!(fold_text("  ¿Qué   hora  ES,  Compiladores? "), "¿que hora es, compiladores?");
        let t1 = monotonic_ms();
        let t2 = monotonic_ms();
        assert!(t2 >= t1);
    }

    #[test]
    fn test_action_result_json_roundtrip() {
        let res = ActionResult {
            estado: "confirmada".into(),
            mensaje_voz: "Son las 10:00.".into(),
            cerrar_notice: true,
            delegate_prompt: String::new(),
            delegate_route: String::new(),
            detalle_log: "time_now".into(),
            notice_dismissed: false,
        };
        let s = serde_json::to_string(&res).unwrap();
        let parsed: ActionResult = serde_json::from_str(&s).unwrap();
        assert_eq!(res, parsed);
    }

    #[test]
    fn test_atomic_write_preserves_symlink() {
        let dir = std::env::temp_dir().join(format!("carlos_types_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.txt");
        let link = dir.join("link.txt");
        fs::write(&real, b"inicial").unwrap();
        let _ = symlink(&real, &link);

        let written = atomic_write_0600(&link, b"actualizado").unwrap();
        assert_eq!(written, fs::canonicalize(&real).unwrap());
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "actualizado");
        let mode = fs::metadata(&real).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
