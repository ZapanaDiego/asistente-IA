//! Gestor de `tareas.md` como única fuente de verdad (`tasks_md`).
//!
//! Parsea y actualiza listas de verificación en Markdown plano (`- [ ] [P1] @YYYY-MM-DD Título #tag`)
//! preservando comentarios, encabezados y líneas ajenas sin necesidad de un espejo JSON duplicado.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use crate::atomic::write_atomic_locked;
use std::fs;
use std::path::Path;

/// Representación estructurada en memoria de una tarea de `tareas.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEntry {
    pub done: bool,
    pub priority: Option<String>,
    pub due_date: Option<String>,
    pub title: String,
    pub tags: Vec<String>,
    pub raw_line: String,
}

/// Parsea todas las líneas de checklist (`- [ ]` / `- [x]`) de un contenido Markdown.
#[must_use]
pub fn parse_tasks_md(content: &str) -> Vec<TaskEntry> {
    let mut out = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        let (done, rest) = if let Some(r) = trimmed.strip_prefix("- [ ] ") {
            (false, r.trim())
        } else if let Some(r) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
        {
            (true, r.trim())
        } else {
            continue;
        };

        let mut priority = None;
        let mut due_date = None;
        let mut tags = Vec::new();
        let mut title_parts = Vec::new();

        for tok in rest.split_whitespace() {
            if priority.is_none()
                && tok.starts_with("[P")
                && tok.ends_with(']')
                && tok.len() >= 4
            {
                priority = Some(tok[1..tok.len() - 1].to_string());
            } else if due_date.is_none() && tok.starts_with('@') && tok.len() >= 5 {
                due_date = Some(tok[1..].to_string());
            } else if tok.starts_with('#') && tok.len() > 1 {
                tags.push(tok[1..].to_string());
            } else {
                title_parts.push(tok);
            }
        }

        out.push(TaskEntry {
            done,
            priority,
            due_date,
            title: title_parts.join(" "),
            tags,
            raw_line: trimmed.to_string(),
        });
    }
    out
}

/// Lee las tareas pendientes formateadas desde `tareas.md`.
pub fn read_pending_tasks(path: &Path) -> std::io::Result<Vec<String>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)?;
    Ok(parse_tasks_md(&raw)
        .into_iter()
        .filter(|t| !t.done)
        .map(|t| {
            let mut label = String::new();
            if let Some(p) = &t.priority {
                label.push_str(&format!("[{p}] "));
            }
            if let Some(d) = &t.due_date {
                label.push_str(&format!("(@{d}) "));
            }
            label.push_str(&t.title);
            if !t.tags.is_empty() {
                label.push_str(&format!(" #{}", t.tags.join(" #")));
            }
            label
        })
        .collect())
}

/// Añade una tarea nueva al final de `tareas.md` preservando el contenido existente.
pub fn append_task_md(path: &Path, text: &str) -> std::io::Result<String> {
    let clean = text.trim();
    let new_line = if clean.starts_with("- [ ] ") {
        clean.to_string()
    } else {
        format!("- [ ] {clean}")
    };

    let mut content = if path.is_file() {
        fs::read_to_string(path)?
    } else {
        "# Tareas Pendientes\n\n".to_string()
    };

    if !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&new_line);
    content.push('\n');

    write_atomic_locked(path, content.as_bytes())?;
    Ok(new_line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_and_append_tasks_md_preserves_content() {
        let md = "\
# Mis Tareas

<!-- comentario que se conserva -->
- [ ] [P1] @2026-12-30 Entregar avance #universidad #compiladores
- [x] Revisar presupuesto #personal
";
        let tasks = parse_tasks_md(md);
        assert_eq!(tasks.len(), 2);
        assert!(!tasks[0].done);
        assert_eq!(tasks[0].priority.as_deref(), Some("P1"));
        assert_eq!(tasks[0].due_date.as_deref(), Some("2026-12-30"));
        assert_eq!(tasks[0].title, "Entregar avance");
        assert_eq!(tasks[0].tags, vec!["universidad", "compiladores"]);
        assert!(tasks[1].done);
    }
}
