//! Almacén atómico basado en JSON (`agenda.json`) con bloqueo `flock` y espejo Markdown (`agenda.md`).
//!
//! Reemplaza por completo a SQLite: sin dependencias C ni esquema rígido, con lecturas
//! instantáneas y escrituras atómicas (`.tmp.<pid>` + `sync_all` + `rename`).

use crate::config::{default_markdown_path, default_store_path, write_atomic};
use crate::error::{CalError, Result};
use crate::models::{
    AgendaData, CalendarInfo, Event, MonthDay, MonthSummary, NewEvent, NewTask, ScheduleBlock,
    StudySession, Task, TaskStatus, TimerStatus,
};
use crate::time_lima::{
    MONTH_NAMES_ES, day_bounds, days_in_month, format_time_12h, format_ts_local, from_ts_lima,
    now_lima, now_ts, today_ymd, weekday_for_ymd,
};
use chrono::{Datelike, Timelike};
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write as FmtWrite;
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

const WEEKDAY_NAMES_ES: [&str; 8] = [
    "",
    "Lunes",
    "Martes",
    "Miércoles",
    "Jueves",
    "Viernes",
    "Sábado",
    "Domingo",
];

struct CachedSnapshot {
    mtime: Option<SystemTime>,
    len: u64,
    data: Rc<AgendaData>,
}

/// Almacén JSON de Carlos Agenda (respaldado por archivo atómico con caché `mtime+size` o en memoria).
pub struct AgendaStore {
    path: PathBuf,
    in_memory: Option<RefCell<AgendaData>>,
    disk_cache: RefCell<Option<CachedSnapshot>>,
}

struct FileLock {
    _file: File,
}

impl FileLock {
    fn acquire(store_path: &Path) -> Result<Self> {
        if let Some(parent) = store_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| CalError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let lock_path = store_path.with_extension("lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|source| CalError::Io {
                path: lock_path.clone(),
                source,
            })?;
        // SAFETY: fd válido abierto por OpenOptions; bloqueo exclusivo POSIX.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(CalError::Io {
                path: lock_path,
                source: std::io::Error::last_os_error(),
            });
        }
        Ok(Self { _file: file })
    }
}

impl AgendaStore {
    /// Abre el almacén por defecto (`~/.local/share/carlos-calendar/agenda.json`).
    pub fn open_default() -> Result<Self> {
        let path = default_store_path()?;
        Self::open(&path)
    }

    /// Abre o inicializa el almacén JSON en `path`.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|source| CalError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let store = Self {
            path: path.to_path_buf(),
            in_memory: None,
            disk_cache: RefCell::new(None),
        };
        if !path.is_file() {
            let initial = AgendaData::default();
            let bytes = serde_json::to_vec_pretty(&initial)?;
            write_atomic(path, &bytes)?;
        }
        Ok(store)
    }

    /// Almacén en memoria para tests unitarios.
    pub fn open_in_memory() -> Result<Self> {
        Ok(Self {
            path: PathBuf::from(":memory:"),
            in_memory: Some(RefCell::new(AgendaData::default())),
            disk_cache: RefCell::new(None),
        })
    }

    /// Ruta del archivo `agenda.json`.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load_disk_uncached(&self) -> Result<(Option<SystemTime>, u64, AgendaData)> {
        let meta = match fs::metadata(&self.path) {
            Ok(m) if m.is_file() => m,
            _ => return Ok((None, 0, AgendaData::default())),
        };
        let mtime = meta.modified().ok();
        let len = meta.len();
        let raw = fs::read_to_string(&self.path).map_err(|source| CalError::Io {
            path: self.path.clone(),
            source,
        })?;
        if raw.trim().is_empty() {
            return Ok((mtime, len, AgendaData::default()));
        }
        let parsed: AgendaData = serde_json::from_str(&raw)?;
        Ok((mtime, len, parsed))
    }

    /// Devuelve una referencia compartida `Rc<AgendaData>` validada por `(mtime, size)` en `< 1 µs`
    /// si el archivo `agenda.json` no cambió en disco (0 lecturas y 0 parseos JSON redundantes).
    pub fn load_shared(&self) -> Result<Rc<AgendaData>> {
        if let Some(mem) = &self.in_memory {
            return Ok(Rc::new(mem.borrow().clone()));
        }

        if let Ok(meta) = fs::metadata(&self.path)
            && meta.is_file()
        {
            let mtime = meta.modified().ok();
            let len = meta.len();
            if let Some(cached) = self.disk_cache.borrow().as_ref()
                && cached.len == len
                && cached.mtime == mtime
            {
                return Ok(Rc::clone(&cached.data));
            }
        }

        let (mtime, len, parsed) = self.load_disk_uncached()?;
        let rc = Rc::new(parsed);
        *self.disk_cache.borrow_mut() = Some(CachedSnapshot {
            mtime,
            len,
            data: Rc::clone(&rc),
        });
        Ok(rc)
    }

    /// Ejecuta una lectura de cero copias sobre `AgendaData` usando el caché `mtime+size`.
    pub fn with_data<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&AgendaData) -> T,
    {
        if let Some(mem) = &self.in_memory {
            let guard = mem.borrow();
            return Ok(f(&guard));
        }
        let rc = self.load_shared()?;
        Ok(f(&rc))
    }

    /// Lee una copia propia del JSON actual.
    pub fn load(&self) -> Result<AgendaData> {
        self.with_data(Clone::clone)
    }

    /// Ejecuta una mutación atómica bajo `flock`, guarda el JSON actualizado y refresca la caché.
    pub fn mutate<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&mut AgendaData) -> Result<T>,
    {
        if let Some(mem) = &self.in_memory {
            let mut guard = mem.borrow_mut();
            let res = f(&mut guard)?;
            guard.updated_at = now_ts();
            return Ok(res);
        }

        let _lock = FileLock::acquire(&self.path)?;
        let (_, _, mut data) = self.load_disk_uncached().unwrap_or((None, 0, AgendaData::default()));
        let res = f(&mut data)?;
        data.updated_at = now_ts();
        let bytes = serde_json::to_vec_pretty(&data)?;
        write_atomic(&self.path, &bytes)?;
        let (mtime, len) = match fs::metadata(&self.path) {
            Ok(m) => (m.modified().ok(), m.len()),
            Err(_) => (None, bytes.len() as u64),
        };
        *self.disk_cache.borrow_mut() = Some(CachedSnapshot {
            mtime,
            len,
            data: Rc::new(data),
        });
        Ok(res)
    }

    /* ---- Operaciones directas sobre AgendaData (útiles en batching de sync) ---- */

    /// Inserta o actualiza un evento dentro de un `AgendaData` ya bloqueado.
    pub fn upsert_event_in(data: &mut AgendaData, ev: &NewEvent<'_>) -> Result<i64> {
        if ev.title.trim().is_empty() {
            return Err(CalError::InvalidInput("event title cannot be empty".into()));
        }
        let source = if ev.source.is_empty() { "local" } else { ev.source };
        let category = if ev.category.is_empty() {
            "general"
        } else {
            ev.category
        };
        let end_ts = ev.end_ts.filter(|&v| v > 0);
        let ext_clean = ev.external_id.filter(|s| !s.is_empty());
        let now = now_ts();

        if let Some(ext) = ext_clean
            && let Some(existing) = data
                .events
                .iter_mut()
                .find(|e| e.external_id.as_deref() == Some(ext))
        {
            if existing.start_ts != ev.start_ts {
                existing.notified_mask = 0;
            }
            existing.source = source.to_string();
            existing.title = ev.title.to_string();
            existing.description = ev.description.to_string();
            existing.start_ts = ev.start_ts;
            existing.end_ts = end_ts;
            existing.all_day = ev.all_day;
            existing.category = category.to_string();
            existing.location = ev.location.to_string();
            existing.calendar_name = ev.calendar_name.to_string();
            existing.color_hex = ev.color_hex.map(str::to_string);
            existing.is_schedule = ev.is_schedule;
            existing.updated_at = now;
            return Ok(existing.id);
        }

        let id = alloc_id(data);
        data.events.push(Event {
            id,
            external_id: ext_clean.map(str::to_string),
            source: source.to_string(),
            title: ev.title.to_string(),
            description: ev.description.to_string(),
            start_ts: ev.start_ts,
            end_ts,
            all_day: ev.all_day,
            category: category.to_string(),
            location: ev.location.to_string(),
            calendar_name: ev.calendar_name.to_string(),
            color_hex: ev.color_hex.map(str::to_string),
            is_schedule: ev.is_schedule,
            notified_mask: 0,
            updated_at: now,
        });
        Ok(id)
    }

    /// Inserta o actualiza una tarea dentro de un `AgendaData` ya bloqueado.
    pub fn upsert_task_in(data: &mut AgendaData, task: &NewTask<'_>) -> Result<i64> {
        if task.title.trim().is_empty() {
            return Err(CalError::InvalidInput("task title cannot be empty".into()));
        }
        let source = if task.source.is_empty() {
            "local"
        } else {
            task.source
        };
        let item_type = if task.item_type.is_empty() {
            "tarea"
        } else {
            task.item_type
        };
        let author = if task.author.is_empty() {
            "Tú"
        } else {
            task.author
        };
        let priority = if task.priority > 0 { task.priority } else { 1 };
        let due_ts = task.due_ts.filter(|&v| v > 0);
        let ext_clean = task.external_id.filter(|s| !s.is_empty());
        let now = now_ts();

        if let Some(ext) = ext_clean
            && let Some(existing) = data
                .tasks
                .iter_mut()
                .find(|t| t.external_id.as_deref() == Some(ext))
        {
            if existing.due_ts != due_ts {
                existing.notified_mask = 0;
            }
            existing.source = source.to_string();
            existing.title = task.title.to_string();
            existing.course = task.course.to_string();
            existing.due_ts = due_ts;
            if !(task.preserve_done && existing.is_done()) {
                existing.status = task.status.as_str().to_string();
            }
            existing.priority = priority;
            existing.notes = task.notes.to_string();
            existing.item_type = item_type.to_string();
            existing.author = author.to_string();
            existing.updated_at = now;
            return Ok(existing.id);
        }

        let id = alloc_id(data);
        data.tasks.push(Task {
            id,
            external_id: ext_clean.map(str::to_string),
            source: source.to_string(),
            title: task.title.to_string(),
            course: task.course.to_string(),
            due_ts,
            status: task.status.as_str().to_string(),
            priority,
            notes: task.notes.to_string(),
            item_type: item_type.to_string(),
            author: author.to_string(),
            notified_mask: 0,
            updated_at: now,
        });
        Ok(id)
    }

    /// Poda eventos de una fuente específica (`gcal`, `ics`, `carlos_md`) cuyo `external_id` ya no esté vigente.
    pub fn prune_stale_events_in(
        data: &mut AgendaData,
        sources: &[&str],
        valid_external_ids: &HashSet<String>,
    ) -> usize {
        let before = data.events.len();
        data.events.retain(|ev| {
            if !sources.iter().any(|s| *s == ev.source) {
                return true;
            }
            ev.external_id
                .as_deref()
                .is_some_and(|k| valid_external_ids.contains(k))
        });
        before.saturating_sub(data.events.len())
    }

    /// Aplica el límite estricto de ventana de tiempo `[min_ts, max_ts]` (ej. -14d a +14d)
    /// eliminando eventos y tareas/anuncios antiguos o fuera de rango.
    pub fn prune_outside_window_in(data: &mut AgendaData, min_ts: i64, max_ts: i64) {
        data.events.retain(|ev| {
            let eff_end = ev.end_ts.unwrap_or(ev.start_ts).max(ev.start_ts);
            eff_end >= min_ts && ev.start_ts <= max_ts
        });
        data.tasks.retain(|t| {
            if t.is_done() {
                return false;
            }
            match t.due_ts {
                Some(due) => due >= min_ts && due <= max_ts,
                // Para tareas sin fecha, conservar solo tareas de Google Tasks o notas locales recientes,
                // descartando tareas viejas de Classroom entregadas/tardías sin fecha
                None => {
                    if t.source == "classroom" {
                        !t.notes.contains("(tarde)") && t.updated_at >= min_ts
                    } else {
                        true
                    }
                }
            }
        });
    }

    /// Actualiza metadatos de calendarios sincronizados.
    pub fn set_calendars_in(
        data: &mut AgendaData,
        api_connected: bool,
        calendars: Vec<CalendarInfo>,
    ) {
        data.calendar_api_connected = api_connected;
        data.calendars = calendars;
    }

    /* ---- API de alto nivel compatible ---- */

    pub fn upsert_event(&self, ev: &NewEvent<'_>) -> Result<i64> {
        self.mutate(|d| Self::upsert_event_in(d, ev))
    }

    pub fn get_events_range(&self, range_start: i64, range_end: i64) -> Result<Vec<Event>> {
        self.with_data(|data| {
            let mut out: Vec<Event> = data
                .events
                .iter()
                .filter(|ev| {
                    let starts_in = ev.start_ts >= range_start && ev.start_ts <= range_end;
                    let overlaps = ev
                        .end_ts
                        .is_some_and(|end| ev.start_ts <= range_end && end > range_start);
                    starts_in || overlaps
                })
                .cloned()
                .collect();
            out.sort_by_key(|e| (e.start_ts, e.id));
            out
        })
    }

    pub fn get_events_for_notify(&self, after_ts: i64, until_ts: i64) -> Result<Vec<Event>> {
        self.with_data(|data| {
            let mut out: Vec<Event> = data
                .events
                .iter()
                .filter(|ev| !ev.all_day && ev.start_ts > after_ts && ev.start_ts <= until_ts)
                .cloned()
                .collect();
            out.sort_by_key(|e| (e.start_ts, e.id));
            out
        })
    }

    pub fn update_event_notified_mask(&self, id: i64, mask: i32) -> Result<()> {
        self.mutate(|d| {
            if let Some(ev) = d.events.iter_mut().find(|e| e.id == id) {
                ev.notified_mask = mask;
            }
            Ok(())
        })
    }

    pub fn delete_event(&self, id: i64) -> Result<bool> {
        if id <= 0 {
            return Err(CalError::InvalidInput("invalid event id".into()));
        }
        self.mutate(|d| {
            let before = d.events.len();
            d.events.retain(|e| e.id != id);
            Ok(d.events.len() < before)
        })
    }

    pub fn count_events(&self) -> Result<i64> {
        self.with_data(|d| d.events.len() as i64)
    }

    /* ---- Weekly schedule ---- */

    pub fn add_schedule(
        &self,
        weekday: i32,
        start_min: i32,
        end_min: i32,
        title: &str,
        location: &str,
        category: &str,
    ) -> Result<i64> {
        if !(1..=7).contains(&weekday)
            || !(0..1440).contains(&start_min)
            || end_min <= start_min
            || end_min > 1440
            || title.trim().is_empty()
        {
            return Err(CalError::InvalidInput("invalid schedule parameters".into()));
        }
        let cat = if category.is_empty() {
            "clase"
        } else {
            category
        };
        self.mutate(|d| {
            let id = alloc_id(d);
            d.weekly_schedule.push(ScheduleBlock {
                id,
                weekday,
                start_min,
                end_min,
                title: title.to_string(),
                location: location.to_string(),
                category: cat.to_string(),
            });
            Ok(id)
        })
    }

    pub fn get_schedule_for_weekday(&self, weekday: i32) -> Result<Vec<ScheduleBlock>> {
        if !(1..=7).contains(&weekday) {
            return Err(CalError::InvalidInput("weekday must be 1..=7".into()));
        }
        self.with_data(|data| {
            let mut out: Vec<ScheduleBlock> = data
                .weekly_schedule
                .iter()
                .filter(|b| b.weekday == weekday)
                .cloned()
                .collect();
            out.sort_by_key(|b| (b.start_min, b.id));
            out
        })
    }

    pub fn get_all_schedule(&self) -> Result<Vec<ScheduleBlock>> {
        self.with_data(|data| {
            let mut out = data.weekly_schedule.clone();
            out.sort_by_key(|b| (b.weekday, b.start_min, b.id));
            out
        })
    }

    pub fn delete_schedule(&self, id: i64) -> Result<bool> {
        if id <= 0 {
            return Err(CalError::InvalidInput("invalid schedule id".into()));
        }
        self.mutate(|d| {
            let before = d.weekly_schedule.len();
            d.weekly_schedule.retain(|b| b.id != id);
            Ok(d.weekly_schedule.len() < before)
        })
    }

    /* ---- Tasks ---- */

    pub fn upsert_task(&self, task: &NewTask<'_>) -> Result<i64> {
        self.mutate(|d| Self::upsert_task_in(d, task))
    }

    pub fn set_task_status(&self, id: i64, status: TaskStatus) -> Result<bool> {
        if id <= 0 {
            return Err(CalError::InvalidInput("invalid task id".into()));
        }
        self.mutate(|d| {
            if let Some(t) = d.tasks.iter_mut().find(|t| t.id == id) {
                t.status = status.as_str().to_string();
                t.updated_at = now_ts();
                return Ok(true);
            }
            Ok(false)
        })
    }

    pub fn get_tasks_for_day(
        &self,
        day_start: i64,
        day_end: i64,
        include_unscheduled_pending: bool,
    ) -> Result<Vec<Task>> {
        self.with_data(|data| {
            let mut out: Vec<Task> = data
                .tasks
                .iter()
                .filter(|t| match t.due_ts {
                    Some(ts) => ts >= day_start && ts <= day_end,
                    None => include_unscheduled_pending && !t.is_done(),
                })
                .cloned()
                .collect();
            out.sort_by_key(|t| {
                (
                    i32::from(t.is_done()),
                    i32::from(t.due_ts.is_none()),
                    t.due_ts.unwrap_or(i64::MAX),
                    -t.priority,
                    t.id,
                )
            });
            out
        })
    }

    pub fn get_pending_tasks(&self) -> Result<Vec<Task>> {
        self.with_data(|data| {
            let mut out: Vec<Task> = data
                .tasks
                .iter()
                .filter(|t| !t.is_done())
                .cloned()
                .collect();
            out.sort_by_key(|t| {
                (
                    i32::from(t.due_ts.is_none()),
                    t.due_ts.unwrap_or(i64::MAX),
                    -t.priority,
                    t.id,
                )
            });
            out
        })
    }

    pub fn get_tasks_for_notify(&self, after_ts: i64, until_ts: i64) -> Result<Vec<Task>> {
        self.with_data(|data| {
            let mut out: Vec<Task> = data
                .tasks
                .iter()
                .filter(|t| !t.is_done() && t.due_ts.is_some_and(|ts| ts > after_ts && ts <= until_ts))
                .cloned()
                .collect();
            out.sort_by_key(|t| (t.due_ts.unwrap_or(i64::MAX), t.id));
            out
        })
    }

    pub fn update_task_notified_mask(&self, id: i64, mask: i32) -> Result<()> {
        self.mutate(|d| {
            if let Some(t) = d.tasks.iter_mut().find(|t| t.id == id) {
                t.notified_mask = mask;
            }
            Ok(())
        })
    }

    pub fn task_counts(&self) -> Result<(i64, i64, i64)> {
        self.with_data(|data| {
            let total = data.tasks.len() as i64;
            let pending = data.tasks.iter().filter(|t| !t.is_done()).count() as i64;
            let announcements = data
                .tasks
                .iter()
                .filter(|t| t.is_announcement())
                .count() as i64;
            (total, pending, announcements)
        })
    }

    /* ---- Month summary ---- */

    pub fn get_month_summary(&self, year: i32, month: u32) -> Result<MonthSummary> {
        if !(1970..=2100).contains(&year) || !(1..=12).contains(&month) {
            return Err(CalError::InvalidInput("invalid year or month".into()));
        }
        let dim = days_in_month(year, month);
        let mut days = [MonthDay::default(); 32];
        for d in 1..=dim {
            days[d as usize].day = d;
        }

        let (m_start, _) = day_bounds(year, month, 1)
            .ok_or_else(|| CalError::InvalidInput("invalid month start".into()))?;
        let (_, m_end) = day_bounds(year, month, dim)
            .ok_or_else(|| CalError::InvalidInput("invalid month end".into()))?;

        let data = self.load_shared()?;

        for ev in &data.events {
            let starts_in = ev.start_ts >= m_start && ev.start_ts <= m_end;
            let overlaps = ev
                .end_ts
                .is_some_and(|end| ev.start_ts <= m_end && end > m_start);
            if !(starts_in || overlaps) {
                continue;
            }
            let s = ev.start_ts.max(m_start);
            // Para eventos de todo el día, end_ts suele ser 00:00 del día siguiente (exclusivo)
            let raw_end = match ev.end_ts {
                Some(e) if e > ev.start_ts => {
                    if ev.all_day {
                        (e - 1).max(ev.start_ts)
                    } else {
                        e
                    }
                }
                _ => ev.start_ts,
            };
            let e = raw_end.min(m_end);
            if let (Some(dts), Some(dte)) = (from_ts_lima(s), from_ts_lima(e)) {
                let d1 = if dts.year() == year && dts.month() == month {
                    dts.day()
                } else {
                    1
                };
                let d2 = if dte.year() == year && dte.month() == month {
                    dte.day()
                } else {
                    dim
                };
                for d in d1.clamp(1, dim)..=d2.clamp(1, dim) {
                    if ev.is_schedule {
                        days[d as usize].schedule_count += 1;
                    } else {
                        days[d as usize].event_count += 1;
                    }
                }
            }
        }

        for t in &data.tasks {
            if let Some(due_ts) = t.due_ts
                && due_ts >= m_start
                && due_ts <= m_end
                && let Some(dt) = from_ts_lima(due_ts)
                && dt.year() == year
                && dt.month() == month
            {
                let d = dt.day();
                if (1..=dim).contains(&d) {
                    days[d as usize].task_count += 1;
                }
            }
        }

        let mut sched_by_wd = [0_u32; 8];
        for blk in &data.weekly_schedule {
            if (1..=7).contains(&blk.weekday) {
                sched_by_wd[blk.weekday as usize] += 1;
            }
        }
        for d in 1..=dim {
            let wd = weekday_for_ymd(year, month, d);
            if (1..=7).contains(&wd) {
                days[d as usize].schedule_count += sched_by_wd[wd as usize];
            }
        }

        Ok(MonthSummary {
            year,
            month,
            days_in_month: dim,
            days,
        })
    }

    /* ---- Study timer ---- */

    pub fn timer_stop(&self) -> Result<Option<StudySession>> {
        self.mutate(|d| {
            let now = now_ts();
            let mut stopped = None;
            for sess in d.study_sessions.iter_mut().rev() {
                if sess.end_ts.is_none() {
                    sess.end_ts = Some(now);
                    sess.duration_sec = (now - sess.start_ts).max(0);
                    if stopped.is_none() {
                        stopped = Some(sess.clone());
                    }
                }
            }
            Ok(stopped)
        })
    }

    pub fn timer_start(&self, label: &str) -> Result<i64> {
        let lbl = if label.trim().is_empty() {
            "Estudio"
        } else {
            label.trim()
        };
        self.mutate(|d| {
            let now = now_ts();
            for sess in &mut d.study_sessions {
                if sess.end_ts.is_none() {
                    sess.end_ts = Some(now);
                    sess.duration_sec = (now - sess.start_ts).max(0);
                }
            }
            let id = alloc_id(d);
            d.study_sessions.push(StudySession {
                id,
                label: lbl.to_string(),
                start_ts: now,
                end_ts: None,
                duration_sec: 0,
            });
            Ok(id)
        })
    }

    pub fn timer_status(&self) -> Result<TimerStatus> {
        let now = now_ts();
        let (y, mo, d, wd) = today_ymd();
        let (today_start, _) = day_bounds(y, mo, d)
            .ok_or_else(|| CalError::InvalidInput("cannot compute today bounds".into()))?;
        let week_start = today_start - i64::from(wd - 1) * 86_400;

        let data = self.load_shared()?;
        let mut active = false;
        let mut current = None;
        let mut elapsed_sec = 0_i64;
        let mut today_sec = 0_i64;
        let mut week_sec = 0_i64;

        for sess in data.study_sessions.iter().rev() {
            let s_end = sess.end_ts.unwrap_or(0);
            if s_end == 0 && !active {
                let elapsed = (now - sess.start_ts).max(0);
                active = true;
                elapsed_sec = elapsed;
                let mut cur = sess.clone();
                cur.duration_sec = elapsed;
                current = Some(cur);
            }
            let eff_end = if s_end > 0 { s_end } else { now }.max(sess.start_ts);
            if eff_end > week_start {
                let ws = sess.start_ts.max(week_start);
                if eff_end > ws {
                    week_sec += eff_end - ws;
                }
            }
            if eff_end > today_start {
                let ts = sess.start_ts.max(today_start);
                if eff_end > ts {
                    today_sec += eff_end - ts;
                }
            }
        }

        Ok(TimerStatus {
            active,
            current,
            elapsed_sec,
            today_sec,
            week_sec,
        })
    }

    /* ---- Espejo Markdown legible (`agenda.md`) ---- */

    /// Exporta una vista legible en Markdown en la ruta por defecto (`~/.local/share/carlos-calendar/agenda.md`).
    pub fn export_default_markdown(&self) -> Result<()> {
        let md_path = default_markdown_path()?;
        self.export_markdown(&md_path)
    }

    /// Exporta el horario semanal, eventos próximos, tareas pendientes y anuncios a Markdown atómico.
    pub fn export_markdown(&self, md_path: &Path) -> Result<()> {
        let data = self.load_shared()?;
        let now = now_lima();
        let mut out = String::with_capacity(4096);
        let _ = writeln!(
            out,
            "# Agenda de Diego (solo lectura)\n\n_Actualizado: {} (America/Lima)_\n",
            now.format("%Y-%m-%d %H:%M")
        );

        if !data.calendars.is_empty() {
            let _ = writeln!(out, "## Calendarios conectados\n");
            for cal in &data.calendars {
                let tag = if cal.primary { " (principal)" } else { "" };
                let _ = writeln!(out, "- **{}**{tag} · `{}`", cal.name, cal.color_hex);
            }
            out.push('\n');
        }

        // Próximos 7 días de horarios y eventos
        let _ = writeln!(out, "## Horario y eventos (próximos 7 días)\n");
        let base_date = now.date_naive();
        for offset in 0..7_i64 {
            let date = base_date + chrono::Duration::days(offset);
            let wd = date.weekday().number_from_monday() as usize;
            let Some((ds, de)) = day_bounds(date.year(), date.month(), date.day()) else {
                continue;
            };
            let mut day_evs: Vec<&Event> = data
                .events
                .iter()
                .filter(|ev| {
                    (ev.start_ts >= ds && ev.start_ts <= de)
                        || ev.end_ts.is_some_and(|end| ev.start_ts <= de && end > ds)
                })
                .collect();
            day_evs.sort_by_key(|e| (e.start_ts, e.id));
            if day_evs.is_empty() {
                continue;
            }
            let _ = writeln!(
                out,
                "### {} {} de {}\n",
                WEEKDAY_NAMES_ES[wd],
                date.day(),
                MONTH_NAMES_ES[date.month() as usize]
            );
            for ev in day_evs {
                let time_str = if ev.all_day {
                    "Todo el día".to_string()
                } else {
                    let s = from_ts_lima(ev.start_ts)
                        .map(|dt| format_time_12h(dt.hour(), dt.minute()))
                        .unwrap_or_default();
                    match ev.end_ts.filter(|&e| e > ev.start_ts) {
                        Some(en) => {
                            let e_str = from_ts_lima(en)
                                .map(|dt| format_time_12h(dt.hour(), dt.minute()))
                                .unwrap_or_default();
                            format!("{s} – {e_str}")
                        }
                        None => s,
                    }
                };
                let cal_tag = if ev.calendar_name.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", ev.calendar_name)
                };
                let _ = writeln!(out, "- **{time_str}** · **{}**{cal_tag}", ev.title);
                let desc = ev.description.trim();
                if !desc.is_empty() && desc != "This is an event reminder" {
                    for line in desc.lines().take(6) {
                        let clean = line.trim();
                        if !clean.is_empty() {
                            let _ = writeln!(out, "  - {clean}");
                        }
                    }
                }
            }
            out.push('\n');
        }

        let pending_tasks: Vec<&Task> = data
            .tasks
            .iter()
            .filter(|t| !t.is_done() && !t.is_announcement())
            .collect();
        let _ = writeln!(out, "## Tareas pendientes ({})\n", pending_tasks.len());
        for t in pending_tasks.iter().take(40) {
            let due = t
                .due_ts
                .map(format_ts_local)
                .unwrap_or_else(|| "Sin fecha límite".into());
            let crs = if t.course.is_empty() {
                String::new()
            } else {
                format!("[{}] ", t.course)
            };
            let _ = writeln!(out, "- {crs}**{}** · _{due}_", t.title);
        }

        let anns: Vec<&Task> = data
            .tasks
            .iter()
            .filter(|t| !t.is_done() && t.is_announcement())
            .collect();
        let _ = writeln!(out, "\n## Anuncios recientes ({})\n", anns.len());
        for a in anns.iter().take(20) {
            let crs = if a.course.is_empty() {
                String::new()
            } else {
                format!("[{}] ", a.course)
            };
            let _ = writeln!(out, "- {crs}{}", a.title);
        }

        write_atomic(md_path, out.as_bytes())
    }
}

fn alloc_id(data: &mut AgendaData) -> i64 {
    let id = data.next_id.max(1);
    data.next_id = id + 1;
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time_lima::parse_local_datetime;

    #[test]
    fn test_json_store_events_colors_schedule_tasks_and_timer() {
        let store = AgendaStore::open_in_memory().unwrap();
        let (st, _) = parse_local_datetime("2026-12-21 17:00").unwrap();
        let (en, _) = parse_local_datetime("2026-12-21 18:15").unwrap();

        let eid = store
            .upsert_event(&NewEvent {
                external_id: Some("gcal:ent:gym-1"),
                source: "gcal",
                title: "Gym: espalda y hombros",
                description: "Dominadas 4x8\nRemo con barra 4x10",
                start_ts: st,
                end_ts: Some(en),
                all_day: false,
                category: "horario",
                location: "SmartFit",
                calendar_name: "Entrenamiento",
                color_hex: Some("#f4511e"),
                is_schedule: true,
            })
            .unwrap();
        assert!(eid > 0);

        let (ds, de) = day_bounds(2026, 12, 21).unwrap();
        let evs = store.get_events_range(ds, de).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].color_hex.as_deref(), Some("#f4511e"));
        assert_eq!(evs[0].calendar_name, "Entrenamiento");
        assert!(evs[0].description.contains("Dominadas"));

        let summary = store.get_month_summary(2026, 12).unwrap();
        assert_eq!(summary.days[21].schedule_count, 1);
        assert_eq!(summary.days[21].event_count, 0);

        let tid = store
            .upsert_task(&NewTask {
                external_id: Some("classroom:abc"),
                source: "classroom",
                title: "Laboratorio 5",
                course: "Compiladores",
                due_ts: Some(en),
                status: TaskStatus::Pending,
                priority: 2,
                notes: "",
                item_type: "tarea",
                author: "Profesor",
                preserve_done: false,
            })
            .unwrap();
        assert!(store.set_task_status(tid, TaskStatus::Done).unwrap());
        assert!(store.get_pending_tasks().unwrap().is_empty());

        let sess_id = store.timer_start("Rust").unwrap();
        assert!(sess_id > 0);
        assert!(store.timer_status().unwrap().active);
        assert!(store.timer_stop().unwrap().is_some());
    }
}
