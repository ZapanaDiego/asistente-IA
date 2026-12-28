//! Read-only SQLite + `carlos-cal` CLI repository and voice command handlers for Diego's agenda.
//!
//! Strictly obeys the read-only invariant on `~/.local/share/carlos-calendar/agenda.db`
//! (`OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI`). All mutations go through
//! `/home/diego/.local/bin/carlos-cal` and respect `CARLOS_DRY_DISPATCH=1`.

use carlos_types::{
    fold_text, lima_tz, now_lima, AcademicTask, ActionResult, AgendaEvent, StudyTimerStatus,
    WeeklyClass,
};
use chrono::{Datelike, Duration as ChronoDuration, NaiveDate, NaiveTime, TimeZone, Utc};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub const DIAS_ES: [&str; 7] = [
    "lunes",
    "martes",
    "miércoles",
    "jueves",
    "viernes",
    "sábado",
    "domingo",
];

pub const MESES_ES: [&str; 13] = [
    "",
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];

#[derive(Debug, Clone, PartialEq)]
pub struct DryDispatchRecord {
    pub kind: String,
    pub argv: Vec<String>,
}

static DRY_DISPATCH_LOG: OnceLock<Mutex<Vec<DryDispatchRecord>>> = OnceLock::new();

fn dry_log() -> &'static Mutex<Vec<DryDispatchRecord>> {
    DRY_DISPATCH_LOG.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn is_dry_dispatch() -> bool {
    std::env::var("CARLOS_DRY_DISPATCH").ok().as_deref() == Some("1")
}

pub fn record_dry_dispatch(kind: &str, argv: Vec<String>) {
    if let Ok(mut guard) = dry_log().lock() {
        guard.push(DryDispatchRecord {
            kind: kind.to_string(),
            argv,
        });
    }
}

pub fn get_dry_dispatch_log() -> Vec<DryDispatchRecord> {
    dry_log()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn clear_dry_dispatch_log() {
    if let Ok(mut guard) = dry_log().lock() {
        guard.clear();
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/home/diego"))
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        home_dir().join(rest)
    } else if raw == "~" {
        home_dir()
    } else {
        PathBuf::from(raw)
    }
}

pub fn default_agenda_db() -> PathBuf {
    home_dir().join(".local/share/carlos-calendar/agenda.db")
}

pub fn default_carlos_cal_bin() -> PathBuf {
    home_dir().join(".local/bin/carlos-cal")
}

pub fn default_carlos_cal_ui_bin() -> PathBuf {
    home_dir().join(".local/bin/carlos-cal-ui")
}

#[derive(Debug, Clone, PartialEq)]
pub struct DaySummary {
    pub date: NaiveDate,
    pub events: Vec<AgendaEvent>,
    pub classes: Vec<WeeklyClass>,
    pub tasks_due: Vec<AcademicTask>,
    pub tasks_undated: Vec<AcademicTask>,
}

/// Abstract repository trait matching Python `AgendaRepository`.
pub trait AgendaRepository {
    fn get_day_agenda(&self, day_ts: Option<i64>) -> Result<Vec<AgendaEvent>, String>;
    fn get_range_agenda(&self, start_ts: i64, end_ts: i64) -> Result<Vec<AgendaEvent>, String>;
    fn get_weekly_schedule(&self, weekday: Option<i32>) -> Result<Vec<WeeklyClass>, String>;
    fn get_day_summary(&self, target_date: NaiveDate) -> Result<DaySummary, String>;
    fn get_next_upcoming(
        &self,
        now_ts: Option<i64>,
        limit: usize,
    ) -> Result<Vec<AgendaEvent>, String>;
    fn get_pending_tasks(
        &self,
        course: &str,
        include_announcements: bool,
    ) -> Result<Vec<AcademicTask>, String>;
    fn get_active_timer(&self) -> Result<StudyTimerStatus, String>;
    fn get_known_courses(&self) -> Result<Vec<String>, String>;
    fn add_event(
        &self,
        title: &str,
        start_iso: &str,
        end_iso: &str,
        category: &str,
        location: &str,
    ) -> Result<String, String>;
    fn add_schedule(
        &self,
        weekday: i32,
        start_hhmm: &str,
        end_hhmm: &str,
        title: &str,
        location: &str,
        category: &str,
    ) -> Result<String, String>;
    fn add_task(&self, title: &str, due_iso: &str, course: &str) -> Result<String, String>;
    fn complete_task(&self, task_id: i64) -> Result<String, String>;
    fn timer_start(&self, label: &str) -> Result<StudyTimerStatus, String>;
    fn timer_stop(&self) -> Result<StudyTimerStatus, String>;
    fn toggle_ui(&self) -> Result<String, String>;
}

#[derive(Debug, Clone)]
pub struct CarlosCalRepository {
    pub db_path: PathBuf,
    pub cal_bin: String,
    pub ui_bin: String,
    pub dry_dispatch_override: Option<bool>,
}

impl Default for CarlosCalRepository {
    fn default() -> Self {
        Self::new(None, None, None)
    }
}

impl CarlosCalRepository {
    pub fn new(
        db_path: Option<PathBuf>,
        cal_bin: Option<String>,
        ui_bin: Option<String>,
    ) -> Self {
        let resolved_db = if let Some(p) = db_path {
            p
        } else if let Ok(env_db) = std::env::var("CARLOS_AGENDA_DB") {
            let trimmed = env_db.trim();
            if !trimmed.is_empty() {
                expand_tilde(trimmed)
            } else {
                default_agenda_db()
            }
        } else {
            default_agenda_db()
        };

        let resolved_cal = cal_bin.unwrap_or_else(|| default_carlos_cal_bin().display().to_string());
        let resolved_ui =
            ui_bin.unwrap_or_else(|| default_carlos_cal_ui_bin().display().to_string());

        Self {
            db_path: resolved_db,
            cal_bin: resolved_cal,
            ui_bin: resolved_ui,
            dry_dispatch_override: None,
        }
    }

    pub fn with_dry_dispatch(mut self, dry: bool) -> Self {
        self.dry_dispatch_override = Some(dry);
        self
    }

    fn effective_dry_dispatch(&self) -> bool {
        self.dry_dispatch_override.unwrap_or_else(is_dry_dispatch)
    }

    fn load_json_snapshot(&self) -> Option<serde_json::Value> {
        let candidate = if self.db_path.extension().and_then(|s| s.to_str()) == Some("json") {
            self.db_path.clone()
        } else if self.db_path == default_agenda_db() {
            self.db_path.with_file_name("agenda.json")
        } else {
            return None;
        };
        if !candidate.is_file() {
            return None;
        }
        let raw = fs::read_to_string(&candidate).ok()?;
        serde_json::from_str(&raw).ok()
    }

    /// Strictly open `agenda.db` in READ_ONLY + URI mode (`file:<path>?mode=ro`).
    pub fn connect_ro(&self) -> Result<Connection, String> {
        if !self.db_path.is_file() {
            return Err(format!(
                "No se encontró la base de datos de agenda: {}",
                self.db_path.display()
            ));
        }
        let uri = format!("file:{}?mode=ro", self.db_path.display());
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(&uri, flags)
            .map_err(|e| format!("Error abriendo agenda.db en modo solo lectura: {e}"))?;
        let _ = conn.busy_timeout(Duration::from_secs(15));
        Ok(conn)
    }

    pub fn day_bounds(target_date: NaiveDate) -> (i64, i64) {
        let tz = lima_tz();
        let naive_start = target_date.and_time(NaiveTime::MIN);
        let start_dt = tz
            .from_local_datetime(&naive_start)
            .single()
            .or_else(|| tz.from_local_datetime(&naive_start).earliest())
            .expect("valid America/Lima midnight");
        let end_dt = start_dt + ChronoDuration::days(1);
        (start_dt.timestamp(), end_dt.timestamp())
    }

    fn refresh_waybar(&self) {
        if self.effective_dry_dispatch() {
            return;
        }
        for sig in ["-RTMIN+11", "-RTMIN+12"] {
            let _ = Command::new("pkill")
                .args([sig, "waybar"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    fn run_cal(&self, args: &[String]) -> Result<String, String> {
        let mut argv = Vec::with_capacity(args.len() + 1);
        argv.push(self.cal_bin.clone());
        argv.extend(args.iter().cloned());

        if self.effective_dry_dispatch() {
            record_dry_dispatch("carlos-cal", argv);
            return Ok(format!("dry:carlos-cal:{}", args.join(" ")));
        }

        let output = Command::new(&self.cal_bin)
            .args(args)
            .output()
            .map_err(|e| format!("carlos-cal falló: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!("carlos-cal falló: {detail}"));
        }
        self.refresh_waybar();
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }
}

fn resolve_runtime_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    // SAFETY: getuid is always thread-safe.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/run/user/{uid}"))
}

fn resolve_hyprland_signature(runtime_dir: &Path) -> Option<String> {
    let hypr_dir = runtime_dir.join("hypr");
    if let Ok(env_sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
        let trimmed = env_sig.trim();
        if !trimmed.is_empty()
            && (hypr_dir.join(trimmed).join(".socket.sock").exists() || !hypr_dir.is_dir())
        {
            return Some(trimmed.to_string());
        }
    }
    if hypr_dir.is_dir() {
        let mut candidates: Vec<(std::time::SystemTime, String)> = Vec::new();
        if let Ok(entries) = fs::read_dir(&hypr_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_dir() && p.join(".socket.sock").exists() {
                    if let (Ok(meta), Some(name)) = (p.metadata(), p.file_name().and_then(|s| s.to_str())) {
                        if let Ok(mtime) = meta.modified() {
                            candidates.push((mtime, name.to_string()));
                        }
                    }
                }
            }
        }
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, sig)) = candidates.into_iter().next() {
            return Some(sig);
        }
    }
    std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn shell_quote(part: &str) -> String {
    if !part.is_empty()
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'='))
    {
        return part.to_string();
    }
    format!("'{}'", part.replace('\'', "'\"'\"'"))
}

fn lua_quote(val: &str) -> Result<String, String> {
    if val.contains('\0') {
        return Err("Carácter nulo no permitido en expresión Lua.".to_string());
    }
    let mut out = String::with_capacity(val.len() + 2);
    out.push('"');
    for ch in val.chars() {
        let code = ch as u32;
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if code < 32 || code == 127 => out.push_str(&format!("\\{code:03}")),
            _ => out.push(ch),
        }
    }
    out.push('"');
    Ok(out)
}

fn launch_ui_detached(argv: &[String]) -> Result<(), String> {
    if argv.is_empty() || argv[0].trim().is_empty() {
        return Err("Ejecutable vacío para toggle_ui.".to_string());
    }
    let cmd_str = argv
        .iter()
        .map(|s| shell_quote(s))
        .collect::<Vec<_>>()
        .join(" ");
    let lua_expr = format!("hl.exec_cmd({})", lua_quote(&cmd_str)?);

    let rdir = resolve_runtime_dir();
    if let Some(sig) = resolve_hyprland_signature(&rdir) {
        let mut cmd = Command::new("hyprctl");
        cmd.args(["eval", &lua_expr]);
        cmd.env("XDG_RUNTIME_DIR", &rdir);
        cmd.env("HYPRLAND_INSTANCE_SIGNATURE", &sig);
        if let Ok(out) = cmd.output() {
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "ok" {
                return Ok(());
            }
        }
    }

    // Fallback direct detached spawn if outside Hyprland session
    Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("No pude lanzar UI de agenda: {e}"))
}

impl AgendaRepository for CarlosCalRepository {
    fn get_range_agenda(&self, start_ts: i64, end_ts: i64) -> Result<Vec<AgendaEvent>, String> {
        if let Some(root) = self.load_json_snapshot() {
            let mut events = Vec::new();
            if let Some(arr) = root.get("events").and_then(serde_json::Value::as_array) {
                for ev in arr {
                    let st = ev.get("start_ts").and_then(serde_json::Value::as_i64).unwrap_or(0);
                    let en = ev.get("end_ts").and_then(serde_json::Value::as_i64);
                    let starts_in = st >= start_ts && st < end_ts;
                    let overlaps = en.is_some_and(|e| st < end_ts && e > start_ts);
                    if starts_in || overlaps {
                        events.push(AgendaEvent {
                            id: ev.get("id").and_then(serde_json::Value::as_i64).unwrap_or(0),
                            source: ev.get("source").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                            title: ev.get("title").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                            start_ts: st,
                            end_ts: en,
                            all_day: ev.get("all_day").and_then(serde_json::Value::as_bool).unwrap_or(false),
                            category: ev.get("category").and_then(serde_json::Value::as_str).unwrap_or("general").to_string(),
                            location: ev.get("location").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                            description: ev.get("description").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        });
                    }
                }
            }
            events.sort_by_key(|e| (e.start_ts, e.id));
            return Ok(events);
        }
        if !self.db_path.is_file() {
            return Ok(Vec::new());
        }
        let conn = self.connect_ro()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, source, title, start_ts, end_ts, all_day, category, location, description \
                 FROM events WHERE start_ts >= ?1 AND start_ts < ?2 ORDER BY start_ts ASC, id ASC",
            )
            .map_err(|e| format!("SQL error en events: {e}"))?;

        let rows = stmt
            .query_map(params![start_ts, end_ts], |row| {
                let all_day_int: Option<i64> = row.get(5)?;
                let category: Option<String> = row.get(6)?;
                let location: Option<String> = row.get(7)?;
                let description: Option<String> = row.get(8)?;
                let source: Option<String> = row.get(1)?;
                let title: Option<String> = row.get(2)?;
                Ok(AgendaEvent {
                    id: row.get(0)?,
                    source: source.unwrap_or_default(),
                    title: title.unwrap_or_default(),
                    start_ts: row.get(3)?,
                    end_ts: row.get(4)?,
                    all_day: all_day_int.unwrap_or(0) != 0,
                    category: category
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "general".to_string()),
                    location: location.unwrap_or_default(),
                    description: description.unwrap_or_default(),
                })
            })
            .map_err(|e| format!("Error consultando events: {e}"))?;

        let mut events = Vec::new();
        for r in rows {
            events.push(r.map_err(|e| format!("Fila inválida en events: {e}"))?);
        }
        Ok(events)
    }

    fn get_day_agenda(&self, day_ts: Option<i64>) -> Result<Vec<AgendaEvent>, String> {
        let tz = lima_tz();
        let dt = match day_ts {
            Some(ts) => Utc
                .timestamp_opt(ts, 0)
                .single()
                .unwrap_or_else(Utc::now)
                .with_timezone(&tz),
            None => now_lima(),
        };
        let (start_ts, end_ts) = Self::day_bounds(dt.date_naive());
        self.get_range_agenda(start_ts, end_ts)
    }

    fn get_weekly_schedule(&self, weekday: Option<i32>) -> Result<Vec<WeeklyClass>, String> {
        if let Some(root) = self.load_json_snapshot() {
            let mut classes = Vec::new();
            if let Some(arr) = root.get("weekly_schedule").and_then(serde_json::Value::as_array) {
                for b in arr {
                    let wd = b.get("weekday").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32;
                    if let Some(want) = weekday {
                        if wd != want {
                            continue;
                        }
                    }
                    classes.push(WeeklyClass {
                        id: b.get("id").and_then(serde_json::Value::as_i64).unwrap_or(0),
                        weekday: wd,
                        start_min: b.get("start_min").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32,
                        end_min: b.get("end_min").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32,
                        title: b.get("title").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        location: b.get("location").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        category: b.get("category").and_then(serde_json::Value::as_str).unwrap_or("clase").to_string(),
                    });
                }
            }
            classes.sort_by_key(|c| (c.weekday, c.start_min, c.id));
            return Ok(classes);
        }
        if !self.db_path.is_file() {
            return Ok(Vec::new());
        }
        let conn = self.connect_ro()?;
        let mut classes = Vec::new();
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<WeeklyClass> {
            let title: Option<String> = row.get(4)?;
            let location: Option<String> = row.get(5)?;
            let category: Option<String> = row.get(6)?;
            Ok(WeeklyClass {
                id: row.get(0)?,
                weekday: row.get(1)?,
                start_min: row.get(2)?,
                end_min: row.get(3)?,
                title: title.unwrap_or_default(),
                location: location.unwrap_or_default(),
                category: category
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "clase".to_string()),
            })
        };

        if let Some(wd) = weekday {
            let mut stmt = conn
                .prepare(
                    "SELECT id, weekday, start_min, end_min, title, location, category \
                     FROM weekly_schedule WHERE weekday = ?1 ORDER BY start_min ASC, id ASC",
                )
                .map_err(|e| format!("SQL error en weekly_schedule: {e}"))?;
            let rows = stmt
                .query_map(params![wd], map_row)
                .map_err(|e| format!("Error consultando weekly_schedule: {e}"))?;
            for r in rows {
                classes.push(r.map_err(|e| format!("Fila inválida en weekly_schedule: {e}"))?);
            }
        } else {
            let mut stmt = conn
                .prepare(
                    "SELECT id, weekday, start_min, end_min, title, location, category \
                     FROM weekly_schedule ORDER BY weekday ASC, start_min ASC, id ASC",
                )
                .map_err(|e| format!("SQL error en weekly_schedule: {e}"))?;
            let rows = stmt
                .query_map([], map_row)
                .map_err(|e| format!("Error consultando weekly_schedule: {e}"))?;
            for r in rows {
                classes.push(r.map_err(|e| format!("Fila inválida en weekly_schedule: {e}"))?);
            }
        }
        Ok(classes)
    }

    fn get_day_summary(&self, target_date: NaiveDate) -> Result<DaySummary, String> {
        let (start_ts, end_ts) = Self::day_bounds(target_date);
        let events = self.get_range_agenda(start_ts, end_ts)?;
        let iso_wd = target_date.weekday().number_from_monday() as i32;
        let classes = self.get_weekly_schedule(Some(iso_wd))?;
        let all_tasks = self.get_pending_tasks("", false)?;
        let tasks_due = all_tasks
            .iter()
            .filter(|t| matches!(t.due_ts, Some(due) if due >= start_ts && due < end_ts))
            .cloned()
            .collect();
        let tasks_undated = all_tasks
            .into_iter()
            .filter(|t| t.due_ts.is_none())
            .collect();

        Ok(DaySummary {
            date: target_date,
            events,
            classes,
            tasks_due,
            tasks_undated,
        })
    }

    fn get_next_upcoming(
        &self,
        now_ts: Option<i64>,
        limit: usize,
    ) -> Result<Vec<AgendaEvent>, String> {
        let now = now_ts.unwrap_or_else(|| Utc::now().timestamp());
        let horizon = now + 7 * 86_400;
        let mut upcoming = self.get_range_agenda(now, horizon)?;

        let tz = lima_tz();
        let now_dt = Utc
            .timestamp_opt(now, 0)
            .single()
            .unwrap_or_else(Utc::now)
            .with_timezone(&tz);

        for day_offset in [0i64, 1i64] {
            let d = now_dt.date_naive() + ChronoDuration::days(day_offset);
            let (day_start_ts, _) = Self::day_bounds(d);
            let iso_wd = d.weekday().number_from_monday() as i32;
            for cls in self.get_weekly_schedule(Some(iso_wd))? {
                let cls_start = day_start_ts + i64::from(cls.start_min) * 60;
                let cls_end = day_start_ts + i64::from(cls.end_min) * 60;
                if cls_start >= now {
                    upcoming.push(AgendaEvent {
                        id: -cls.id,
                        source: "weekly_schedule".to_string(),
                        title: cls.title,
                        start_ts: cls_start,
                        end_ts: Some(cls_end),
                        all_day: false,
                        category: cls.category,
                        location: cls.location,
                        description: String::new(),
                    });
                }
            }
        }

        upcoming.sort_by_key(|ev| (ev.start_ts, ev.id));
        upcoming.truncate(limit.max(1));
        Ok(upcoming)
    }

    fn get_pending_tasks(
        &self,
        course: &str,
        include_announcements: bool,
    ) -> Result<Vec<AcademicTask>, String> {
        let mut tasks = if let Some(root) = self.load_json_snapshot() {
            let mut list = Vec::new();
            if let Some(arr) = root.get("tasks").and_then(serde_json::Value::as_array) {
                for t in arr {
                    let status = t.get("status").and_then(serde_json::Value::as_str).unwrap_or("pending");
                    if status == "done" || status == "completed" {
                        continue;
                    }
                    list.push(AcademicTask {
                        id: t.get("id").and_then(serde_json::Value::as_i64).unwrap_or(0),
                        source: t.get("source").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        title: t.get("title").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        course: t.get("course").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        due_ts: t.get("due_ts").and_then(serde_json::Value::as_i64),
                        status: status.to_string(),
                        priority: t.get("priority").and_then(serde_json::Value::as_i64).unwrap_or(1) as i32,
                        item_type: t.get("item_type").and_then(serde_json::Value::as_str).unwrap_or("tarea").to_string(),
                        author: t.get("author").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                        notes: t.get("notes").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                    });
                }
            }
            list.sort_by_key(|t| (t.due_ts.is_none(), t.due_ts.unwrap_or(i64::MAX), -t.priority, t.id));
            list
        } else {
            if !self.db_path.is_file() {
                return Ok(Vec::new());
            }
            let conn = self.connect_ro()?;
            let mut stmt = conn
                .prepare(
                    "SELECT id, source, title, course, due_ts, status, priority, item_type, author, notes \
                     FROM tasks WHERE status != 'done' AND status != 'completed' \
                     ORDER BY (due_ts IS NULL) ASC, due_ts ASC, priority DESC, id ASC",
                )
                .map_err(|e| format!("SQL error en tasks: {e}"))?;

            let rows = stmt
                .query_map([], |row| {
                    let source: Option<String> = row.get(1)?;
                    let title: Option<String> = row.get(2)?;
                    let course_col: Option<String> = row.get(3)?;
                    let status: Option<String> = row.get(5)?;
                    let priority: Option<i32> = row.get(6)?;
                    let item_type: Option<String> = row.get(7)?;
                    let author: Option<String> = row.get(8)?;
                    let notes: Option<String> = row.get(9)?;
                    Ok(AcademicTask {
                        id: row.get(0)?,
                        source: source.unwrap_or_default(),
                        title: title.unwrap_or_default(),
                        course: course_col.unwrap_or_default(),
                        due_ts: row.get(4)?,
                        status: status
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "pending".to_string()),
                        priority: priority.unwrap_or(1),
                        item_type: item_type
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "tarea".to_string()),
                        author: author.unwrap_or_default(),
                        notes: notes.unwrap_or_default(),
                    })
                })
                .map_err(|e| format!("Error consultando tasks: {e}"))?;

            let mut list = Vec::new();
            for r in rows {
                list.push(r.map_err(|e| format!("Fila inválida en tasks: {e}"))?);
            }
            list
        };

        if !include_announcements {
            tasks.retain(|t| fold_text(&t.item_type) != "anuncio");
        }
        let needle = fold_text(course);
        if !needle.is_empty() {
            tasks.retain(|t| {
                fold_text(&t.course).contains(&needle) || fold_text(&t.title).contains(&needle)
            });
        }
        Ok(tasks)
    }

    fn get_active_timer(&self) -> Result<StudyTimerStatus, String> {
        if let Some(root) = self.load_json_snapshot() {
            if let Some(arr) = root.get("study_sessions").and_then(serde_json::Value::as_array) {
                for s in arr.iter().rev() {
                    if s.get("end_ts").is_none_or(serde_json::Value::is_null) {
                        let start_ts = s.get("start_ts").and_then(serde_json::Value::as_i64).unwrap_or(0);
                        let now = Utc::now().timestamp();
                        return Ok(StudyTimerStatus {
                            active: true,
                            label: s.get("label").and_then(serde_json::Value::as_str).unwrap_or("").to_string(),
                            start_ts: Some(start_ts),
                            elapsed_sec: (now - start_ts).max(0),
                        });
                    }
                }
            }
            return Ok(StudyTimerStatus {
                active: false,
                label: String::new(),
                start_ts: None,
                elapsed_sec: 0,
            });
        }
        if !self.db_path.is_file() {
            return Ok(StudyTimerStatus {
                active: false,
                label: String::new(),
                start_ts: None,
                elapsed_sec: 0,
            });
        }
        let conn = self.connect_ro()?;
        let mut stmt = conn
            .prepare(
                "SELECT label, start_ts FROM study_sessions WHERE end_ts IS NULL ORDER BY id DESC LIMIT 1",
            )
            .map_err(|e| format!("SQL error en study_sessions: {e}"))?;

        let mut rows = stmt
            .query([])
            .map_err(|e| format!("Error consultando study_sessions: {e}"))?;
        if let Some(row) = rows.next().map_err(|e| format!("Error leyendo fila: {e}"))? {
            let label: Option<String> = row.get(0).unwrap_or(None);
            let start_ts: i64 = row.get(1).unwrap_or(0);
            let now = Utc::now().timestamp();
            let elapsed = (now - start_ts).max(0);
            Ok(StudyTimerStatus {
                active: true,
                label: label.unwrap_or_default(),
                start_ts: Some(start_ts),
                elapsed_sec: elapsed,
            })
        } else {
            Ok(StudyTimerStatus {
                active: false,
                label: String::new(),
                start_ts: None,
                elapsed_sec: 0,
            })
        }
    }

    fn get_known_courses(&self) -> Result<Vec<String>, String> {
        if let Some(root) = self.load_json_snapshot() {
            let mut seen: BTreeMap<String, String> = BTreeMap::new();
            if let Some(arr) = root.get("tasks").and_then(serde_json::Value::as_array) {
                for t in arr {
                    if let Some(c) = t.get("course").and_then(serde_json::Value::as_str) {
                        let trimmed = c.trim();
                        if !trimmed.is_empty() {
                            seen.entry(fold_text(trimmed)).or_insert_with(|| trimmed.to_string());
                        }
                    }
                }
            }
            if let Some(arr) = root.get("weekly_schedule").and_then(serde_json::Value::as_array) {
                for b in arr {
                    if let Some(t) = b.get("title").and_then(serde_json::Value::as_str) {
                        let trimmed = t.trim();
                        if !trimmed.is_empty() {
                            seen.entry(fold_text(trimmed)).or_insert_with(|| trimmed.to_string());
                        }
                    }
                }
            }
            return Ok(seen.into_values().collect());
        }
        if !self.db_path.is_file() {
            return Ok(Vec::new());
        }
        let conn = self.connect_ro()?;
        let mut seen: BTreeMap<String, String> = BTreeMap::new();

        {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT course FROM tasks WHERE course IS NOT NULL AND TRIM(course) != ''",
                )
                .map_err(|e| format!("SQL error en tasks courses: {e}"))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| format!("Error leyendo cursos: {e}"))?;
            for c in rows.flatten() {
                let trimmed = c.trim().to_string();
                let key = fold_text(&trimmed);
                seen.entry(key).or_insert(trimmed);
            }
        }

        {
            let mut stmt = conn
                .prepare(
                    "SELECT DISTINCT title FROM weekly_schedule WHERE title IS NOT NULL AND TRIM(title) != ''",
                )
                .map_err(|e| format!("SQL error en weekly_schedule courses: {e}"))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| format!("Error leyendo clases: {e}"))?;
            for t in rows.flatten() {
                let trimmed = t.trim().to_string();
                let key = fold_text(&trimmed);
                seen.entry(key).or_insert(trimmed);
            }
        }

        let mut values: Vec<String> = seen.into_values().collect();
        values.sort();
        Ok(values)
    }

    fn add_event(
        &self,
        title: &str,
        start_iso: &str,
        end_iso: &str,
        category: &str,
        location: &str,
    ) -> Result<String, String> {
        let clean_title = title.trim();
        let clean_start = start_iso.trim();
        if clean_title.is_empty() || clean_start.is_empty() {
            return Err("Se requieren título y fecha/hora de inicio para el evento.".to_string());
        }
        let mut args = vec![
            "add-event".to_string(),
            clean_title.to_string(),
            clean_start.to_string(),
        ];
        if !end_iso.is_empty() || !category.is_empty() || !location.is_empty() {
            args.push(end_iso.to_string());
        }
        if !category.is_empty() || !location.is_empty() {
            args.push(if category.is_empty() {
                "general".to_string()
            } else {
                category.to_string()
            });
        }
        if !location.is_empty() {
            args.push(location.to_string());
        }
        self.run_cal(&args)
    }

    fn add_schedule(
        &self,
        weekday: i32,
        start_hhmm: &str,
        end_hhmm: &str,
        title: &str,
        location: &str,
        category: &str,
    ) -> Result<String, String> {
        if !(1..=7).contains(&weekday) {
            return Err("El día de la semana debe estar entre 1 y 7.".to_string());
        }
        let mut args = vec![
            "add-schedule".to_string(),
            weekday.to_string(),
            start_hhmm.to_string(),
            end_hhmm.to_string(),
            title.trim().to_string(),
        ];
        if !location.is_empty() || !category.is_empty() {
            args.push(location.to_string());
        }
        if !category.is_empty() {
            args.push(category.to_string());
        }
        self.run_cal(&args)
    }

    fn add_task(&self, title: &str, due_iso: &str, course: &str) -> Result<String, String> {
        let clean_title = title.trim();
        if clean_title.is_empty() {
            return Err("Se requiere un título para la tarea.".to_string());
        }
        let mut args = vec!["add-task".to_string(), clean_title.to_string()];
        if !due_iso.is_empty() || !course.is_empty() {
            args.push(due_iso.to_string());
        }
        if !course.is_empty() {
            args.push(course.to_string());
        }
        self.run_cal(&args)
    }

    fn complete_task(&self, task_id: i64) -> Result<String, String> {
        self.run_cal(&["done-task".to_string(), task_id.to_string()])
    }

    fn timer_start(&self, label: &str) -> Result<StudyTimerStatus, String> {
        let clean_label = label.trim();
        let mut args = vec!["timer".to_string(), "start".to_string()];
        if !clean_label.is_empty() {
            args.push(clean_label.to_string());
        }
        self.run_cal(&args)?;
        if self.effective_dry_dispatch() {
            return Ok(StudyTimerStatus {
                active: true,
                label: if clean_label.is_empty() {
                    "estudio".to_string()
                } else {
                    clean_label.to_string()
                },
                start_ts: Some(Utc::now().timestamp()),
                elapsed_sec: 0,
            });
        }
        self.get_active_timer()
    }

    fn timer_stop(&self) -> Result<StudyTimerStatus, String> {
        self.run_cal(&["timer".to_string(), "stop".to_string()])?;
        if self.effective_dry_dispatch() {
            return Ok(StudyTimerStatus {
                active: false,
                label: String::new(),
                start_ts: None,
                elapsed_sec: 0,
            });
        }
        self.get_active_timer()
    }

    fn toggle_ui(&self) -> Result<String, String> {
        let argv = vec![self.ui_bin.clone(), "--toggle".to_string()];
        if self.effective_dry_dispatch() {
            record_dry_dispatch("carlos-cal-ui", argv);
            return Ok("dry:carlos-cal-ui --toggle".to_string());
        }
        launch_ui_detached(&argv)?;
        Ok("carlos-cal-ui --toggle".to_string())
    }
}

// ---------------------------------------------------------------------------
// Command Handlers (exact Spanish voice output parity with core/handlers.py)
// ---------------------------------------------------------------------------

pub fn fmt_hhmm(ts: i64) -> String {
    let tz = lima_tz();
    let dt = Utc
        .timestamp_opt(ts, 0)
        .single()
        .unwrap_or_else(Utc::now)
        .with_timezone(&tz);
    dt.format("%H:%M").to_string()
}

pub fn fmt_min(minutes: i32) -> String {
    let h = minutes.div_euclid(60);
    let m = minutes.rem_euclid(60);
    format!("{h:02}:{m:02}")
}

pub fn fmt_date_es(d: NaiveDate) -> String {
    let wd_idx = d.weekday().num_days_from_monday() as usize;
    let month_idx = d.month() as usize;
    format!("{} {} de {}", DIAS_ES[wd_idx], d.day(), MESES_ES[month_idx])
}

fn action_result(estado: &str, mensaje_voz: &str, cerrar_notice: bool, detalle_log: &str) -> ActionResult {
    ActionResult {
        estado: estado.to_string(),
        mensaje_voz: mensaje_voz.to_string(),
        cerrar_notice,
        delegate_prompt: String::new(),
        delegate_route: String::new(),
        detalle_log: detalle_log.to_string(),
        notice_dismissed: false,
    }
}

fn param_str(params: &Map<String, Value>, key: &str) -> String {
    match params.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn param_i64(params: &Map<String, Value>, key: &str) -> Option<i64> {
    match params.get(key) {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn param_bool(params: &Map<String, Value>, key: &str) -> bool {
    match params.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

pub trait CommandHandler {
    fn name(&self) -> &'static str;
    fn can_handle(&self, accion: &str) -> bool;
    fn handle(&self, accion: &str, params: &Map<String, Value>) -> ActionResult;
}

pub struct CalendarHandler<R: AgendaRepository = CarlosCalRepository> {
    pub repo: R,
}

impl<R: AgendaRepository> CalendarHandler<R> {
    pub const ACTIONS: &'static [&'static str] = &[
        "agenda_day",
        "agenda_week",
        "agenda_next",
        "agenda_open_ui",
        "agenda_timer_start",
        "agenda_timer_stop",
        "agenda_timer_status",
        "agenda_add_task",
        "agenda_add_event",
    ];

    pub fn new(repo: R) -> Self {
        Self { repo }
    }

    pub fn handle_day_at(
        &self,
        params: &Map<String, Value>,
        today: NaiveDate,
    ) -> ActionResult {
        let date_iso = param_str(params, "date_iso");
        let day_offset = param_i64(params, "day_offset").unwrap_or(0);

        let target_date = if !date_iso.is_empty() {
            match NaiveDate::parse_from_str(&date_iso, "%Y-%m-%d") {
                Ok(d) => d,
                Err(_) => {
                    return action_result(
                        "aclarar",
                        "No entendí esa fecha.",
                        true,
                        &format!("agenda_day:bad_date:{date_iso}"),
                    );
                }
            }
        } else {
            today + ChronoDuration::days(day_offset)
        };

        let prefix = if target_date == today {
            format!("Para hoy {}", fmt_date_es(target_date))
        } else if target_date == today + ChronoDuration::days(1) {
            format!("Para mañana {}", fmt_date_es(target_date))
        } else {
            format!("Para el {}", fmt_date_es(target_date))
        };

        let summary = match self.repo.get_day_summary(target_date) {
            Ok(s) => s,
            Err(err) => return action_result("error", &err, true, "agenda_day:error"),
        };

        let mut parts: Vec<String> = Vec::new();
        if !summary.classes.is_empty() {
            let cls_txt = summary
                .classes
                .iter()
                .take(4)
                .map(|c| format!("{} a las {}", c.title, fmt_min(c.start_min)))
                .collect::<Vec<_>>()
                .join("; ");
            parts.push(format!("tienes clases: {cls_txt}"));
        }
        if !summary.events.is_empty() {
            let ev_txt = summary
                .events
                .iter()
                .take(4)
                .map(|e| format!("{} a las {}", e.title, fmt_hhmm(e.start_ts)))
                .collect::<Vec<_>>()
                .join("; ");
            parts.push(format!("eventos: {ev_txt}"));
        }
        if !summary.tasks_due.is_empty() {
            let t_txt = summary
                .tasks_due
                .iter()
                .take(4)
                .map(|t| {
                    if t.course.is_empty() {
                        t.title.clone()
                    } else {
                        format!("{} en {}", t.title, t.course)
                    }
                })
                .collect::<Vec<_>>()
                .join("; ");
            parts.push(format!("entregas: {t_txt}"));
        }

        let msg = if parts.is_empty() {
            let mut base = format!("{prefix} no tienes eventos ni clases fijas");
            if !summary.tasks_undated.is_empty() {
                let sample = summary
                    .tasks_undated
                    .iter()
                    .take(3)
                    .map(|t| {
                        if t.course.is_empty() {
                            t.title.clone()
                        } else {
                            format!("{} en {}", t.title, t.course)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                base.push_str(&format!(
                    "; tienes {} tareas sin fecha fija: {sample}.",
                    summary.tasks_undated.len()
                ));
            } else {
                base.push('.');
            }
            base
        } else {
            format!("{prefix}, {}.", parts.join("; "))
        };

        action_result(
            "confirmada",
            &msg,
            true,
            &format!("agenda_day:{}", target_date.format("%Y-%m-%d")),
        )
    }

    pub fn handle_week_at(&self, now: i64) -> ActionResult {
        let horizon = now + 7 * 86_400;
        let events = match self.repo.get_range_agenda(now, horizon) {
            Ok(ev) => ev,
            Err(e) => return action_result("error", &e, true, "agenda_week:error"),
        };
        let all_tasks = match self.repo.get_pending_tasks("", true) {
            Ok(ts) => ts,
            Err(e) => return action_result("error", &e, true, "agenda_week:error"),
        };
        let tasks: Vec<AcademicTask> = all_tasks
            .into_iter()
            .filter(|t| matches!(t.due_ts, Some(due) if due >= now && due <= horizon))
            .collect();

        if events.is_empty() && tasks.is_empty() {
            return action_result(
                "confirmada",
                "No tienes eventos ni entregas con fecha para los próximos 7 días.",
                true,
                "agenda_week:0",
            );
        }

        let mut chunks: Vec<String> = Vec::new();
        if !events.is_empty() {
            chunks.push(format!(
                "{} evento(s), empezando por {}",
                events.len(),
                events[0].title
            ));
        }
        if !tasks.is_empty() {
            chunks.push(format!(
                "{} entrega(s), la más próxima: {}",
                tasks.len(),
                tasks[0].title
            ));
        }

        action_result(
            "confirmada",
            &format!("En los próximos 7 días tienes {}.", chunks.join(" y ")),
            true,
            &format!("agenda_week:{}:{}", events.len(), tasks.len()),
        )
    }

    pub fn handle_next_at(&self, now: i64) -> ActionResult {
        let upcoming = match self.repo.get_next_upcoming(Some(now), 1) {
            Ok(u) => u,
            Err(e) => return action_result("error", &e, true, "agenda_next:error"),
        };
        if upcoming.is_empty() {
            return action_result(
                "confirmada",
                "No tienes próximos eventos ni clases registradas.",
                true,
                "agenda_next:0",
            );
        }
        let ev = &upcoming[0];
        let delta_min = ((ev.start_ts - now).div_euclid(60)).max(0);
        let when = if delta_min < 60 {
            format!("en {delta_min} minutos")
        } else {
            let hours = delta_min / 60;
            let mins = delta_min % 60;
            if mins > 0 {
                format!("en {hours} horas y {mins} minutos")
            } else {
                format!("en {hours} horas")
            }
        };

        action_result(
            "confirmada",
            &format!(
                "Lo siguiente es {} a las {} ({when}).",
                ev.title,
                fmt_hhmm(ev.start_ts)
            ),
            true,
            &format!("agenda_next:{}", ev.title),
        )
    }
}

impl<R: AgendaRepository> CommandHandler for CalendarHandler<R> {
    fn name(&self) -> &'static str {
        "calendar"
    }

    fn can_handle(&self, accion: &str) -> bool {
        Self::ACTIONS.contains(&accion)
    }

    fn handle(&self, accion: &str, params: &Map<String, Value>) -> ActionResult {
        match accion {
            "agenda_open_ui" => match self.repo.toggle_ui() {
                Ok(detail) => {
                    let det = if detail.is_empty() {
                        "carlos-cal-ui --toggle".to_string()
                    } else {
                        detail
                    };
                    action_result("enviada", "", true, &det)
                }
                Err(e) => action_result("error", &e, true, "agenda_open_ui:error"),
            },
            "agenda_day" => self.handle_day_at(params, now_lima().date_naive()),
            "agenda_week" => self.handle_week_at(Utc::now().timestamp()),
            "agenda_next" => self.handle_next_at(Utc::now().timestamp()),
            "agenda_timer_start" => {
                let mut label = param_str(params, "label");
                if label.is_empty() {
                    label = param_str(params, "target");
                }
                match self.repo.timer_start(&label) {
                    Ok(st) => {
                        let lbl_txt = if st.label.is_empty() {
                            String::new()
                        } else {
                            format!(" de {}", st.label)
                        };
                        action_result(
                            "confirmada",
                            &format!("Temporizador de estudio{lbl_txt} iniciado."),
                            true,
                            &format!("timer_start:{}", st.label),
                        )
                    }
                    Err(e) => action_result("error", &e, true, "timer_start:error"),
                }
            }
            "agenda_timer_stop" => match self.repo.timer_stop() {
                Ok(_) => action_result(
                    "confirmada",
                    "Temporizador de estudio detenido.",
                    true,
                    "timer_stop",
                ),
                Err(e) => action_result("error", &e, true, "timer_stop:error"),
            },
            "agenda_timer_status" => match self.repo.get_active_timer() {
                Ok(st) => {
                    if !st.active {
                        action_result(
                            "confirmada",
                            "No tienes ningún temporizador de estudio activo.",
                            true,
                            "timer_status:inactive",
                        )
                    } else {
                        let mins = st.elapsed_sec.div_euclid(60);
                        let lbl = if st.label.is_empty() {
                            String::new()
                        } else {
                            format!(" en {}", st.label)
                        };
                        action_result(
                            "confirmada",
                            &format!("Llevas {mins} minutos{lbl}."),
                            true,
                            &format!("timer_status:{mins}m"),
                        )
                    }
                }
                Err(e) => action_result("error", &e, true, "timer_status:error"),
            },
            "agenda_add_task" => {
                let title = param_str(params, "title");
                if title.is_empty() {
                    return action_result(
                        "aclarar",
                        "Dime el título de la tarea que quieres agregar.",
                        true,
                        "agenda_add_task:missing",
                    );
                }
                let course = param_str(params, "course");
                let due_iso = param_str(params, "due_iso");
                match self.repo.add_task(&title, &due_iso, &course) {
                    Ok(_) => action_result(
                        "confirmada",
                        &format!("Agregué la tarea {title}."),
                        true,
                        &format!("agenda_add_task:{title}"),
                    ),
                    Err(e) => action_result("error", &e, true, "agenda_add_task:error"),
                }
            }
            "agenda_add_event" => {
                let title = param_str(params, "title");
                let start_iso = param_str(params, "start_iso");
                if title.is_empty() || start_iso.is_empty() {
                    return action_result(
                        "aclarar",
                        "Indica el título y la hora de inicio del evento.",
                        true,
                        "agenda_add_event:missing",
                    );
                }
                let end_iso = param_str(params, "end_iso");
                let mut category = param_str(params, "category");
                if category.is_empty() {
                    category = "general".to_string();
                }
                let location = param_str(params, "location");
                match self
                    .repo
                    .add_event(&title, &start_iso, &end_iso, &category, &location)
                {
                    Ok(_) => action_result(
                        "confirmada",
                        &format!("Agendé {title}."),
                        true,
                        &format!("agenda_add_event:{title}"),
                    ),
                    Err(e) => action_result("error", &e, true, "agenda_add_event:error"),
                }
            }
            _ => action_result(
                "aclarar",
                "No reconocí esa orden de agenda.",
                true,
                &format!("calendar:unknown:{accion}"),
            ),
        }
    }
}

pub struct UnifiedTasksHandler<R: AgendaRepository = CarlosCalRepository> {
    pub repo: R,
}

impl<R: AgendaRepository> UnifiedTasksHandler<R> {
    pub const ACTIONS: &'static [&'static str] = &["tasks_list", "tasks_done"];

    pub fn new(repo: R) -> Self {
        Self { repo }
    }
}

impl<R: AgendaRepository> CommandHandler for UnifiedTasksHandler<R> {
    fn name(&self) -> &'static str {
        "tasks"
    }

    fn can_handle(&self, accion: &str) -> bool {
        Self::ACTIONS.contains(&accion)
    }

    fn handle(&self, accion: &str, params: &Map<String, Value>) -> ActionResult {
        match accion {
            "tasks_list" => {
                let course = param_str(params, "course");
                let only_today = param_bool(params, "only_today");
                let mut tasks = match self.repo.get_pending_tasks(&course, true) {
                    Ok(t) => t,
                    Err(e) => return action_result("error", &e, true, "tasks_list:error"),
                };
                if only_today {
                    let today = now_lima().date_naive();
                    let (start_ts, end_ts) = CarlosCalRepository::day_bounds(today);
                    tasks.retain(|t| matches!(t.due_ts, Some(due) if due >= start_ts && due < end_ts));
                }
                let scope = if course.is_empty() {
                    String::new()
                } else {
                    format!(" de {course}")
                };
                if tasks.is_empty() {
                    return action_result(
                        "confirmada",
                        &format!("No tienes tareas pendientes{scope}."),
                        true,
                        &format!("tasks_list:0:{course}"),
                    );
                }
                let summary = tasks
                    .iter()
                    .take(5)
                    .map(|t| {
                        if !t.course.is_empty() && course.is_empty() {
                            format!("{} ({})", t.title, t.course)
                        } else {
                            t.title.clone()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                let extra = if tasks.len() > 5 {
                    format!(" Y {} más.", tasks.len() - 5)
                } else {
                    String::new()
                };
                action_result(
                    "confirmada",
                    &format!("Tienes {} pendientes{scope}: {summary}.{extra}", tasks.len()),
                    true,
                    &format!("tasks_list:{}:{course}", tasks.len()),
                )
            }
            "tasks_done" => {
                if let Some(tid) = param_i64(params, "task_id") {
                    return match self.repo.complete_task(tid) {
                        Ok(_) => action_result(
                            "confirmada",
                            "Tarea marcada como completada.",
                            true,
                            &format!("tasks_done:{tid}"),
                        ),
                        Err(e) => action_result("error", &e, true, "tasks_done:error"),
                    };
                }
                let query = param_str(params, "query");
                let tasks = match self.repo.get_pending_tasks("", true) {
                    Ok(t) => t,
                    Err(e) => return action_result("error", &e, true, "tasks_done:error"),
                };
                let matches: Vec<AcademicTask> = if !query.is_empty() {
                    let q = fold_text(&query);
                    tasks
                        .into_iter()
                        .filter(|t| {
                            fold_text(&t.title).contains(&q) || fold_text(&t.course).contains(&q)
                        })
                        .collect()
                } else {
                    tasks.into_iter().take(2).collect()
                };

                if matches.len() == 1 {
                    let m = &matches[0];
                    match self.repo.complete_task(m.id) {
                        Ok(_) => action_result(
                            "confirmada",
                            &format!("Marqué como completada: {}.", m.title),
                            true,
                            &format!("tasks_done:{}", m.id),
                        ),
                        Err(e) => action_result("error", &e, true, "tasks_done:error"),
                    }
                } else if matches.len() > 1 {
                    let names = matches
                        .iter()
                        .take(3)
                        .map(|m| m.title.as_str())
                        .collect::<Vec<_>>()
                        .join("; ");
                    action_result(
                        "aclarar",
                        &format!("Encontré varias tareas ({names}). ¿Cuál completaste?"),
                        true,
                        "tasks_done:ambiguous",
                    )
                } else {
                    action_result(
                        "aclarar",
                        "No encontré esa tarea pendiente.",
                        true,
                        "tasks_done:not_found",
                    )
                }
            }
            _ => action_result(
                "aclarar",
                "Orden de tareas no reconocida.",
                true,
                &format!("tasks:unknown:{accion}"),
            ),
        }
    }
}

pub struct HandlerRegistry {
    handlers: Vec<Box<dyn CommandHandler>>,
}

impl Default for HandlerRegistry {
    fn default() -> Self {
        Self::build_default(None)
    }
}

impl HandlerRegistry {
    pub fn new(handlers: Vec<Box<dyn CommandHandler>>) -> Self {
        Self { handlers }
    }

    pub fn register(&mut self, handler: Box<dyn CommandHandler>) {
        self.handlers.push(handler);
    }

    pub fn dispatch(&self, accion: &str, params: &Map<String, Value>) -> Option<ActionResult> {
        for h in &self.handlers {
            if h.can_handle(accion) {
                return Some(h.handle(accion, params));
            }
        }
        None
    }

    pub fn build_default(repo: Option<CarlosCalRepository>) -> Self {
        let r = repo.unwrap_or_default();
        Self::new(vec![
            Box::new(CalendarHandler::new(r.clone())),
            Box::new(UnifiedTasksHandler::new(r)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn create_fixture_agenda_db(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                external_id TEXT UNIQUE,
                source TEXT NOT NULL,
                title TEXT NOT NULL,
                description TEXT DEFAULT '',
                start_ts INTEGER NOT NULL,
                end_ts INTEGER,
                all_day INTEGER DEFAULT 0,
                category TEXT DEFAULT 'general',
                location TEXT DEFAULT '',
                notified_mask INTEGER DEFAULT 0,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS weekly_schedule (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                weekday INTEGER NOT NULL,
                start_min INTEGER NOT NULL,
                end_min INTEGER NOT NULL,
                title TEXT NOT NULL,
                location TEXT DEFAULT '',
                category TEXT DEFAULT 'clase'
            );
            CREATE TABLE IF NOT EXISTS tasks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                external_id TEXT UNIQUE,
                source TEXT NOT NULL,
                title TEXT NOT NULL,
                course TEXT DEFAULT '',
                due_ts INTEGER,
                status TEXT DEFAULT 'pending',
                priority INTEGER DEFAULT 1,
                notes TEXT DEFAULT '',
                notified_mask INTEGER DEFAULT 0,
                updated_at INTEGER NOT NULL,
                item_type TEXT DEFAULT 'tarea',
                author TEXT DEFAULT 'Tú'
            );
            CREATE TABLE IF NOT EXISTS study_sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                label TEXT NOT NULL,
                start_ts INTEGER NOT NULL,
                end_ts INTEGER,
                duration_sec INTEGER DEFAULT 0
            );
            DELETE FROM events;
            DELETE FROM weekly_schedule;
            DELETE FROM tasks;
            DELETE FROM study_sessions;
            ",
        )
        .unwrap();

        let target_date = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(); // Martes (ISO weekday 2)
        let (day_start, _) = CarlosCalRepository::day_bounds(target_date);

        conn.execute(
            "INSERT INTO weekly_schedule (weekday, start_min, end_min, title, location, category) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![2, 480, 600, "Compiladores", "Aula 301", "clase"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO events (source, title, start_ts, end_ts, all_day, category, location, description, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "manual",
                "Asesoría tesis",
                day_start + 15 * 3600,
                day_start + 16 * 3600,
                0,
                "academico",
                "Meet",
                "",
                day_start
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (source, title, course, due_ts, status, priority, item_type, author, notes, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                "classroom",
                "Laboratorio AST",
                "Compiladores",
                day_start + 20 * 3600,
                "pending",
                2,
                "tarea",
                "Prof. Perez",
                "",
                day_start
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO tasks (source, title, course, due_ts, status, priority, item_type, author, notes, updated_at) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "classroom",
                "Aviso feriado",
                "Compiladores",
                "pending",
                1,
                "anuncio",
                "Secretaría",
                "",
                day_start
            ],
        )
        .unwrap();
    }

    #[test]
    fn test_ro_connection_blocks_sql_writes_and_reads_handlers() {
        let dir = std::env::temp_dir().join(format!("carlos_agenda_test_{}", std::process::id()));
        let db_path = dir.join("agenda.db");
        create_fixture_agenda_db(&db_path);

        let repo = CarlosCalRepository::new(Some(db_path.clone()), None, None).with_dry_dispatch(true);
        let ro_conn = repo.connect_ro().unwrap();
        let write_attempt = ro_conn.execute("DELETE FROM events", []);
        assert!(
            write_attempt.is_err(),
            "Read-only connection MUST reject SQL mutations!"
        );

        let target_date = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let (day_start, _) = CarlosCalRepository::day_bounds(target_date);

        let cal = CalendarHandler::new(repo.clone());
        let mut p = Map::new();
        p.insert("date_iso".into(), json!("2026-12-15"));
        let res_day = cal.handle_day_at(&p, target_date);
        assert_eq!(res_day.estado, "confirmada");
        assert_eq!(
            res_day.mensaje_voz,
            "Para hoy martes 15 de diciembre, tienes clases: Compiladores a las 08:00; eventos: Asesoría tesis a las 15:00; entregas: Laboratorio AST en Compiladores."
        );

        let res_next = cal.handle_next_at(day_start + 7 * 3600 + 30 * 60);
        assert_eq!(res_next.estado, "confirmada");
        assert_eq!(
            res_next.mensaje_voz,
            "Lo siguiente es Compiladores a las 08:00 (en 30 minutos)."
        );

        let res_week = cal.handle_week_at(day_start);
        assert_eq!(res_week.estado, "confirmada");
        assert!(res_week.mensaje_voz.contains("1 evento(s)"));
        assert!(res_week.mensaje_voz.contains("1 entrega(s)"));

        // Mutations go via dry-run carlos-cal without touching DB
        let res_ui = cal.handle("agenda_open_ui", &Map::new());
        assert_eq!(res_ui.estado, "enviada");
        assert_eq!(res_ui.detalle_log, "dry:carlos-cal-ui --toggle");

        let mut tp = Map::new();
        tp.insert("label".into(), json!("Compiladores"));
        let res_timer = cal.handle("agenda_timer_start", &tp);
        assert_eq!(
            res_timer.mensaje_voz,
            "Temporizador de estudio de Compiladores iniciado."
        );

        let tasks_handler = UnifiedTasksHandler::new(repo);
        let res_list = tasks_handler.handle("tasks_list", &Map::new());
        assert_eq!(res_list.estado, "confirmada");
        assert!(res_list.mensaje_voz.contains("Laboratorio AST (Compiladores)"));

        let mut dp = Map::new();
        dp.insert("query".into(), json!("ast"));
        let res_done = tasks_handler.handle("tasks_done", &dp);
        assert_eq!(res_done.estado, "confirmada");
        assert_eq!(
            res_done.mensaje_voz,
            "Marqué como completada: Laboratorio AST."
        );
    }

    #[test]
    fn test_real_agenda_db_readonly_if_exists() {
        let real_path = default_agenda_db();
        if real_path.is_file() {
            let repo = CarlosCalRepository::new(Some(real_path), None, None).with_dry_dispatch(true);
            let conn = repo.connect_ro().expect("must open real agenda.db in RO mode");
            assert!(
                conn.execute("CREATE TABLE _forbidden_probe (id INT)", [])
                    .is_err()
            );
            let _ = repo.get_known_courses().expect("known courses RO query");
            let _ = repo.get_pending_tasks("", true).expect("pending tasks RO query");
            let _ = repo.get_active_timer().expect("active timer RO query");
        }
    }
}
