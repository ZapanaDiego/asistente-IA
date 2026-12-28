//! Conector de Google Classroom hacia `agenda.json`.
//!
//! Mapea tareas pendientes y anuncios recientes (±14 días) sin duplicados ni tareas antiguas ya entregadas.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_cal_core::time_lima::{LIMA_TZ, now_lima};
use carlos_cal_core::{AgendaData, AgendaStore, NewTask, TaskStatus, stable_hash};
use chrono::{DateTime, Duration};
use serde::Deserialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Deserialize)]
pub(crate) struct UniOutput {
    #[serde(default)]
    cursos: Vec<UniCourse>,
}

#[derive(Debug, Deserialize)]
struct UniCourse {
    #[serde(default)]
    curso: String,
    #[serde(default)]
    tareas: Vec<UniTask>,
    #[serde(default)]
    anuncios: Vec<UniAnnouncement>,
}

#[derive(Debug, Deserialize)]
struct UniTask {
    #[serde(default)]
    titulo: String,
    vence_arequipa: Option<String>,
    estado_entrega: Option<String>,
    enlace: Option<String>,
    tipo: Option<String>,
    #[serde(default)]
    entregada_tarde: bool,
}

#[derive(Debug, Deserialize)]
struct UniAnnouncement {
    id: Option<String>,
    creado: Option<String>,
    texto: Option<String>,
    enlace: Option<String>,
}

/// Aplica los cursos ya deserializados de Classroom sobre `AgendaData` (ventana ±14 días).
pub(crate) fn apply_classroom_output(agenda: &mut AgendaData, data: UniOutput) -> (usize, usize) {
    let now = now_lima();
    let now_ts = now.timestamp();
    let min_window_ts = (now - Duration::days(14)).timestamp();
    let max_window_ts = (now + Duration::days(14)).timestamp();
    let ann_cutoff_ts = min_window_ts;
    let mut task_count = 0_usize;
    let mut ann_count = 0_usize;

    for course in data.cursos {
        let course_name = if course.curso.trim().is_empty() {
            "Curso sin nombre"
        } else {
            course.curso.trim()
        };

        for task in course.tareas {
            let title = if task.titulo.trim().is_empty() {
                "Sin título"
            } else {
                task.titulo.trim()
            };
            let due_ts = task
                .vence_arequipa
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp());

            let estado_entrega = task
                .estado_entrega
                .as_deref()
                .unwrap_or("SIN_DATOS")
                .to_ascii_uppercase();
            let status = if matches!(estado_entrega.as_str(), "TURNED_IN" | "RETURNED") {
                TaskStatus::Done
            } else {
                TaskStatus::Pending
            };

            // Respetar límite estricto de ±2 semanas: omitir entregadas, vencidas > 14d o sin fecha muy antiguas
            if status == TaskStatus::Done {
                continue;
            }
            if let Some(dts) = due_ts {
                if dts < min_window_ts || dts > max_window_ts {
                    continue;
                }
            } else if task.entregada_tarde {
                continue;
            }

            let mut priority = 1;
            if status == TaskStatus::Pending
                && let Some(dts) = due_ts
            {
                let delta_h = (dts - now_ts) as f64 / 3600.0;
                if delta_h > 0.0 && delta_h <= 48.0 {
                    priority = 2;
                }
            }

            let enlace = task.enlace.as_deref().unwrap_or("").trim();
            let tipo = task.tipo.as_deref().unwrap_or("").trim();
            let title_low = title.to_lowercase();
            let item_type = if [
                "proyecto",
                "entregable",
                "ensayo",
                "informe",
                "exposición",
                "exposicion",
            ]
            .iter()
            .any(|kw| title_low.contains(kw))
            {
                "trabajo"
            } else {
                "tarea"
            };

            let mut notes_parts = Vec::new();
            if !tipo.is_empty() {
                notes_parts.push(format!("Tipo: {tipo}"));
            }
            notes_parts.push(format!(
                "Entrega: {estado_entrega}{}",
                if task.entregada_tarde { " (tarde)" } else { "" }
            ));
            if !enlace.is_empty() {
                notes_parts.push(format!("Enlace: {enlace}"));
            }
            let notes = notes_parts.join("\n");

            let id_seed = if enlace.is_empty() {
                format!("{course_name}|{title}")
            } else {
                enlace.to_string()
            };
            let ext_id = format!("classroom:{}", stable_hash(&id_seed, 20));

            if AgendaStore::upsert_task_in(
                agenda,
                &NewTask {
                    external_id: Some(&ext_id),
                    source: "classroom",
                    title,
                    course: course_name,
                    due_ts,
                    status,
                    priority,
                    notes: &notes,
                    item_type,
                    author: "Profesor",
                    preserve_done: false,
                },
            )
            .is_ok()
            {
                task_count += 1;
            }
        }

        for ann in course.anuncios {
            let Some(creado) = ann.creado.as_deref().map(str::trim).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Ok(parsed_dt) = DateTime::parse_from_rfc3339(creado) else {
                continue;
            };
            let ann_ts = parsed_dt.with_timezone(&LIMA_TZ).timestamp();
            if ann_ts < ann_cutoff_ts {
                continue;
            }

            let texto = ann.texto.as_deref().unwrap_or("").trim();
            let enlace = ann.enlace.as_deref().unwrap_or("").trim();
            if texto.is_empty() && enlace.is_empty() {
                continue;
            }

            let first_line = texto
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            let clean_line: String = first_line.split_whitespace().collect::<Vec<_>>().join(" ");
            let ann_title = if clean_line.is_empty() {
                format!("Anuncio de {course_name}")
            } else if clean_line.chars().count() > 110 {
                let mut t: String = clean_line.chars().take(107).collect();
                t = t.trim_end().to_string();
                t.push_str("...");
                t
            } else {
                clean_line
            };

            let ann_notes = if !enlace.is_empty() && !texto.contains(enlace) {
                if texto.is_empty() {
                    format!("Enlace: {enlace}")
                } else {
                    format!("{texto}\n\nEnlace: {enlace}")
                }
            } else {
                texto.to_string()
            };

            let ext_id = match ann.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(id) => format!("classroom_ann:{id}"),
                None => format!(
                    "classroom_ann:{}",
                    stable_hash(&format!("{course_name}|{creado}|{ann_title}"), 20)
                ),
            };

            if AgendaStore::upsert_task_in(
                agenda,
                &NewTask {
                    external_id: Some(&ext_id),
                    source: "classroom",
                    title: &ann_title,
                    course: course_name,
                    due_ts: Some(ann_ts),
                    status: TaskStatus::Pending,
                    priority: 1,
                    notes: &ann_notes,
                    item_type: "anuncio",
                    author: "Profesor",
                    preserve_done: true,
                },
            )
            .is_ok()
            {
                ann_count += 1;
            }
        }
    }

    (task_count, ann_count)
}

/// Sincroniza tareas y anuncios recientes (±14 días) desde Classroom (modo standalone).
#[allow(dead_code)]
pub fn sync_classroom(agenda: &mut AgendaData, bin_path: &Path) -> (usize, usize, Option<String>) {
    if !bin_path.is_file() {
        return (0, 0, Some(format!("CLI no encontrado: {}", bin_path.display())));
    }

    let output = match Command::new(bin_path).arg("cursos").output() {
        Ok(o) => o,
        Err(err) => {
            return (
                0,
                0,
                Some(format!("sin conexión o error en carlos-universidad: {err}")),
            );
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let msg = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return (
            0,
            0,
            Some(format!(
                "carlos-universidad devolvió código {:?}: {msg}",
                output.status.code()
            )),
        );
    }

    let data: UniOutput = match serde_json::from_slice(&output.stdout) {
        Ok(d) => d,
        Err(err) => {
            return (
                0,
                0,
                Some(format!("salida JSON inválida de carlos-universidad: {err}")),
            );
        }
    };

    let (task_count, ann_count) = apply_classroom_output(agenda, data);
    (task_count, ann_count, None)
}
