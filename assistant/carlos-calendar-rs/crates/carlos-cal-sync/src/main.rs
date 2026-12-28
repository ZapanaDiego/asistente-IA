//! Sincronizador nativo en Rust para Carlos Agenda (`carlos-cal-sync`).
//!
//! Persiste en JSON atómico (`~/.local/share/carlos-calendar/agenda.json`) y exporta un espejo
//! legible en Markdown (`~/.local/share/carlos-calendar/agenda.md`), sin SQLite.
//!
//! Fuentes soportadas (estrictamente solo lectura externa):
//! 1. `/home/diego/Escritorio/Carlos/recuerdos.md` → `tasks` (`source='carlos_md'`)
//! 2. `/home/diego/Escritorio/Carlos/reuniones.md` → `events` (`source='carlos_md'`)
//! 3. Google Classroom vía `~/.local/bin/carlos-universidad cursos` → `tasks` (`source='classroom'`)
//! 4. Google Calendar API v3 vía `~/.local/bin/carlos-universidad calendario` (con colores exactos,
//!    descripciones completas y todos los calendarios como `Entrenamiento`), con respaldo automático
//!    a feeds `.ics` (`sources.toml`) con expansión `RRULE`.

mod classroom;
mod gcal;
mod markdown;

use carlos_cal_core::config::home_dir;
use carlos_cal_core::time_lima::{now_lima, now_ts};
use carlos_cal_core::{
    AgendaData, AgendaStore, NewEvent, default_data_dir, load_default_config, parse_ics_events,
    stable_hash, write_atomic,
};
use chrono::Duration;
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration as StdDuration;

#[derive(Parser, Debug)]
#[command(about = "Sincronizador local de Carlos Agenda (JSON + Markdown)")]
struct Cli {
    /// Omitir sincronización de Classroom
    #[arg(long)]
    no_classroom: bool,

    /// No enviar señal RTMIN+11/12 a Waybar
    #[arg(long)]
    no_waybar: bool,

    /// Imprimir resumen en formato JSON
    #[arg(long)]
    json: bool,

    /// Omitir sincronización si agenda.json fue actualizado hace menos de N segundos
    #[arg(long)]
    if_stale: Option<i64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct IcsHttpMeta {
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    last_modified: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CombinedUniSync {
    classroom: Option<classroom::UniOutput>,
    classroom_error: Option<String>,
    calendar: Option<gcal::GcalOutput>,
    calendar_error: Option<String>,
}

#[derive(Debug, Serialize)]
struct SyncSummary {
    timestamp: String,
    store_path: String,
    carlos_md_tasks: usize,
    carlos_md_events: usize,
    classroom_tasks: usize,
    classroom_announcements: usize,
    gcal_api_connected: bool,
    gcal_calendars: usize,
    gcal_events: usize,
    ics_events: usize,
    total_tasks: i64,
    pending_tasks: i64,
    announcements: i64,
    total_events: i64,
    warnings: Vec<String>,
}

fn infer_color_for_ics_title(title: &str) -> (&'static str, bool) {
    let low = title.to_lowercase();
    if low.contains("gym") || low.contains("entren") || low.contains("pierna") || low.contains("espalda") || low.contains("pecho") {
        ("#f4511e", true) // Mandarina
    } else if low.contains("violín") || low.contains("violin") || low.contains("música") {
        ("#8e24aa", true) // Uva
    } else if low.contains("almuerzo") || low.contains("cena") || low.contains("desayuno") || low.contains("descanso") || low.contains("siesta") {
        ("#33b679", true) // Salvia
    } else if low.contains("desconectar") || low.contains("dormir") {
        ("#616161", true) // Grafito
    } else if low.contains("cumpleaños") || low.contains("cumpleanos") {
        ("#d50000", false) // Tomate
    } else {
        ("#7986cb", false) // Lavanda
    }
}

fn sync_ics_urls(data: &mut AgendaData, urls: &[String], cache_dir: &Path) -> (usize, Vec<String>) {
    if urls.is_empty() {
        return (0, Vec::new());
    }

    let now = now_lima();
    let window_start = (now - Duration::days(14)).timestamp();
    let window_end = (now + Duration::days(14)).timestamp();

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(StdDuration::from_secs(10))
        .timeout_read(StdDuration::from_secs(15))
        .user_agent("carlos-cal-sync/2.0")
        .build();

    let mut total = 0_usize;
    let mut errors = Vec::new();
    let mut valid_ext_ids = HashSet::new();

    for raw_url in urls {
        let url = raw_url.trim();
        if url.is_empty() {
            continue;
        }
        let hash = stable_hash(url, 12);
        let cache_file = cache_dir.join(format!("{hash}.ics"));
        let meta_file = cache_dir.join(format!("{hash}.meta.json"));

        let cached_meta: IcsHttpMeta = fs::read_to_string(&meta_file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let mut req = agent.get(url);
        if cache_file.is_file() {
            if let Some(etag) = cached_meta.etag.as_deref().filter(|s| !s.is_empty()) {
                req = req.set("If-None-Match", etag);
            }
            if let Some(lm) = cached_meta
                .last_modified
                .as_deref()
                .filter(|s| !s.is_empty())
            {
                req = req.set("If-Modified-Since", lm);
            }
        }

        let ics_text = match req.call() {
            Ok(resp) if resp.status() == 304 => match fs::read_to_string(&cache_file) {
                Ok(cached) => cached,
                Err(_) => continue,
            },
            Ok(resp) => {
                let new_meta = IcsHttpMeta {
                    etag: resp.header("ETag").map(str::to_string),
                    last_modified: resp.header("Last-Modified").map(str::to_string),
                };
                match resp.into_string() {
                    Ok(text) => {
                        let _ = write_atomic(&cache_file, text.as_bytes());
                        if let Ok(mbytes) = serde_json::to_vec(&new_meta) {
                            let _ = write_atomic(&meta_file, &mbytes);
                        }
                        text
                    }
                    Err(err) => {
                        let preview: String = url.chars().take(48).collect();
                        errors.push(format!("ICS {preview}...: error leyendo cuerpo: {err}"));
                        continue;
                    }
                }
            }
            Err(err) => {
                // Si no hay red temporalmente pero existe caché local, usar caché local con aviso
                let preview: String = url.chars().take(48).collect();
                errors.push(format!("ICS {preview}...: {err}"));
                match fs::read_to_string(&cache_file) {
                    Ok(cached) if !cached.is_empty() => cached,
                    _ => continue,
                }
            }
        };

        let parsed = parse_ics_events(&ics_text, window_start, window_end);
        for ev in parsed {
            let ext_id = format!("ics:{}", ev.uid_key);
            let (color, is_sched) = infer_color_for_ics_title(&ev.title);
            let is_schedule = !ev.all_day && is_sched;
            if AgendaStore::upsert_event_in(
                data,
                &NewEvent {
                    external_id: Some(&ext_id),
                    source: "ics",
                    title: &ev.title,
                    description: &ev.description,
                    start_ts: ev.start_ts,
                    end_ts: ev.end_ts,
                    all_day: ev.all_day,
                    category: if is_schedule { "horario" } else { "calendario" },
                    location: &ev.location,
                    calendar_name: "Google Calendar (ICS)",
                    color_hex: Some(color),
                    is_schedule,
                },
            )
            .is_ok()
            {
                valid_ext_ids.insert(ext_id);
                total += 1;
            }
        }
    }

    if errors.is_empty() {
        AgendaStore::prune_stale_events_in(data, &["ics"], &valid_ext_ids);
    }

    (total, errors)
}

fn signal_waybar() {
    for sig in ["-RTMIN+11", "-RTMIN+12"] {
        let _ = Command::new("pkill")
            .args([sig, "waybar"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn run_unified_uni_sync(
    uni_bin: &Path,
    include_classroom: bool,
) -> Result<CombinedUniSync, String> {
    if !uni_bin.is_file() {
        return Err(format!("CLI no encontrado: {}", uni_bin.display()));
    }
    let mut cmd = Command::new(uni_bin);
    cmd.args(["agenda-sync", "--dias-atras", "14", "--dias-adelante", "14"]);
    if !include_classroom {
        cmd.arg("--sin-classroom");
    }
    let output = cmd
        .output()
        .map_err(|e| format!("error ejecutando carlos-universidad agenda-sync: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        return Err(if stderr.is_empty() { stdout } else { stderr });
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("JSON inválido de carlos-universidad agenda-sync: {e}"))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let cfg = load_default_config();

    let store = match AgendaStore::open_default() {
        Ok(s) => s,
        Err(err) => {
            eprintln!("[carlos-cal-sync] Error abriendo agenda.json: {err}");
            return ExitCode::from(1);
        }
    };

    // Fast-path: evitar lanzar Python y red si agenda.json ya está fresco (< if_stale segundos)
    if let Some(min_age) = cli.if_stale.filter(|&s| s > 0)
        && let Ok(updated_at) = store.with_data(|d| d.updated_at)
        && updated_at > 0
        && (now_ts() - updated_at) < min_age
    {
        return ExitCode::SUCCESS;
    }

    let Ok(home) = home_dir() else {
        eprintln!("[carlos-cal-sync] Variable HOME no definida");
        return ExitCode::from(1);
    };
    let recuerdos_md = home.join("Escritorio").join("Carlos").join("recuerdos.md");
    let reuniones_md = home.join("Escritorio").join("Carlos").join("reuniones.md");
    let uni_bin = home.join(".local").join("bin").join("carlos-universidad");
    let cache_dir = default_data_dir()
        .map(|d| d.join("ics_cache"))
        .unwrap_or_else(|_| home.join(".local/share/carlos-calendar/ics_cache"));

    // IMPORTANTE: ejecutar toda la I/O de red (carlos-universidad en 1 solo proceso) FUERA del flock
    // de agenda.json para no bloquear lecturas/escrituras del temporizador o la UI durante los 2-3 s de red.
    let want_classroom = cfg.enable_classroom && !cli.no_classroom;
    let uni_fetched = run_unified_uni_sync(&uni_bin, want_classroom);

    let mut summary = SyncSummary {
        timestamp: now_lima().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        store_path: store.path().display().to_string(),
        carlos_md_tasks: 0,
        carlos_md_events: 0,
        classroom_tasks: 0,
        classroom_announcements: 0,
        gcal_api_connected: false,
        gcal_calendars: 0,
        gcal_events: 0,
        ics_events: 0,
        total_tasks: 0,
        pending_tasks: 0,
        announcements: 0,
        total_events: 0,
        warnings: Vec::new(),
    };

    let sync_res = store.mutate(|data| {
        if cfg.enable_carlos_md {
            summary.carlos_md_tasks = markdown::sync_recuerdos_md(data, &recuerdos_md);
            summary.carlos_md_events = markdown::sync_reuniones_md(data, &reuniones_md);
        }

        let mut gcal_connected = false;
        match uni_fetched {
            Ok(combined) => {
                if want_classroom {
                    if let Some(cls_out) = combined.classroom {
                        let (tasks, anns) = classroom::apply_classroom_output(data, cls_out);
                        summary.classroom_tasks = tasks;
                        summary.classroom_announcements = anns;
                    }
                    if let Some(err) = combined.classroom_error.filter(|s| !s.is_empty()) {
                        summary.warnings.push(format!("Classroom: {err}"));
                    }
                }

                if let Some(cal_out) = combined.calendar {
                    let gcal_res = gcal::apply_gcal_output(data, cal_out);
                    gcal_connected = gcal_res.connected;
                    summary.gcal_api_connected = gcal_res.connected;
                    summary.gcal_calendars = gcal_res.calendars_count;
                    summary.gcal_events = gcal_res.events_count;
                }
                if let Some(err) = combined.calendar_error.filter(|s| !s.is_empty()) {
                    summary.warnings.push(format!("Calendar API: {err}"));
                }
            }
            Err(err) => {
                summary.warnings.push(err);
            }
        }

        // Si el API aún no está activo, mantener respaldo vía feeds .ics (con caché HTTP ETag/304)
        if !gcal_connected {
            data.calendar_api_connected = false;
            if !cfg.ics_urls.is_empty() {
                let (ics_count, ics_errs) = sync_ics_urls(data, &cfg.ics_urls, &cache_dir);
                summary.ics_events = ics_count;
                summary.warnings.extend(ics_errs);
            }
        }

        // Aplicar límite estricto global de -14 días a +14 días (2 semanas atrás y 2 semanas adelante)
        let now_win = now_lima();
        let min_ts = (now_win - Duration::days(14)).timestamp();
        let max_ts = (now_win + Duration::days(14)).timestamp();
        AgendaStore::prune_outside_window_in(data, min_ts, max_ts);

        summary.total_tasks = data.tasks.len() as i64;
        summary.pending_tasks = data.tasks.iter().filter(|t| !t.is_done()).count() as i64;
        summary.announcements = data.tasks.iter().filter(|t| t.is_announcement()).count() as i64;
        summary.total_events = data.events.len() as i64;
        Ok(())
    });

    if let Err(err) = sync_res {
        eprintln!("[carlos-cal-sync] Error guardando agenda.json: {err}");
        return ExitCode::from(1);
    }

    if let Err(err) = store.export_default_markdown() {
        summary.warnings.push(format!("No se pudo escribir agenda.md: {err}"));
    }

    if !cli.no_waybar {
        signal_waybar();
    }

    if cli.json {
        if let Ok(json) = serde_json::to_string_pretty(&summary) {
            println!("{json}");
        }
    } else {
        println!(
            "[carlos-cal-sync] OK ({}) | recuerdos.md: {} tareas | reuniones.md: {} eventos | \
             classroom: {} tareas, {} anuncios | gcal_api: {} ({} cals, {} evs) | ics: {} evs | \
             JSON total: {} ítems ({} pendientes, {} anuncios), {} eventos",
            summary.timestamp,
            summary.carlos_md_tasks,
            summary.carlos_md_events,
            summary.classroom_tasks,
            summary.classroom_announcements,
            if summary.gcal_api_connected { "ok" } else { "pendiente" },
            summary.gcal_calendars,
            summary.gcal_events,
            summary.ics_events,
            summary.total_tasks,
            summary.pending_tasks,
            summary.announcements,
            summary.total_events,
        );
        for w in &summary.warnings {
            eprintln!("[carlos-cal-sync] Aviso: {w}");
        }
    }

    ExitCode::SUCCESS
}
