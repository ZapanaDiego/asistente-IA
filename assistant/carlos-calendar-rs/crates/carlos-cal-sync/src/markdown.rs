//! Sincronizador de `recuerdos.md` y `reuniones.md`.
//!
//! Parsea secciones y viñetas en español para reflejar tareas y reuniones locales en `agenda.json` sin modificar esos archivos.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_cal_core::time_lima::{
    lima_timestamp, parse_spanish_date, parse_spanish_time, parse_spanish_time_range,
};
use carlos_cal_core::{AgendaData, AgendaStore, NewEvent, NewTask, TaskStatus, stable_hash};
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

static RE_HTML_COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("valid RE_HTML_COMMENT"));
static RE_BULLET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*-\s+([^:]+):\s*(.+)$").expect("valid RE_BULLET"));
static RE_PREFIX_PEND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^pendiente\s+de\s+").expect("valid RE_PREFIX_PEND"));
static RE_SUFFIX_DONE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*\(completad[oa]\)\s*$").expect("valid RE_SUFFIX_DONE")
});

/// Devuelve secciones `(h2_title, h3_title, body_lines)`.
pub fn parse_markdown_sections(content: &str) -> Vec<(String, String, Vec<String>)> {
    let mut sections = Vec::new();
    let mut current_h2 = String::new();
    let mut current_h3: Option<String> = None;
    let mut body: Vec<String> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim_end();
        if line.starts_with("## ") && !line.starts_with("### ") {
            if let Some(h3) = current_h3.take() {
                sections.push((current_h2.clone(), h3, std::mem::take(&mut body)));
            }
            current_h2 = line[3..].trim().to_string();
        } else if let Some(rest) = line.strip_prefix("### ") {
            if let Some(h3) = current_h3.take() {
                sections.push((current_h2.clone(), h3, std::mem::take(&mut body)));
            }
            current_h3 = Some(rest.trim().to_string());
        } else if current_h3.is_some() {
            body.push(line.to_string());
        }
    }

    if let Some(h3) = current_h3 {
        sections.push((current_h2, h3, body));
    }
    sections
}

/// Extrae campos clave-valor en formato `- Clave: Valor`.
pub fn extract_bullet_fields(lines: &[String]) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    for line in lines {
        if let Some(caps) = RE_BULLET.captures(line) {
            let key = caps[1].trim().to_lowercase();
            let val = caps[2].trim().to_string();
            fields.insert(key, val);
        }
    }
    fields
}

/// Sincroniza `recuerdos.md` hacia `tasks` (`source='carlos_md'`).
pub fn sync_recuerdos_md(data: &mut AgendaData, path: &Path) -> usize {
    let Ok(content) = fs::read_to_string(path) else {
        return 0;
    };
    let mut count = 0_usize;

    for (h2, h3, body) in parse_markdown_sections(&content) {
        let h2_low = h2.to_lowercase();
        let h3_low = h3.to_lowercase();
        let is_pending = h3_low.starts_with("pendiente de ");
        let is_completed_sec = h2_low.contains("completada");
        if !(is_pending || is_completed_sec) {
            continue;
        }

        let fields = extract_bullet_fields(&body);
        let t1 = RE_PREFIX_PEND.replace(&h3, "");
        let title = RE_SUFFIX_DONE.replace(t1.trim(), "").trim().to_string();
        if title.is_empty() {
            continue;
        }

        let course = fields
            .get("curso")
            .cloned()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                title
                    .split_once('—')
                    .map(|(left, _)| left.trim().to_string())
            })
            .unwrap_or_default();

        let date_text = [
            "fecha límite",
            "fecha limite",
            "fecha límite que tenía",
            "fecha limite que tenia",
            "fecha",
        ]
        .iter()
        .find_map(|k| fields.get(*k))
        .map(String::as_str)
        .unwrap_or("");

        let time_text = ["hora marcada", "hora límite", "hora limite", "hora"]
            .iter()
            .find_map(|k| fields.get(*k))
            .map(String::as_str)
            .unwrap_or("");

        let due_ts = parse_spanish_date(date_text, None).and_then(|(y, mo, d)| {
            let (hh, mm) = parse_spanish_time(time_text)
                .or_else(|| parse_spanish_time(date_text))
                .unwrap_or((23, 59));
            lima_timestamp(y, mo, d, hh, mm)
        });

        let estado_raw = fields
            .get("estado")
            .map(|s| s.to_lowercase())
            .unwrap_or_default();
        let status = if is_completed_sec
            || estado_raw.contains("completad")
            || estado_raw.contains("entregad")
        {
            TaskStatus::Done
        } else {
            TaskStatus::Pending
        };

        let prio_raw = fields
            .get("prioridad")
            .map(|s| s.to_lowercase())
            .unwrap_or_default();
        let priority = if ["alta", "urgente", "crítica", "critica"]
            .iter()
            .any(|w| prio_raw.contains(w))
        {
            3
        } else if prio_raw.contains("media") {
            2
        } else {
            1
        };

        let mut notes_parts = Vec::new();
        for k in [
            "descripción",
            "descripcion",
            "avance",
            "recordatorio",
            "nota",
            "margen de trabajo",
        ] {
            if let Some(v) = fields.get(k) {
                let mut chars = k.chars();
                let cap = match chars.next() {
                    Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
                    None => String::new(),
                };
                notes_parts.push(format!("{cap}: {v}"));
            }
        }
        let notes = notes_parts.join("\n");
        let ext_id = format!("carlos_md:task:{}", stable_hash(&title, 16));

        if AgendaStore::upsert_task_in(
            data,
            &NewTask {
                external_id: Some(&ext_id),
                source: "carlos_md",
                title: &title,
                course: &course,
                due_ts,
                status,
                priority,
                notes: &notes,
                item_type: "tarea",
                author: "Tú",
                preserve_done: false,
            },
        )
        .is_ok()
        {
            count += 1;
        }
    }

    count
}

/// Sincroniza `reuniones.md` hacia `events` (`source='carlos_md'`).
pub fn sync_reuniones_md(data: &mut AgendaData, path: &Path) -> usize {
    let Ok(raw) = fs::read_to_string(path) else {
        return 0;
    };
    let content = RE_HTML_COMMENT.replace_all(&raw, "");
    let mut count = 0_usize;

    for (h2, h3, body) in parse_markdown_sections(&content) {
        let h2_low = h2.to_lowercase();
        if h2_low.contains("finalizada") {
            continue;
        }

        let fields = extract_bullet_fields(&body);
        let date_text = fields
            .get("fecha")
            .or_else(|| fields.get("fecha y hora"))
            .map(String::as_str)
            .unwrap_or("");
        let time_text = fields.get("hora").map(String::as_str).unwrap_or("");

        let parsed_date = parse_spanish_date(date_text, None)
            .or_else(|| parse_spanish_date(&body.join("\n"), None));
        let Some((y, mo, d)) = parsed_date else {
            continue;
        };

        let range_src = if time_text.is_empty() {
            date_text
        } else {
            time_text
        };
        let (t_start, t_end) = parse_spanish_time_range(range_src);

        let (start_ts, end_ts, all_day) = if let Some((sh, sm)) = t_start {
            let Some(st) = lima_timestamp(y, mo, d, sh, sm) else {
                continue;
            };
            let en = t_end
                .and_then(|(eh, em)| lima_timestamp(y, mo, d, eh, em))
                .filter(|&e| e > st)
                .unwrap_or(st + 3600);
            (st, Some(en), false)
        } else {
            let Some(st) = lima_timestamp(y, mo, d, 0, 0) else {
                continue;
            };
            (st, Some(st + 86_400), true)
        };

        let category = if h2_low.contains("confirmar") {
            "reunion_por_confirmar"
        } else {
            "reunion"
        };
        let location = fields
            .get("lugar")
            .or_else(|| fields.get("modalidad"))
            .map(String::as_str)
            .unwrap_or("");

        let mut desc_parts = Vec::new();
        for k in [
            "organizador",
            "modalidad",
            "créditos",
            "creditos",
            "enlace",
            "estado",
            "fuente",
        ] {
            if let Some(v) = fields.get(k) {
                let mut chars = k.chars();
                let cap = match chars.next() {
                    Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
                    None => String::new(),
                };
                desc_parts.push(format!("{cap}: {v}"));
            }
        }
        let description = desc_parts.join("\n");
        let date_iso = format!("{y:04}-{mo:02}-{d:02}");
        let ext_id = format!("carlos_md:event:{}", stable_hash(&format!("{h3}|{date_iso}"), 16));

        if AgendaStore::upsert_event_in(
            data,
            &NewEvent {
                external_id: Some(&ext_id),
                source: "carlos_md",
                title: h3.trim(),
                description: &description,
                start_ts,
                end_ts,
                all_day,
                category,
                location,
                calendar_name: "Reuniones",
                color_hex: Some("#38bdf8"),
                is_schedule: false,
            },
        )
        .is_ok()
        {
            count += 1;
        }
    }

    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_markdown_sections_and_bullets() {
        let md = "\
## Pendientes
### Pendiente de Compiladores — Laboratorio 4
- Curso: Compiladores
- Fecha límite: 22 de diciembre de 2026
- Hora límite: 11:59 p.m.
- Prioridad: alta
";
        let secs = parse_markdown_sections(md);
        assert_eq!(secs.len(), 1);
        let fields = extract_bullet_fields(&secs[0].2);
        assert_eq!(fields.get("curso").map(String::as_str), Some("Compiladores"));
        assert_eq!(fields.get("prioridad").map(String::as_str), Some("alta"));
    }
}
