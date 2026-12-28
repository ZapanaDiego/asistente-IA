//! Router determinista de Nivel 1 (`router_rules`, < 0.5 ms y 0 tokens).
//!
//! Clasifica comandos frecuentes en español (pestañas 1..N, workspaces 1..N, abrir apps/URLs,
//! análisis de pantalla bajo pedido, búsqueda/lectura de archivos, tareas y memoria) antes de usar IA.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use crate::protocol::{RouteIntent, RouteLevel};
use crate::text_normalizer::fold_spanish;
use regex::Regex;
use std::sync::OnceLock;

/// Enrutador rápido basado en reglas deterministas.
#[derive(Debug, Default)]
pub struct RuleRouter;

impl RuleRouter {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Clasifica una orden normalizada devolviendo la intención y el nivel de resolución.
    #[must_use]
    pub fn classify(&self, text: &str) -> (RouteIntent, RouteLevel) {
        let trimmed = text.trim();
        let folded = fold_spanish(trimmed);

        if folded.is_empty() {
            return (RouteIntent::SystemStatus, RouteLevel::Rules);
        }

        // 1. Pestañas del navegador: "vete a la pestaña 2", "pestaña uno", "cambia a pestaña 3"
        if let Some(idx) = parse_tab_index(&folded) {
            return (RouteIntent::SwitchBrowserTab { index: idx }, RouteLevel::Rules);
        }
        if folded.contains("lista") && folded.contains("pestana")
            || folded == "pestanas"
            || folded.contains("que pestanas")
        {
            return (RouteIntent::ListBrowserTabs, RouteLevel::Rules);
        }

        // 2. Espacios de trabajo (workspaces 1..N)
        if let Some(idx) = parse_workspace_index(&folded) {
            return (RouteIntent::SwitchWorkspace { index: idx }, RouteLevel::Rules);
        }

        // 3. Visión de pantalla bajo pedido explícito
        if is_screen_vision_request(&folded) {
            return (
                RouteIntent::AnalyzeScreen {
                    question: trimmed.to_string(),
                },
                RouteLevel::Llm,
            );
        }

        // 4. Tareas (`tareas.md`)
        if let Some(task_body) = extract_add_task(trimmed, &folded) {
            return (RouteIntent::AddTask { text: task_body }, RouteLevel::Rules);
        }
        if (folded.contains("tarea") || folded.contains("pendiente"))
            && (folded.contains("que tengo")
                || folded.contains("lista")
                || folded.contains("mis tareas")
                || folded.contains("mis pendientes"))
        {
            return (RouteIntent::ListTasks, RouteLevel::Rules);
        }

        // 5. Leer archivo específico (con ruta o extensión conocida)
        if let Some(path) = extract_read_file(trimmed, &folded) {
            return (RouteIntent::ReadFile { path }, RouteLevel::Rules);
        }

        // 6. Buscar archivos
        if let Some(query) = extract_search_files(trimmed, &folded) {
            return (RouteIntent::SearchFiles { query }, RouteLevel::Rules);
        }

        // 7. Abrir app o URL
        if let Some(target) = extract_open_target(trimmed, &folded) {
            return (RouteIntent::OpenAppOrUrl { target }, RouteLevel::Rules);
        }

        // 8. Estado del sistema
        if matches!(
            folded.as_str(),
            "estado" | "status" | "ping" | "como estas sistema"
        ) {
            return (RouteIntent::SystemStatus, RouteLevel::Rules);
        }

        // 9. Consulta de memoria/proyectos explícita
        if folded.contains("mis proyectos")
            || folded.contains("que proyectos")
            || folded.contains("que recuerdas de")
        {
            return (
                RouteIntent::QueryMemory {
                    query: trimmed.to_string(),
                },
                RouteLevel::Rules,
            );
        }

        // 10. Cualquier otra petición compleja va al ejecutor LLM (Nivel 3)
        (
            RouteIntent::AskLlm {
                prompt: trimmed.to_string(),
            },
            RouteLevel::Llm,
        )
    }
}

fn spanish_number_word(tok: &str) -> Option<u32> {
    if let Ok(n) = tok.parse::<u32>() {
        return (1..=20).contains(&n).then_some(n);
    }
    match tok {
        "uno" | "una" | "primera" | "primero" => Some(1),
        "dos" | "segunda" | "segundo" => Some(2),
        "tres" | "tercera" | "tercero" => Some(3),
        "cuatro" | "cuarta" | "cuarto" => Some(4),
        "cinco" | "quinta" | "quinto" => Some(5),
        "seis" | "sexta" | "sexto" => Some(6),
        "siete" | "septima" | "septimo" => Some(7),
        "ocho" | "octava" | "octavo" => Some(8),
        "nueve" | "novena" | "noveno" => Some(9),
        "diez" | "decima" | "decimo" => Some(10),
        _ => None,
    }
}

fn parse_tab_index(folded: &str) -> Option<u32> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"\bpestana\s+(?:numero\s+)?([0-9]+|uno|una|dos|tres|cuatro|cinco|seis|siete|ocho|nueve|diez|primera|segunda|tercera|cuarta|quinta)\b")
            .expect("regex tab")
    });
    re.captures(folded)
        .and_then(|c| c.get(1))
        .and_then(|m| spanish_number_word(m.as_str()))
}

fn parse_workspace_index(folded: &str) -> Option<u32> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"\b(?:espacio\s+de\s+trabajo|escritorio|workspace)\s+(?:numero\s+)?([0-9]+|uno|dos|tres|cuatro|cinco|seis|siete|ocho|nueve|diez|primero|segundo|tercero|cuarto|quinto)\b")
            .expect("regex workspace")
    });
    re.captures(folded)
        .and_then(|c| c.get(1))
        .and_then(|m| spanish_number_word(m.as_str()))
}

fn is_screen_vision_request(folded: &str) -> bool {
    (folded.contains("pantalla") || folded.contains("screenshot") || folded.contains("captura"))
        && (folded.contains("ves")
            || folded.contains("viendo")
            || folded.contains("analiza")
            || folded.contains("lee")
            || folded.contains("mira")
            || folded.contains("que hay"))
}

fn extract_add_task(raw: &str, folded: &str) -> Option<String> {
    for prefix in [
        "agrega tarea ",
        "anade tarea ",
        "nueva tarea ",
        "anota pendiente ",
        "agrega pendiente ",
    ] {
        if let Some(rest_idx) = folded.find(prefix) {
            let body = raw[rest_idx + prefix.len()..].trim();
            if !body.is_empty() {
                return Some(body.to_string());
            }
        }
    }
    None
}

fn extract_read_file(raw: &str, folded: &str) -> Option<String> {
    if !(folded.starts_with("lee ") || folded.starts_with("leer ") || folded.contains("extrae texto de ")) {
        return None;
    }
    for tok in raw.split_whitespace() {
        let clean = tok.trim_matches(|c| matches!(c, '"' | '\'' | ',' | '.'));
        let low = clean.to_ascii_lowercase();
        if clean.contains('/')
            || low.ends_with(".pdf")
            || low.ends_with(".docx")
            || low.ends_with(".pptx")
            || low.ends_with(".odt")
            || low.ends_with(".md")
            || low.ends_with(".txt")
        {
            return Some(clean.to_string());
        }
    }
    None
}

fn extract_search_files(raw: &str, folded: &str) -> Option<String> {
    for prefix in [
        "busca archivo ",
        "buscar archivo ",
        "busca el archivo ",
        "encuentra archivo ",
    ] {
        if let Some(idx) = folded.find(prefix) {
            let q = raw[idx + prefix.len()..].trim();
            if !q.is_empty() {
                return Some(q.to_string());
            }
        }
    }
    None
}

fn extract_open_target(raw: &str, folded: &str) -> Option<String> {
    for prefix in ["abre ", "abrir "] {
        if folded.starts_with(prefix) {
            let rest = raw[prefix.len()..].trim();
            if !rest.is_empty() && !folded.contains("pestana") && !folded.contains("pantalla") {
                return Some(rest.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rule_router_common_spanish_commands() {
        let r = RuleRouter::new();
        assert_eq!(
            r.classify("Vete a la pestaña 2").0,
            RouteIntent::SwitchBrowserTab { index: 2 }
        );
        assert_eq!(
            r.classify("cambia a la pestaña uno").0,
            RouteIntent::SwitchBrowserTab { index: 1 }
        );
        assert_eq!(
            r.classify("vete al espacio de trabajo 3").0,
            RouteIntent::SwitchWorkspace { index: 3 }
        );
        assert_eq!(
            r.classify("abre youtube").0,
            RouteIntent::OpenAppOrUrl {
                target: "youtube".into()
            }
        );
        assert!(matches!(
            r.classify("analiza lo que estoy viendo en la pantalla").0,
            RouteIntent::AnalyzeScreen { .. }
        ));
        assert_eq!(
            r.classify("qué tengo pendiente").0,
            RouteIntent::ListTasks
        );
        assert_eq!(
            r.classify("agrega tarea Entregar informe #universidad").0,
            RouteIntent::AddTask {
                text: "Entregar informe #universidad".into()
            }
        );
        assert_eq!(
            r.classify("lee /tmp/clase.pptx").0,
            RouteIntent::ReadFile {
                path: "/tmp/clase.pptx".into()
            }
        );
    }
}
