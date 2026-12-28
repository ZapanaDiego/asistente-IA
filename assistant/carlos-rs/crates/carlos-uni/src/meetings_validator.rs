//! Meetings source validator and safe `reuniones.md` updater (port of `/home/diego/.local/bin/carlos-reuniones`).
//!
//! Guarantees:
//! - Verifies every extracted meeting against its original email source (`source_id`).
//! - Validates literal evidence in the email body for extracurricular credits (`crédit`/`credit`).
//! - Filters join links strictly against `enlaces_para_unirse` from the source email (Meet/Zoom/Teams).
//! - Updates `reuniones.md` atomically via `carlos_types::atomic_write_0600` preserving symlinks
//!   (zero `remove_file`, `remove_dir*`, or `set_len`).

use crate::gmail::{extract_url_host, is_allowed_meeting_host};
use carlos_types::{atomic_write_0600, now_lima};
use chrono::NaiveDate;
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub struct MeetingsValidatorOptions {
    pub require_credits: bool,
    pub require_presencial: bool,
    pub require_virtual: bool,
    pub save: bool,
}

fn presencial_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(?:presencial|auditorio|campus)\b").unwrap())
}

fn virtual_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(?:virtual|en línea|webinar)\b").unwrap())
}

fn hour_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d$").unwrap())
}

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)^```(?:json)?\s*(.*?)\s*```$").unwrap())
}

/// Normalize whitespace, cap length, and replace backticks with single quotes (matching Python `clean`).
pub fn clean_field(value: Option<&Value>, limit: usize) -> String {
    let raw = match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let collapsed = raw
        .replace('\n', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let truncated: String = collapsed.chars().take(limit).collect();
    truncated.replace('`', "'")
}

/// Validate extracted meetings JSON against `sources_json` and optionally update `target_md`.
/// Returns the exact lines to print to stdout.
pub fn validate_and_process_meetings(
    sources_json: &str,
    extracted_raw: &str,
    opts: &MeetingsValidatorOptions,
    target_md: &Path,
) -> Result<Vec<String>, String> {
    let today = now_lima().date_naive();
    validate_and_process_meetings_at(sources_json, extracted_raw, opts, target_md, today)
}

pub fn validate_and_process_meetings_at(
    sources_json: &str,
    extracted_raw: &str,
    opts: &MeetingsValidatorOptions,
    target_md: &Path,
    today: NaiveDate,
) -> Result<Vec<String>, String> {
    let source: Value = serde_json::from_str(sources_json)
        .map_err(|e| format!("JSON de fuentes inválido: {e}"))?;
    let mut available: HashMap<String, &Value> = HashMap::new();
    if let Some(arr) = source.get("correos").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                available.insert(id.to_string(), item);
            }
        }
    }

    let trimmed = extracted_raw.trim();
    let unwrapped = if trimmed.starts_with("```") {
        fence_re()
            .captures(trimmed)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim())
            .unwrap_or(trimmed)
    } else {
        trimmed
    };

    let extracted: Value = serde_json::from_str(unwrapped)
        .map_err(|e| format!("JSON de extracción inválido: {e}"))?;
    let reuniones = extracted
        .as_object()
        .and_then(|o| o.get("reuniones"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| "La extracción no contiene una lista de reuniones".to_string())?;

    let mut old = if opts.save {
        fs::read_to_string(target_md)
            .map_err(|e| format!("No pude leer {}: {e}", target_md.display()))?
    } else {
        String::new()
    };

    let mut additions: Vec<(&'static str, String)> = Vec::new();
    let mut saved_links: Vec<String> = Vec::new();
    let mut already_saved: usize = 0;
    let mut summaries: Vec<String> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();

    for event in reuniones.iter().take(15) {
        let Some(ev_obj) = event.as_object() else {
            continue;
        };
        let mid = match ev_obj.get("source_id") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
        let Some(&mail) = available.get(&mid) else {
            continue;
        };

        let title = clean_field(ev_obj.get("titulo"), 180);
        if title.is_empty() {
            continue;
        }

        let modality = clean_field(ev_obj.get("modalidad"), 30).to_lowercase();
        let body_combined = format!(
            "{} {} {}",
            mail.get("asunto").and_then(|v| v.as_str()).unwrap_or(""),
            mail.get("contenido").and_then(|v| v.as_str()).unwrap_or(""),
            mail.get("fragmento").and_then(|v| v.as_str()).unwrap_or("")
        );
        let body = body_combined
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();

        let allowed_links: Vec<String> = mail
            .get("enlaces_para_unirse")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .filter(|u| {
                        extract_url_host(u)
                            .map(|h| is_allowed_meeting_host(&h))
                            .unwrap_or(false)
                    })
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();

        if opts.require_presencial
            && (modality != "presencial" || !presencial_re().is_match(&body))
        {
            continue;
        }
        if opts.require_virtual
            && (modality != "virtual"
                || (allowed_links.is_empty() && !virtual_re().is_match(&body)))
        {
            continue;
        }

        let mut day = clean_field(ev_obj.get("fecha"), 20);
        let parsed_day = if !day.is_empty() {
            match NaiveDate::parse_from_str(&day, "%Y-%m-%d") {
                Ok(d) => {
                    if d < today {
                        continue;
                    }
                    Some(d)
                }
                Err(_) => {
                    day.clear();
                    None
                }
            }
        } else {
            None
        };

        let mut hour = clean_field(ev_obj.get("hora"), 10);
        if !hour.is_empty() && !hour_re().is_match(&hour) {
            hour.clear();
        }

        let key = (title.to_lowercase(), day.clone(), hour.clone());
        if seen.contains(&key) {
            continue;
        }

        let credit = clean_field(ev_obj.get("creditos"), 30).to_lowercase();
        let evidence = clean_field(ev_obj.get("evidencia"), 240);
        let ev_low = evidence.to_lowercase();
        let confirmed = credit == "confirmados"
            && !evidence.is_empty()
            && body.contains(&ev_low)
            && (ev_low.contains("crédit") || ev_low.contains("credit"));

        if opts.require_credits && !confirmed {
            continue;
        }

        seen.insert(key);

        if opts.save {
            let day_label = if day.is_empty() {
                "por confirmar"
            } else {
                day.as_str()
            };
            let needle = format!("- Fecha y hora (Arequipa): {day_label}");
            if has_existing_meeting_entry(&old, &title, &needle) {
                already_saved += 1;
                continue;
            }
        }

        let requested_link = clean_field(ev_obj.get("enlace"), 500);
        let join_link = if !requested_link.is_empty()
            && allowed_links.iter().any(|l| l == &requested_link)
        {
            requested_link
        } else {
            "por confirmar".to_string()
        };

        if !opts.save {
            let spoken_date = match parsed_day {
                Some(d) => d.format("%d/%m").to_string(),
                None => "fecha por confirmar".to_string(),
            };
            let location = if modality == "presencial" {
                clean_field(ev_obj.get("lugar"), 100)
            } else {
                String::new()
            };
            let mut s = format!("{title}, {spoken_date}");
            if !hour.is_empty() {
                s.push_str(&format!(" a las {hour}"));
            }
            if !location.is_empty() {
                s.push_str(&format!(", en {location}"));
            }
            summaries.push(s);
            continue;
        }

        let section = if confirmed && !day.is_empty() {
            "Por asistir"
        } else {
            "Por confirmar"
        };

        let day_text = if day.is_empty() {
            "por confirmar"
        } else {
            day.as_str()
        };
        let hour_text = if hour.is_empty() {
            " (hora por confirmar)".to_string()
        } else {
            format!(" a las {hour}")
        };
        let organizador = clean_field(ev_obj.get("organizador"), 300);
        let org_text = if organizador.is_empty() {
            "por confirmar"
        } else {
            organizador.as_str()
        };
        let mod_text = if modality.is_empty() {
            "por confirmar"
        } else {
            modality.as_str()
        };
        let lugar = clean_field(ev_obj.get("lugar"), 300);
        let lugar_text = if lugar.is_empty() {
            "por confirmar"
        } else {
            lugar.as_str()
        };
        let cred_text = if confirmed {
            "confirmados en el correo"
        } else {
            "por confirmar"
        };
        let ev_text = if evidence.is_empty() {
            "no indicada"
        } else {
            evidence.as_str()
        };
        let mail_link = mail
            .get("enlace_correo")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let reg_date = today.format("%Y-%m-%d").to_string();

        let block = format!(
            "\n### {title}\n\n\
            - Fecha y hora (Arequipa): {day_text}{hour_text}\n\
            - Organizador: {org_text}\n\
            - Modalidad: {mod_text}\n\
            - Lugar: {lugar_text}\n\
            - Enlace para unirse: {join_link}\n\
            - Créditos extracurriculares: {cred_text}\n\
            - Evidencia: {ev_text}\n\
            - Correo de origen: {mail_link} (ID: {mid})\n\
            - Estado: {section}\n\
            - Registrado: {reg_date}\n"
        );
        additions.push((section, block));
        if join_link != "por confirmar" {
            saved_links.push(join_link);
        }
    }

    let mut out_lines = Vec::new();
    if !opts.save {
        if summaries.is_empty() {
            out_lines.push("No encontré reuniones próximas que coincidan con la búsqueda.".to_string());
        } else {
            let preview: Vec<&str> = summaries.iter().take(3).map(|s| s.as_str()).collect();
            out_lines.push(format!(
                "Encontré {} coincidencias. {}.",
                summaries.len(),
                preview.join(". ")
            ));
        }
        return Ok(out_lines);
    }

    if !additions.is_empty() {
        for (section, block) in &additions {
            let marker = format!("## {section}\n");
            let Some(pos) = old.find(&marker) else {
                return Err(format!("Falta la sección de reuniones: {section}"));
            };
            let insert_at = pos + marker.len();
            old.insert_str(insert_at, block);
        }
        atomic_write_0600(target_md, old.as_bytes())
            .map_err(|e| format!("No pude guardar {}: {e}", target_md.display()))?;
    }

    if !additions.is_empty() {
        if additions.len() == 1 {
            out_lines.push("Ya anoté la reunión en reuniones.md.".to_string());
        } else {
            out_lines.push(format!(
                "Ya anoté {} reuniones en reuniones.md.",
                additions.len()
            ));
        }
    } else if already_saved > 0 {
        out_lines.push("Las reuniones encontradas ya estaban anotadas en reuniones.md.".to_string());
    } else {
        out_lines
            .push("No encontré reuniones futuras con datos suficientes para anotarlas.".to_string());
    }

    if !additions.is_empty() {
        if opts.require_presencial {
            out_lines.push("Los detalles de asistencia quedaron en reuniones.md.".to_string());
        } else if !saved_links.is_empty() {
            if saved_links.len() == 1 {
                out_lines.push(
                    "El enlace para unirse quedó allí; puedes abrirlo cuando quieras entrar."
                        .to_string(),
                );
            } else {
                out_lines.push(
                    "Los enlaces para unirse quedaron allí; puedes abrirlos cuando quieras entrar."
                        .to_string(),
                );
            }
        } else {
            out_lines.push(
                "Los correos no proporcionaron enlaces para unirse; quedaron por confirmar."
                    .to_string(),
            );
        }
    }

    Ok(out_lines)
}

fn has_existing_meeting_entry(doc: &str, title: &str, needle: &str) -> bool {
    let header = format!("### {title}");
    let lines: Vec<&str> = doc.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if lines[i] == header {
            let mut j = i + 1;
            while j < lines.len() && !lines[j].starts_with("## ") && !lines[j].starts_with("### ") {
                if lines[j].contains(needle) {
                    return true;
                }
                j += 1;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    false
}
