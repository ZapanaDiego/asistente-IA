//! Dual reminder & focus store (`tareas.db` + symlink-preserving `recuerdos.md` sync)
//! and context-aware grouped delivery (`concentracion > juego > video > normal`).
//!
//! Zero destructive filesystem operations (`atomic_write_0600` + `flock` + `SHA-256` optimistic check).

use crate::agenda::{expand_tilde, home_dir, is_dry_dispatch, record_dry_dispatch};
use carlos_types::{atomic_write_0600, fold_text, lima_tz, ActionResult};
use chrono::{NaiveDate, TimeZone, Utc};
use regex::Regex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const GAME_CLASS_PREFIXES: &[&str] = &["steam_app_"];
const GAME_CLASSES: &[&str] = &["gamescope", "lutris", "heroic", "retroarch"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReminderItem {
    pub id: i64,
    pub title: String,
    pub due: i64,
    pub priority: i32,
    pub delivered: Option<i64>,
    pub source: String,
    pub source_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkdownWriteResult {
    pub real_path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveryReport {
    pub context: String,
    pub delivered: usize,
    pub message: String,
    pub ids: Vec<i64>,
}

fn month_es_number(folded_month: &str) -> Option<u32> {
    match folded_month {
        "enero" => Some(1),
        "febrero" => Some(2),
        "marzo" => Some(3),
        "abril" => Some(4),
        "mayo" => Some(5),
        "junio" => Some(6),
        "julio" => Some(7),
        "agosto" => Some(8),
        "septiembre" | "setiembre" => Some(9),
        "octubre" => Some(10),
        "noviembre" => Some(11),
        "diciembre" => Some(12),
        _ => None,
    }
}

fn date_es_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(\d{1,2})\s+de\s+([a-záéíóú]+)\s+de\s+(\d{4})").expect("valid date regex")
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn default_db_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("CARLOS_TASKS_DB") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = expand_tilde(trimmed);
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
            return p;
        }
    }
    let dir = std::env::var("CARLOS_STATE_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| expand_tilde(&s))
        .unwrap_or_else(|| home_dir().join(".local/state/carlos"));
    let _ = fs::create_dir_all(&dir);
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    dir.join("tareas.db")
}

fn migrate_schema(conn: &Connection) -> rusqlite::Result<()> {
    let mut rem_cols = HashSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(reminders)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        for col in rows.flatten() {
            rem_cols.insert(col);
        }
    }
    if !rem_cols.contains("priority") {
        conn.execute(
            "ALTER TABLE reminders ADD COLUMN priority INTEGER NOT NULL DEFAULT 2",
            [],
        )?;
    }
    if !rem_cols.contains("source") {
        conn.execute(
            "ALTER TABLE reminders ADD COLUMN source TEXT NOT NULL DEFAULT 'timer'",
            [],
        )?;
    }
    if !rem_cols.contains("source_key") {
        conn.execute(
            "ALTER TABLE reminders ADD COLUMN source_key TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }

    let mut focus_cols = HashSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(focus)")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
        for col in rows.flatten() {
            focus_cols.insert(col);
        }
    }
    if !focus_cols.contains("label") {
        conn.execute(
            "ALTER TABLE focus ADD COLUMN label TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

pub fn open_tasks(path: Option<&Path>) -> Result<Connection, String> {
    let db_path = path.map(Path::to_path_buf).unwrap_or_else(default_db_path);
    if let Some(parent) = db_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("Error creando directorio DB: {e}"))?;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let conn = Connection::open(&db_path).map_err(|e| format!("Error abriendo tareas.db: {e}"))?;
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS reminders (
            id INTEGER PRIMARY KEY,
            title TEXT NOT NULL,
            due INTEGER NOT NULL,
            priority INTEGER NOT NULL DEFAULT 2,
            delivered INTEGER,
            completed INTEGER,
            source TEXT NOT NULL DEFAULT 'timer',
            source_key TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS focus (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            until_time INTEGER NOT NULL,
            label TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        ",
    )
    .map_err(|e| format!("Error inicializando esquema tareas.db: {e}"))?;
    migrate_schema(&conn).map_err(|e| format!("Error migrando tareas.db: {e}"))?;
    Ok(conn)
}

pub fn get_meta(conn: &Connection, key: &str, default: &str) -> String {
    conn.query_row(
        "SELECT value FROM meta WHERE key = ?1",
        params![key],
        |row| row.get::<_, String>(0),
    )
    .unwrap_or_else(|_| default.to_string())
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )
    .map(|_| ())
    .map_err(|e| format!("Error guardando meta {key}: {e}"))
}

pub fn add_reminder(
    conn: &Connection,
    minutes: i64,
    title: &str,
    now: Option<i64>,
    priority: i32,
    source: &str,
    source_key: &str,
) -> Result<i64, String> {
    let ts = now.unwrap_or_else(|| Utc::now().timestamp());
    let due = ts + minutes * 60;
    conn.execute(
        "INSERT INTO reminders(title, due, priority, source, source_key) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![title.trim(), due, priority, source, source_key],
    )
    .map_err(|e| format!("Error insertando recordatorio: {e}"))?;
    Ok(conn.last_insert_rowid())
}

pub fn set_focus(
    conn: &Connection,
    minutes: i64,
    now: Option<i64>,
    label: &str,
) -> Result<i64, String> {
    let ts = now.unwrap_or_else(|| Utc::now().timestamp());
    let until = if minutes > 0 { ts + minutes * 60 } else { 0 };
    conn.execute(
        "INSERT INTO focus(id, until_time, label) VALUES (1, ?1, ?2) \
         ON CONFLICT(id) DO UPDATE SET until_time=excluded.until_time, label=excluded.label",
        params![until, label],
    )
    .map_err(|e| format!("Error actualizando modo concentración: {e}"))?;
    Ok(until)
}

pub fn start_focus(
    conn: &Connection,
    minutes: i64,
    now: Option<i64>,
    label: &str,
) -> Result<i64, String> {
    set_focus(conn, minutes.max(1), now, label)
}

pub fn stop_focus(conn: &Connection, now: Option<i64>) -> Result<i64, String> {
    set_focus(conn, 0, now, "")
}

pub fn list_pending(conn: &Connection) -> Result<Vec<ReminderItem>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id, title, due, priority, delivered, source, source_key \
             FROM reminders WHERE completed IS NULL ORDER BY priority ASC, due ASC, id ASC",
        )
        .map_err(|e| format!("Error preparando list_pending: {e}"))?;

    let rows = stmt
        .query_map([], |r| {
            Ok(ReminderItem {
                id: r.get(0)?,
                title: r.get(1)?,
                due: r.get(2)?,
                priority: r.get(3)?,
                delivered: r.get(4)?,
                source: r.get(5)?,
                source_key: r.get(6)?,
            })
        })
        .map_err(|e| format!("Error listando recordatorios: {e}"))?;

    let mut out = Vec::new();
    for item in rows {
        out.push(item.map_err(|e| format!("Fila inválida en reminders: {e}"))?);
    }
    Ok(out)
}

/// Alias matching Python `tareas.list_active`.
pub fn list_active(conn: &Connection) -> Result<Vec<ReminderItem>, String> {
    list_pending(conn)
}

fn resolve_target_id(
    conn: &Connection,
    task_id: Option<i64>,
    query: &str,
) -> Result<i64, String> {
    if let Some(id) = task_id {
        return Ok(id);
    }

    let q = fold_text(query);
    if !q.is_empty() {
        let mut stmt = conn
            .prepare(
                "SELECT id, title FROM reminders WHERE completed IS NULL ORDER BY delivered DESC, due ASC, id ASC",
            )
            .map_err(|e| format!("SQL error: {e}"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| format!("SQL error: {e}"))?;

        let mut matches = Vec::new();
        for pair in rows.flatten() {
            if fold_text(&pair.1).contains(&q) {
                matches.push(pair.0);
            }
        }
        return match matches.len() {
            1 => Ok(matches[0]),
            n if n > 1 => Err("Encontré varios recordatorios parecidos; dime cuál.".to_string()),
            _ => Err("No encontré ese recordatorio pendiente.".to_string()),
        };
    }

    let last_raw = get_meta(conn, "last_notified_id", "").trim().to_string();
    if !last_raw.is_empty() && last_raw.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(last_id) = last_raw.parse::<i64>() {
            if let Ok(found) = conn.query_row(
                "SELECT id FROM reminders WHERE id = ?1 AND completed IS NULL",
                params![last_id],
                |r| r.get::<_, i64>(0),
            ) {
                return Ok(found);
            }
        }
    }

    let mut stmt = conn
        .prepare("SELECT id FROM reminders WHERE completed IS NULL ORDER BY due ASC, id ASC LIMIT 2")
        .map_err(|e| format!("SQL error: {e}"))?;
    let pending: Vec<i64> = stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .map_err(|e| format!("SQL error: {e}"))?
        .flatten()
        .collect();

    if let Some(&first) = pending.first() {
        Ok(first)
    } else {
        Err("No tienes recordatorios pendientes.".to_string())
    }
}

pub fn update_reminder(
    conn: &Connection,
    task_id: Option<i64>,
    query: &str,
    minutes: Option<i64>,
    now: Option<i64>,
) -> (bool, String) {
    let ts = now.unwrap_or_else(|| Utc::now().timestamp());
    let target_id = match resolve_target_id(conn, task_id, query) {
        Ok(id) => id,
        Err(msg) => return (false, msg),
    };

    match minutes {
        None => {
            match conn.execute(
                "UPDATE reminders SET completed = ?1 WHERE id = ?2 AND completed IS NULL",
                params![ts, target_id],
            ) {
                Ok(1) => (true, "Recordatorio completado.".to_string()),
                _ => (false, "No encontré ese recordatorio pendiente.".to_string()),
            }
        }
        Some(raw_mins) => {
            let mins = raw_mins.max(1);
            match conn.execute(
                "UPDATE reminders SET due = ?1, delivered = NULL WHERE id = ?2 AND completed IS NULL",
                params![ts + mins * 60, target_id],
            ) {
                Ok(1) => (true, format!("Recordatorio aplazado {mins} minutos.")),
                _ => (false, "No encontré ese recordatorio pendiente.".to_string()),
            }
        }
    }
}

pub fn snooze_last_or_single(
    conn: &Connection,
    minutes: i64,
    query: &str,
    task_id: Option<i64>,
    now: Option<i64>,
) -> (bool, String) {
    update_reminder(conn, task_id, query, Some(minutes.max(1)), now)
}

pub fn complete_matching(
    conn: &Connection,
    query: &str,
    task_id: Option<i64>,
    now: Option<i64>,
) -> (bool, String) {
    update_reminder(conn, task_id, query, None, now)
}

// ---------------------------------------------------------------------------
// Symlink-preserving atomic Markdown sync with flock + SHA-256 external edit guard
// ---------------------------------------------------------------------------

struct NotesLockGuard {
    file: File,
}

impl NotesLockGuard {
    fn acquire(lock_override: Option<&Path>, exclusive: bool) -> io::Result<Self> {
        let lock_path = match lock_override {
            Some(p) => p.to_path_buf(),
            None => std::env::var("CARLOS_NOTES_LOCK")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(|s| expand_tilde(&s))
                .unwrap_or_else(|| home_dir().join(".local/state/carlos/notas.lock")),
        };
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
        let mode = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        // SAFETY: valid open file descriptor.
        let rc = unsafe { libc::flock(file.as_raw_fd(), mode) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { file })
    }
}

impl Drop for NotesLockGuard {
    fn drop(&mut self) {
        // SAFETY: valid open file descriptor.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn resolve_real_markdown_path(path: &Path) -> PathBuf {
    if path.exists() {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else if fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        // Dangling symlink: resolve target relative to symlink parent so symlink itself is preserved
        if let Ok(target) = fs::read_link(path) {
            if target.is_absolute() {
                target
            } else if let Some(parent) = path.parent() {
                parent.join(target)
            } else {
                target
            }
        } else {
            path.to_path_buf()
        }
    } else {
        path.to_path_buf()
    }
}

pub fn safe_read_markdown(path: &Path) -> Result<(String, String), String> {
    safe_read_markdown_with_lock(path, None)
}

pub fn safe_read_markdown_with_lock(
    path: &Path,
    lock_override: Option<&Path>,
) -> Result<(String, String), String> {
    let real = resolve_real_markdown_path(path);
    let _guard = NotesLockGuard::acquire(lock_override, false)
        .map_err(|e| format!("No pude bloquear notas para lectura: {e}"))?;
    let raw = fs::read(&real).map_err(|e| format!("No pude leer {}: {e}", real.display()))?;
    let content = String::from_utf8_lossy(&raw).into_owned();
    let digest = sha256_hex(&raw);
    Ok((content, digest))
}

pub fn safe_write_markdown(
    path: &Path,
    content: &str,
    expected_sha256: Option<&str>,
) -> Result<MarkdownWriteResult, String> {
    safe_write_markdown_with_lock(path, content, expected_sha256, None)
}

pub fn safe_write_markdown_with_lock(
    path: &Path,
    content: &str,
    expected_sha256: Option<&str>,
    lock_override: Option<&Path>,
) -> Result<MarkdownWriteResult, String> {
    let real = resolve_real_markdown_path(path);
    let encoded = content.as_bytes();
    let new_digest = sha256_hex(encoded);

    let _guard = NotesLockGuard::acquire(lock_override, true)
        .map_err(|e| format!("No pude adquirir bloqueo exclusivo de notas: {e}"))?;

    if let Some(expected) = expected_sha256 {
        if real.is_file() {
            let current_bytes =
                fs::read(&real).map_err(|e| format!("Error verificando hash actual: {e}"))?;
            let current_digest = sha256_hex(&current_bytes);
            if current_digest != expected {
                return Err(
                    "El archivo fue modificado externamente; escritura cancelada para no pisar tus cambios."
                        .to_string(),
                );
            }
        }
    }

    let written_path = atomic_write_0600(&real, encoded)
        .map_err(|e| format!("Error escribiendo atómicamente {}: {e}", real.display()))?;

    Ok(MarkdownWriteResult {
        real_path: written_path.display().to_string(),
        sha256: new_digest,
    })
}

pub fn sync_markdown_deadlines(
    conn: &Connection,
    recuerdos_path: &Path,
    now: Option<i64>,
) -> Result<usize, String> {
    let ts = now.unwrap_or_else(|| Utc::now().timestamp());
    let (text, _) = safe_read_markdown(recuerdos_path)?;
    let tz = lima_tz();
    let mut added = 0usize;

    let mut current_title = String::new();
    let mut current_due: Option<i64> = None;
    let mut is_pending = true;

    let mut flush_entry =
        |title: &str, due_opt: Option<i64>, pending: bool| -> Result<(), String> {
            let Some(due) = due_opt else { return Ok(()) };
            if title.is_empty() || !pending || due < ts - 86_400 {
                return Ok(());
            }
            let key_input = format!("{}:{due}", fold_text(title));
            let key = sha256_hex(key_input.as_bytes())[..16].to_string();
            let exists: bool = conn
                .query_row(
                    "SELECT 1 FROM reminders WHERE source = 'recuerdos' AND source_key = ?1",
                    params![key],
                    |_| Ok(true),
                )
                .unwrap_or(false);
            if !exists {
                conn.execute(
                    "INSERT INTO reminders(title, due, priority, source, source_key) \
                     VALUES (?1, ?2, 2, 'recuerdos', ?3)",
                    params![title, due, key],
                )
                .map_err(|e| format!("Error sincronizando recordatorio desde Markdown: {e}"))?;
                added += 1;
            }
            Ok(())
        };

    for line in text.lines() {
        let stripped = line.trim();
        if let Some(rest) = stripped.strip_prefix("### ") {
            flush_entry(&current_title, current_due, is_pending)?;
            current_title = rest.trim().to_string();
            current_due = None;
            is_pending = true;
        } else if !current_title.is_empty() {
            let low = stripped.to_lowercase();
            if low.contains("estado:") {
                is_pending = low.contains("pendiente");
            }
            if low.contains("fecha límite:") || low.contains("fecha limite:") {
                if low.contains("por confirmar") {
                    current_due = None;
                } else if let Some(caps) = date_es_regex().captures(stripped) {
                    let day: u32 = caps[1].parse().unwrap_or(0);
                    let month_folded = fold_text(&caps[2]);
                    let year: i32 = caps[3].parse().unwrap_or(0);
                    if let Some(month) = month_es_number(&month_folded) {
                        if let Some(d) = NaiveDate::from_ymd_opt(year, month, day) {
                            if let Some(naive_dt) = d.and_hms_opt(9, 0, 0) {
                                if let Some(local_dt) = tz.from_local_datetime(&naive_dt).single() {
                                    current_due = Some(local_dt.timestamp());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    flush_entry(&current_title, current_due, is_pending)?;
    Ok(added)
}

// ---------------------------------------------------------------------------
// Context detection and grouped delivery (avisos.py port)
// ---------------------------------------------------------------------------

pub fn is_game_window(win: &Value) -> bool {
    let Some(obj) = win.as_object() else {
        return false;
    };
    let fullscreen = match obj.get("fullscreen") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    };
    if fullscreen <= 0 {
        return false;
    }
    let cls = obj
        .get("class")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| obj.get("initialClass").and_then(Value::as_str))
        .unwrap_or("")
        .to_lowercase();
    GAME_CLASSES.contains(&cls.as_str())
        || GAME_CLASS_PREFIXES.iter().any(|p| cls.starts_with(p))
}

fn query_hypr_active_window() -> Option<Value> {
    let out = Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

fn has_playing_media(players_override: Option<&[(String, String)]>) -> bool {
    if let Some(players) = players_override {
        return players.iter().any(|(_, status)| status == "Playing");
    }
    let Ok(out) = Command::new("playerctl").args(["-a", "status"]).output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|line| line.trim() == "Playing")
}

/// Detect user context with priority: `"concentracion" > "juego" > "video" > "normal"`.
pub fn detect_context(
    conn: &Connection,
    now: Option<i64>,
    active_window: Option<&Value>,
    players: Option<&[(String, String)]>,
) -> String {
    let ts = now.unwrap_or_else(|| Utc::now().timestamp());
    let in_focus = conn
        .query_row(
            "SELECT 1 FROM focus WHERE until_time > ?1",
            params![ts],
            |_| Ok(true),
        )
        .unwrap_or(false);
    if in_focus {
        return "concentracion".to_string();
    }

    let owned_win;
    let win_ref = match active_window {
        Some(w) => Some(w),
        None => {
            owned_win = query_hypr_active_window();
            owned_win.as_ref()
        }
    };
    if let Some(w) = win_ref {
        if is_game_window(w) {
            return "juego".to_string();
        }
    }

    if has_playing_media(players) {
        return "video".to_string();
    }
    "normal".to_string()
}

pub fn format_grouped_summary(items: &[(i64, String, i32)]) -> String {
    let titles: Vec<&str> = items.iter().take(5).map(|(_, t, _)| t.as_str()).collect();
    let mut body = if titles.len() == 1 {
        titles[0].to_string()
    } else if titles.len() > 1 {
        let head = titles[..titles.len() - 1].join(", ");
        format!("{head} y {}", titles[titles.len() - 1])
    } else {
        String::new()
    };
    if items.len() > 5 {
        body.push_str(&format!(" (y {} más)", items.len() - 5));
    }
    format!("Cuando tengas un minuto, te queda pendiente: {body}. ¿Te lo recuerdo después?")
}

pub fn deliver_due<S, N>(
    conn: &Connection,
    context_override: Option<&str>,
    mut speak_fn: Option<S>,
    mut notify_fn: Option<N>,
    now: Option<i64>,
    defer_on_video: bool,
    active_window: Option<&Value>,
    players: Option<&[(String, String)]>,
) -> Result<DeliveryReport, String>
where
    S: FnMut(&str),
    N: FnMut(&str),
{
    let ts = now.unwrap_or_else(|| Utc::now().timestamp());
    let ctx = match context_override {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => detect_context(conn, Some(ts), active_window, players),
    };

    if ctx == "concentracion" {
        return Ok(DeliveryReport {
            context: ctx,
            delivered: 0,
            message: String::new(),
            ids: Vec::new(),
        });
    }

    let mut stmt = conn
        .prepare(
            "SELECT id, title, priority FROM reminders \
             WHERE due <= ?1 AND delivered IS NULL AND completed IS NULL \
             ORDER BY priority ASC, due ASC, id ASC",
        )
        .map_err(|e| format!("Error consultando vencidos: {e}"))?;

    let rows = stmt
        .query_map(params![ts], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i32>(2)?,
            ))
        })
        .map_err(|e| format!("Error leyendo vencidos: {e}"))?;

    let mut due: Vec<(i64, String, i32)> = Vec::new();
    for item in rows {
        due.push(item.map_err(|e| format!("Fila inválida: {e}"))?);
    }

    if due.is_empty() {
        return Ok(DeliveryReport {
            context: ctx,
            delivered: 0,
            message: String::new(),
            ids: Vec::new(),
        });
    }

    if ctx == "video" && defer_on_video {
        let urgent: Vec<(i64, String, i32)> =
            due.into_iter().filter(|item| item.2 == 1).collect();
        if urgent.is_empty() {
            return Ok(DeliveryReport {
                context: ctx,
                delivered: 0,
                message: String::new(),
                ids: Vec::new(),
            });
        }
        due = urgent;
    }

    let message = format_grouped_summary(&due);
    let ids: Vec<i64> = due.iter().map(|item| item.0).collect();

    if let Some(ref mut nf) = notify_fn {
        nf(&message);
    }
    if ctx == "normal" {
        if let Some(ref mut sf) = speak_fn {
            sf(&message);
        }
    }

    for &rid in &ids {
        conn.execute(
            "UPDATE reminders SET delivered = ?1 WHERE id = ?2",
            params![ts, rid],
        )
        .map_err(|e| format!("Error marcando entregado {rid}: {e}"))?;
    }
    if let Some(&last_id) = ids.last() {
        set_meta(conn, "last_notified_id", &last_id.to_string())?;
    }
    let ids_json = serde_json::to_string(&ids).unwrap_or_else(|_| "[]".to_string());
    set_meta(conn, "last_notified_ids", &ids_json)?;

    Ok(DeliveryReport {
        context: ctx,
        delivered: ids.len(),
        message,
        ids,
    })
}

pub fn flush_focus_summary<S, N>(
    conn: &Connection,
    speak_fn: Option<S>,
    notify_fn: Option<N>,
    now: Option<i64>,
) -> Result<DeliveryReport, String>
where
    S: FnMut(&str),
    N: FnMut(&str),
{
    deliver_due(
        conn,
        Some("normal"),
        speak_fn,
        notify_fn,
        now,
        true,
        None,
        None,
    )
}

pub fn default_notify(text: &str) {
    if std::env::var("CARLOS_SILENT_NOTIFY").ok().as_deref() == Some("1") {
        return;
    }
    let _ = Command::new("notify-send")
        .args(["--app-name=Carlos", "Recordatorios de Carlos", "--", text])
        .status();
}

// ---------------------------------------------------------------------------
// Voice action handler matching acciones.py::handle_tasks_and_focus
// ---------------------------------------------------------------------------

pub fn handle_reminders_action(action: &str, params: &Map<String, Value>) -> ActionResult {
    let canon = match action {
        "reminder" | "reminder_create" => "reminder_add",
        "reminders_list" => "reminder_list",
        "reminder_done" => "reminder_complete",
        "reminder_snooze" => "reminder_postpone",
        "focus" => "focus_start",
        "focus_stop" => "focus_end",
        other => other,
    };

    let db_env = std::env::var("CARLOS_TASKS_DB")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mk = |estado: &str, msg: &str, det: &str| ActionResult {
        estado: estado.to_string(),
        mensaje_voz: msg.to_string(),
        cerrar_notice: true,
        delegate_prompt: String::new(),
        delegate_route: String::new(),
        detalle_log: det.to_string(),
        notice_dismissed: false,
    };

    if is_dry_dispatch() && db_env.is_none() && canon != "reminder_list" {
        record_dry_dispatch("tareas", vec![canon.to_string()]);
        return match canon {
            "reminder_add" => {
                let mins = params
                    .get("minutes")
                    .and_then(Value::as_i64)
                    .unwrap_or(10);
                mk(
                    "confirmada",
                    &format!("Guardé el recordatorio para dentro de {mins} minutos."),
                    &format!("dry:{canon}"),
                )
            }
            "reminder_complete" => mk("confirmada", "Recordatorio completado.", &format!("dry:{canon}")),
            "reminder_postpone" => mk("confirmada", "Recordatorio aplazado.", &format!("dry:{canon}")),
            "focus_start" => mk("confirmada", "Concentración activada.", &format!("dry:{canon}")),
            _ => mk("confirmada", "Concentración finalizada.", &format!("dry:{canon}")),
        };
    }

    let db_arg = db_env.as_deref().map(expand_tilde);
    let conn = match open_tasks(db_arg.as_deref()) {
        Ok(c) => c,
        Err(e) => return mk("error", &e, "tareas:db_error"),
    };

    let get_i64 = |k: &str| -> Option<i64> {
        match params.get(k) {
            Some(Value::Number(n)) => n.as_i64(),
            Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    };
    let get_str = |k: &str| -> String {
        params
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };

    match canon {
        "reminder_add" => {
            let Some(minutes) = get_i64("minutes") else {
                return mk(
                    "aclarar",
                    "Indica en cuántos minutos quieres el recordatorio.",
                    "reminder_add:bad_minutes",
                );
            };
            let mut title = get_str("title");
            if title.is_empty() {
                title = get_str("text");
            }
            if title.is_empty() {
                title = get_str("task");
            }
            if minutes < 1 || title.is_empty() {
                return mk(
                    "aclarar",
                    "Dime el tiempo y qué quieres recordar.",
                    "reminder_add:missing",
                );
            }
            match add_reminder(&conn, minutes, &title, None, 2, "timer", "") {
                Ok(_) => mk(
                    "confirmada",
                    &format!("Guardé el recordatorio para dentro de {minutes} minutos."),
                    &format!("reminder_add:{minutes}"),
                ),
                Err(e) => mk("error", &e, "reminder_add:error"),
            }
        }
        "reminder_list" => {
            let mut stmt = match conn
                .prepare("SELECT id, title FROM reminders WHERE completed IS NULL ORDER BY due LIMIT 5")
            {
                Ok(s) => s,
                Err(e) => return mk("error", &e.to_string(), "reminder_list:error"),
            };
            let rows: Vec<(i64, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .collect();
            if rows.is_empty() {
                return mk(
                    "confirmada",
                    "No hay recordatorios pendientes.",
                    "reminder_list:0",
                );
            }
            let summary = rows
                .iter()
                .map(|(tid, title)| format!("{tid}: {title}"))
                .collect::<Vec<_>>()
                .join(". ");
            mk(
                "confirmada",
                &summary,
                &format!("reminder_list:{}", rows.len()),
            )
        }
        "reminder_complete" | "reminder_postpone" => {
            let task_id = get_i64("task_id").or_else(|| get_i64("id"));
            let mut query = get_str("query");
            if query.is_empty() {
                query = get_str("title");
            }
            let minutes_opt = if canon == "reminder_postpone" {
                match params.get("minutes") {
                    None => Some(10),
                    Some(_) => match get_i64("minutes") {
                        Some(m) => Some(m.max(1)),
                        None => {
                            return mk(
                                "aclarar",
                                "Indica cuántos minutos posponer el recordatorio.",
                                "reminder_postpone:bad_minutes",
                            );
                        }
                    },
                }
            } else {
                None
            };
            let (ok, msg) = update_reminder(&conn, task_id, &query, minutes_opt, None);
            if !ok {
                mk(
                    "aclarar",
                    if msg.is_empty() {
                        "No encontré ese recordatorio pendiente."
                    } else {
                        &msg
                    },
                    &format!("{canon}:unresolved"),
                )
            } else {
                mk("confirmada", &msg, canon)
            }
        }
        "focus_start" => {
            let minutes = get_i64("minutes").unwrap_or(60).max(1);
            match start_focus(&conn, minutes, None, "") {
                Ok(_) => mk(
                    "confirmada",
                    "Concentración activada.",
                    &format!("focus_start:{minutes}"),
                ),
                Err(e) => mk("error", &e, "focus_start:error"),
            }
        }
        "focus_end" => {
            let _ = stop_focus(&conn, None);
            let no_cb: Option<fn(&str)> = None;
            if let Ok(rep) = flush_focus_summary(&conn, no_cb, no_cb, None) {
                if !rep.message.trim().is_empty() {
                    return mk(
                        "confirmada",
                        &format!("Concentración finalizada. {}", rep.message.trim()),
                        &format!("focus_end:flushed={}", rep.delivered),
                    );
                }
            }
            mk("confirmada", "Concentración finalizada.", "focus_end")
        }
        _ => mk(
            "aclarar",
            "No reconocí esa acción de recordatorios.",
            "reminders:unknown",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::os::unix::fs::symlink;

    #[test]
    fn test_safe_write_markdown_preserves_symlink_and_rejects_external_edit() {
        let dir = std::env::temp_dir().join(format!("carlos_rem_md_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let lock_file = dir.join("notas.lock");
        let real_notes = dir.join("real_recuerdos.md");
        let desktop_symlink = dir.join("recuerdos_link.md");

        atomic_write_0600(&real_notes, b"# Recuerdos\nInicial\n").unwrap();
        if fs::symlink_metadata(&desktop_symlink).is_err() {
            symlink(&real_notes, &desktop_symlink).unwrap();
        }

        let (content, sha1) =
            safe_read_markdown_with_lock(&desktop_symlink, Some(&lock_file)).unwrap();
        assert_eq!(content, "# Recuerdos\nInicial\n");

        // Valid write with matching SHA-256 preserves symlink
        let res = safe_write_markdown_with_lock(
            &desktop_symlink,
            "# Recuerdos\nActualizado por Carlos\n",
            Some(&sha1),
            Some(&lock_file),
        )
        .unwrap();

        assert!(
            fs::symlink_metadata(&desktop_symlink)
                .unwrap()
                .file_type()
                .is_symlink(),
            "Symlink MUST remain intact after safe_write_markdown"
        );
        assert_eq!(
            fs::read_to_string(&real_notes).unwrap(),
            "# Recuerdos\nActualizado por Carlos\n"
        );

        // Simulate external manual edit by user
        atomic_write_0600(&real_notes, b"# Recuerdos\nEdicion manual de Diego\n").unwrap();

        // Attempting write with stale SHA-256 MUST fail without overwriting user edit
        let conflict = safe_write_markdown_with_lock(
            &desktop_symlink,
            "# Recuerdos\nIntento de pisar\n",
            Some(&res.sha256),
            Some(&lock_file),
        );
        assert!(conflict.is_err());
        assert!(conflict
            .unwrap_err()
            .contains("modificado externamente"));
        assert_eq!(
            fs::read_to_string(&real_notes).unwrap(),
            "# Recuerdos\nEdicion manual de Diego\n"
        );
    }

    #[test]
    fn test_reminders_lifecycle_context_and_grouped_deliver_due() {
        let dir = std::env::temp_dir().join(format!("carlos_rem_db_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("tareas.db");
        let conn = open_tasks(Some(&db_path)).unwrap();

        let base_ts = 1_765_800_000i64;
        let id1 = add_reminder(&conn, 5, "Revisar compilador", Some(base_ts), 2, "timer", "").unwrap();
        let id2 = add_reminder(&conn, 10, "Subir informe", Some(base_ts), 1, "timer", "").unwrap();

        assert_eq!(list_pending(&conn).unwrap().len(), 2);

        // 1. Focus mode holds everything
        start_focus(&conn, 30, Some(base_ts), "estudio").unwrap();
        assert_eq!(
            detect_context(&conn, Some(base_ts + 600), None, Some(&[])),
            "concentracion"
        );
        let no_cb: Option<fn(&str)> = None;
        let rep_focus = deliver_due(
            &conn,
            None,
            no_cb,
            no_cb,
            Some(base_ts + 700),
            true,
            None,
            Some(&[]),
        )
        .unwrap();
        assert_eq!(rep_focus.delivered, 0);

        // Stop focus
        stop_focus(&conn, Some(base_ts + 700)).unwrap();

        // 2. Fullscreen game window -> context "juego" (notifies silently, no TTS speak_fn)
        let game_win = json!({"fullscreen": 1, "class": "steam_app_12345"});
        assert_eq!(
            detect_context(&conn, Some(base_ts + 700), Some(&game_win), Some(&[])),
            "juego"
        );

        // 3. Video playing -> defers non-urgent (priority 2), only delivers priority 1!
        let playing = vec![("mpv".to_string(), "Playing".to_string())];
        assert_eq!(
            detect_context(&conn, Some(base_ts + 700), Some(&json!({})), Some(&playing)),
            "video"
        );
        let spoken = RefCell::new(Vec::<String>::new());
        let notified = RefCell::new(Vec::<String>::new());
        let rep_video = deliver_due(
            &conn,
            None,
            Some(|s: &str| spoken.borrow_mut().push(s.to_string())),
            Some(|s: &str| notified.borrow_mut().push(s.to_string())),
            Some(base_ts + 700),
            true,
            Some(&json!({})),
            Some(&playing),
        )
        .unwrap();
        assert_eq!(rep_video.context, "video");
        assert_eq!(rep_video.ids, vec![id2]); // urgent priority=1 delivered
        assert!(spoken.borrow().is_empty()); // no voice interruption during video
        assert_eq!(notified.borrow().len(), 1);

        // Snooze last notified reminder (id2)
        let (ok_snooze, msg_snooze) = snooze_last_or_single(&conn, 15, "", None, Some(base_ts + 700));
        assert!(ok_snooze);
        assert_eq!(msg_snooze, "Recordatorio aplazado 15 minutos.");

        // 4. Normal context delivers remaining due reminders with both notify and voice
        let rep_normal = flush_focus_summary(
            &conn,
            Some(|s: &str| spoken.borrow_mut().push(s.to_string())),
            Some(|s: &str| notified.borrow_mut().push(s.to_string())),
            Some(base_ts + 700 + 15 * 60),
        )
        .unwrap();
        assert_eq!(rep_normal.context, "normal");
        assert_eq!(rep_normal.delivered, 2);
        assert_eq!(rep_normal.ids, vec![id2, id1]);
        assert!(rep_normal
            .message
            .contains("Subir informe y Revisar compilador"));
        assert_eq!(spoken.borrow().len(), 1);

        // Complete matching by query
        let (ok_done, _) = complete_matching(&conn, "compilador", None, Some(base_ts + 2000));
        assert!(ok_done);
        assert_eq!(list_pending(&conn).unwrap().len(), 1);
    }

    #[test]
    fn test_sync_markdown_deadlines() {
        let dir = std::env::temp_dir().join(format!("carlos_rem_sync_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("tareas.db");
        let md_path = dir.join("recuerdos.md");
        let lock_path = dir.join("notas.lock");

        let md = "\
# Pendientes
### Entrega compilador fase 2
- Estado: Pendiente
- Fecha límite: 20 de diciembre de 2026

### Tarea ya hecha
- Estado: Completado
- Fecha límite: 21 de diciembre de 2026
";
        safe_write_markdown_with_lock(&md_path, md, None, Some(&lock_path)).unwrap();
        let conn = open_tasks(Some(&db_path)).unwrap();
        let now_ts = Utc.with_ymd_and_hms(2026, 12, 15, 12, 0, 0).unwrap().timestamp();

        let added1 = sync_markdown_deadlines(&conn, &md_path, Some(now_ts)).unwrap();
        assert_eq!(added1, 1);
        let added2 = sync_markdown_deadlines(&conn, &md_path, Some(now_ts)).unwrap();
        assert_eq!(added2, 0, "idempotent deadline sync");
    }
}
