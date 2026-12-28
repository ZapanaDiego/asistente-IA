//! Motor de alertas y notificaciones de escritorio para Carlos Agenda (`carlos-cal-notify`).
//!
//! Usa `notified_mask` (bitmask) para no repetir alertas:
//! - bit 0 (`1`):  10 min antes (eventos / clases; `critical` si es clase)
//! - bit 1 (`2`):  60 min antes (eventos / clases)
//! - bit 2 (`4`):  24h antes (tareas)
//! - bit 3 (`8`):  12h antes (tareas)
//! - bit 4 (`16`): 2h antes (tareas; `critical`)

use carlos_cal_core::time_lima::{day_bounds, from_ts_lima, now_lima};
use carlos_cal_core::{CalDb, default_data_dir, load_default_config, write_atomic};
use chrono::Datelike;
use clap::Parser;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

const BIT_10M: i32 = 1 << 0;
const BIT_60M: i32 = 1 << 1;
const BIT_24H: i32 = 1 << 2;
const BIT_12H: i32 = 1 << 3;
const BIT_2H: i32 = 1 << 4;

#[derive(Parser, Debug)]
#[command(about = "Motor de notificaciones de Carlos Agenda")]
struct Cli {
    /// Mostrar alertas sin enviar notify-send ni modificar BD
    #[arg(long)]
    dry_run: bool,
}

fn weekly_state_path() -> Option<PathBuf> {
    default_data_dir()
        .ok()
        .map(|d| d.join("weekly_notify_state.json"))
}

fn load_weekly_state(today_key: &str) -> HashMap<String, i32> {
    let Some(path) = weekly_state_path() else {
        return HashMap::new();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return HashMap::new();
    };
    let Some(day_map) = val.get(today_key).and_then(Value::as_object) else {
        return HashMap::new();
    };
    day_map
        .iter()
        .filter_map(|(k, v)| v.as_i64().and_then(|n| i32::try_from(n).ok()).map(|m| (k.clone(), m)))
        .collect()
}

fn save_weekly_state(today_key: &str, state: &HashMap<String, i32>) {
    let Some(path) = weekly_state_path() else {
        return;
    };
    let mut inner = Map::new();
    for (k, &v) in state {
        inner.insert(k.clone(), Value::from(v));
    }
    let mut root = Map::new();
    root.insert(today_key.to_string(), Value::Object(inner));
    if let Ok(json) = serde_json::to_string_pretty(&Value::Object(root)) {
        let _ = write_atomic(&path, json.as_bytes());
    }
}

fn send_notification(title: &str, body: &str, urgency: &str, dry_run: bool) -> bool {
    if dry_run {
        println!("[DRY-RUN] ({urgency}) {title} :: {body}");
        return true;
    }
    match Command::new("notify-send")
        .args([
            "-a",
            "Carlos Agenda",
            "-i",
            "appointment-soon",
            "-u",
            urgency,
            title,
            body,
        ])
        .status()
    {
        Ok(st) => st.success(),
        Err(err) => {
            eprintln!("[carlos-cal-notify] Error ejecutando notify-send: {err}");
            false
        }
    }
}

fn format_remaining_min(minutes: f64) -> String {
    let m = (minutes.round() as i64).max(1);
    if m < 60 {
        format!("en {m} min")
    } else {
        let h = m / 60;
        let rem = m % 60;
        if rem > 0 {
            format!("en {h}h {rem}m")
        } else {
            format!("en {h}h")
        }
    }
}

fn format_remaining_hours(hours: f64) -> String {
    if hours < 1.0 {
        let m = ((hours * 60.0).round() as i64).max(1);
        return format!("en {m} min");
    }
    let mut h = hours.trunc() as i64;
    let mut rem_m = ((hours - h as f64) * 60.0).round() as i64;
    if rem_m >= 60 {
        h += 1;
        rem_m = 0;
    }
    if rem_m > 0 {
        format!("en {h}h {rem_m}m")
    } else {
        format!("en {h}h")
    }
}

fn check_events(db: &CalDb, now_ts: i64, alert_mins: &[i32], dry_run: bool) -> usize {
    let max_min = alert_mins.iter().copied().max().unwrap_or(60);
    let near_min = alert_mins.iter().copied().min().unwrap_or(10) as f64;
    let far_min = if alert_mins.len() > 1 {
        max_min as f64
    } else {
        60.0
    };

    let Ok(rows) = db.get_events_for_notify(now_ts, now_ts + i64::from(max_min) * 60 + 60) else {
        return 0;
    };

    let mut sent = 0_usize;
    for ev in rows {
        let delta_min = (ev.start_ts - now_ts) as f64 / 60.0;
        let mask = ev.notified_mask;
        let is_class = ev.category.eq_ignore_ascii_case("clase");

        let (new_bits, urgency) = if delta_min <= near_min && (mask & BIT_10M) == 0 {
            (BIT_10M | BIT_60M, if is_class { "critical" } else { "normal" })
        } else if delta_min <= far_min && (mask & BIT_60M) == 0 {
            (BIT_60M, "normal")
        } else {
            (0, "normal")
        };

        if new_bits != 0 {
            let start_str = from_ts_lima(ev.start_ts)
                .map(|dt| dt.format("%H:%M").to_string())
                .unwrap_or_default();
            let loc_str = if ev.location.is_empty() {
                String::new()
            } else {
                format!(" — {}", ev.location)
            };
            let label = if is_class {
                "Clase próxima"
            } else {
                "Evento próximo"
            };
            let title = format!("{label}: {}", ev.title);
            let body = format!(
                "Empieza {} ({start_str}){loc_str}",
                format_remaining_min(delta_min)
            );
            if send_notification(&title, &body, urgency, dry_run) {
                sent += 1;
                if !dry_run {
                    let _ = db.update_event_notified_mask(ev.id, mask | new_bits);
                }
            }
        }
    }
    sent
}

fn check_weekly_schedule(db: &CalDb, alert_mins: &[i32], dry_run: bool) -> usize {
    let now_dt = now_lima();
    let weekday = now_dt.weekday().number_from_monday() as i32;
    let today_key = now_dt.format("%Y-%m-%d").to_string();
    let Some((midnight_ts, _)) = day_bounds(now_dt.year(), now_dt.month(), now_dt.day()) else {
        return 0;
    };
    let now_ts = now_dt.timestamp();

    let near_min = alert_mins.iter().copied().min().unwrap_or(10) as f64;
    let far_min = if alert_mins.len() > 1 {
        alert_mins.iter().copied().max().unwrap_or(60) as f64
    } else {
        60.0
    };

    let Ok(rows) = db.get_schedule_for_weekday(weekday) else {
        return 0;
    };
    if rows.is_empty() {
        return 0;
    }

    let mut state = load_weekly_state(&today_key);
    let mut changed = false;
    let mut sent = 0_usize;

    for blk in rows {
        let start_ts = midnight_ts + i64::from(blk.start_min) * 60;
        let delta_min = (start_ts - now_ts) as f64 / 60.0;
        if delta_min <= 0.0 || delta_min > far_min + 1.0 {
            continue;
        }
        let sid = blk.id.to_string();
        let mask = state.get(&sid).copied().unwrap_or(0);
        let is_class = blk.category.eq_ignore_ascii_case("clase");

        let (new_bits, urgency) = if delta_min <= near_min && (mask & BIT_10M) == 0 {
            (BIT_10M | BIT_60M, if is_class { "critical" } else { "normal" })
        } else if delta_min <= far_min && (mask & BIT_60M) == 0 {
            (BIT_60M, "normal")
        } else {
            (0, "normal")
        };

        if new_bits != 0 {
            let hh = blk.start_min / 60;
            let mm = blk.start_min % 60;
            let loc_str = if blk.location.is_empty() {
                String::new()
            } else {
                format!(" — {}", blk.location)
            };
            let title = if is_class {
                format!("Clase: {}", blk.title)
            } else {
                format!("Horario: {}", blk.title)
            };
            let body = format!(
                "Empieza {} ({hh:02}:{mm:02}){loc_str}",
                format_remaining_min(delta_min)
            );
            if send_notification(&title, &body, urgency, dry_run) {
                sent += 1;
                state.insert(sid, mask | new_bits);
                changed = true;
            }
        }
    }

    if changed && !dry_run {
        save_weekly_state(&today_key, &state);
    }
    sent
}

fn check_tasks(db: &CalDb, now_ts: i64, task_hours: &[i32], dry_run: bool) -> usize {
    let max_hours = task_hours.iter().copied().max().unwrap_or(24);
    let Ok(rows) = db.get_tasks_for_notify(now_ts, now_ts + i64::from(max_hours) * 3600 + 60) else {
        return 0;
    };

    let t_2h = if task_hours.contains(&2) {
        2.0
    } else {
        task_hours.iter().copied().min().unwrap_or(2) as f64
    };
    let t_12h = 12.0;
    let t_24h = if task_hours.contains(&24) {
        24.0
    } else {
        max_hours as f64
    };

    let mut sent = 0_usize;
    for task in rows {
        let Some(due_ts) = task.due_ts else {
            continue;
        };
        let delta_h = (due_ts - now_ts) as f64 / 3600.0;
        let mask = task.notified_mask;

        let (new_bits, urgency) = if delta_h <= t_2h && (mask & BIT_2H) == 0 {
            (BIT_24H | BIT_12H | BIT_2H, "critical")
        } else if delta_h <= t_12h && (mask & BIT_12H) == 0 {
            (BIT_24H | BIT_12H, "normal")
        } else if delta_h <= t_24h && (mask & BIT_24H) == 0 {
            (BIT_24H, "normal")
        } else {
            (0, "normal")
        };

        if new_bits != 0 {
            let due_str = from_ts_lima(due_ts)
                .map(|dt| dt.format("%d/%m %H:%M").to_string())
                .unwrap_or_default();
            let course_prefix = if task.course.is_empty() {
                String::new()
            } else {
                format!("[{}] ", task.course)
            };
            let prefix = if urgency == "critical" {
                "¡Entrega urgente!"
            } else {
                "Entrega próxima"
            };
            let title = format!("{prefix}: {course_prefix}{}", task.title);
            let body = format!("Vence {} ({due_str})", format_remaining_hours(delta_h));
            if send_notification(&title, &body, urgency, dry_run) {
                sent += 1;
                if !dry_run {
                    let _ = db.update_task_notified_mask(task.id, mask | new_bits);
                }
            }
        }
    }
    sent
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let cfg = load_default_config();
    let now_ts = now_lima().timestamp();

    let db = match CalDb::open_default() {
        Ok(d) => d,
        Err(err) => {
            eprintln!("[carlos-cal-notify] Error abriendo BD: {err}");
            return ExitCode::from(1);
        }
    };

    let ev_sent = check_events(&db, now_ts, &cfg.alert_minutes_before, cli.dry_run);
    let wk_sent = check_weekly_schedule(&db, &cfg.alert_minutes_before, cli.dry_run);
    let tk_sent = check_tasks(&db, now_ts, &cfg.task_alert_hours_before, cli.dry_run);

    if cli.dry_run {
        let total = ev_sent + wk_sent + tk_sent;
        println!(
            "[carlos-cal-notify] dry-run completado: {total} alerta(s) detectada(s) \
             (eventos={ev_sent}, horario={wk_sent}, tareas={tk_sent})"
        );
    }

    ExitCode::SUCCESS
}
