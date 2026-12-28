//! Conector de solo lectura con Google Calendar API v3 vía `~/.local/bin/carlos-universidad calendario`.
//!
//! Importa todos los calendarios activos de la cuenta universitaria (`Principal`, `Entrenamiento`, etc.)
//! conservando el color exacto (`color_hex`), hora inicio/fin y descripción completa de cada bloque.

use carlos_cal_core::{AgendaData, AgendaStore, CalendarInfo, NewEvent, NewTask, TaskStatus};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Deserialize)]
pub(crate) struct GcalOutput {
    #[serde(default)]
    calendarios: Vec<GcalCal>,
    #[serde(default)]
    eventos: Vec<GcalEvent>,
    #[serde(default)]
    google_tasks: Vec<GcalTask>,
}

#[derive(Debug, Deserialize)]
struct GcalTask {
    #[serde(default)]
    id: String,
    #[serde(default)]
    list_name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    notes: String,
    due_ts: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct GcalCal {
    #[serde(default)]
    id: String,
    #[serde(default)]
    nombre: String,
    #[serde(default)]
    color_hex: String,
    #[serde(default)]
    primario: bool,
}

#[derive(Debug, Deserialize)]
struct GcalEvent {
    #[serde(default)]
    id: String,
    #[serde(default)]
    calendar_name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    location: String,
    start_ts: i64,
    end_ts: Option<i64>,
    #[serde(default)]
    all_day: bool,
    #[serde(default)]
    color_hex: String,
    #[serde(default)]
    is_schedule: bool,
}

/// Resultado de sincronizar Google Calendar vía API oficial solo lectura.
pub struct GcalSyncResult {
    pub connected: bool,
    pub calendars_count: usize,
    pub events_count: usize,
    #[allow(dead_code)]
    pub warning: Option<String>,
}

/// Aplica la salida ya deserializada de Google Calendar + Google Tasks sobre `AgendaData`.
pub(crate) fn apply_gcal_output(data: &mut AgendaData, parsed: GcalOutput) -> GcalSyncResult {
    let calendars: Vec<CalendarInfo> = parsed
        .calendarios
        .into_iter()
        .map(|c| CalendarInfo {
            id: c.id,
            name: c.nombre,
            color_hex: if c.color_hex.is_empty() {
                "#38bdf8".to_string()
            } else {
                c.color_hex
            },
            primary: c.primario,
        })
        .collect();
    let calendars_count = calendars.len();
    AgendaStore::set_calendars_in(data, true, calendars);

    let mut valid_ext_ids = HashSet::new();
    let mut events_count = 0_usize;

    for ev in parsed.eventos {
        if ev.title.trim().is_empty() {
            continue;
        }
        let color_opt = if ev.color_hex.trim().is_empty() {
            None
        } else {
            Some(ev.color_hex.trim())
        };
        let category = if ev.is_schedule {
            "horario"
        } else {
            "calendario"
        };
        if AgendaStore::upsert_event_in(
            data,
            &NewEvent {
                external_id: Some(&ev.id),
                source: "gcal",
                title: ev.title.trim(),
                description: &ev.description,
                start_ts: ev.start_ts,
                end_ts: ev.end_ts,
                all_day: ev.all_day,
                category,
                location: &ev.location,
                calendar_name: &ev.calendar_name,
                color_hex: color_opt,
                is_schedule: ev.is_schedule,
            },
        )
        .is_ok()
        {
            valid_ext_ids.insert(ev.id);
            events_count += 1;
        }
    }

    // Importar Google Tasks / recordatorios (solo lectura) si están disponibles
    for gt in parsed.google_tasks {
        if gt.title.trim().is_empty() {
            continue;
        }
        let _ = AgendaStore::upsert_task_in(
            data,
            &NewTask {
                external_id: Some(&gt.id),
                source: "gtasks",
                title: gt.title.trim(),
                course: gt.list_name.trim(),
                due_ts: gt.due_ts,
                status: TaskStatus::Pending,
                priority: 2,
                notes: gt.notes.trim(),
                item_type: "tarea",
                author: "Google Tasks",
                preserve_done: true,
            },
        );
    }

    // Al tener API oficial conectada, podar eventos antiguos de gcal e ics de la misma cuenta para evitar duplicados
    AgendaStore::prune_stale_events_in(data, &["gcal", "ics"], &valid_ext_ids);

    GcalSyncResult {
        connected: true,
        calendars_count,
        events_count,
        warning: None,
    }
}

/// Invoca `carlos-universidad calendario` y actualiza `AgendaData` (modo standalone).
#[allow(dead_code)]
pub fn sync_google_calendar(data: &mut AgendaData, uni_bin: &Path) -> GcalSyncResult {
    if !uni_bin.is_file() {
        return GcalSyncResult {
            connected: false,
            calendars_count: 0,
            events_count: 0,
            warning: Some(format!("CLI no encontrado: {}", uni_bin.display())),
        };
    }

    let output = match Command::new(uni_bin)
        .args(["calendario", "--dias-atras", "14", "--dias-adelante", "14"])
        .output()
    {
        Ok(o) => o,
        Err(err) => {
            return GcalSyncResult {
                connected: false,
                calendars_count: 0,
                events_count: 0,
                warning: Some(format!("error invocando carlos-universidad calendario: {err}")),
            };
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let msg = if stderr.is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        } else {
            stderr
        };
        return GcalSyncResult {
            connected: false,
            calendars_count: 0,
            events_count: 0,
            warning: Some(msg),
        };
    }

    let parsed: GcalOutput = match serde_json::from_slice(&output.stdout) {
        Ok(p) => p,
        Err(err) => {
            return GcalSyncResult {
                connected: false,
                calendars_count: 0,
                events_count: 0,
                warning: Some(format!("JSON inválido de carlos-universidad calendario: {err}")),
            };
        }
    };

    apply_gcal_output(data, parsed)
}
