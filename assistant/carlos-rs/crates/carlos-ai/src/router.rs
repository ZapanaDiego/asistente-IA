//! Enrutador de intenciones (`IntentRouter`).
//!
//! Normaliza dictado fonético y decide mediante cadena de responsabilidad si la orden es rápida, académica, de agente o trabajo en segundo plano.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_types::{fold_text, RouteDecision};
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

const DEFAULT_COURSES: &[&str] = &[
    "Compiladores",
    "Sistemas operativos",
    "Métodos numéricos",
    "Base de Datos",
];

fn normalize_phonetics(raw: &str) -> String {
    static RULES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    static ACADEMIC_RE: OnceLock<Regex> = OnceLock::new();
    static HACE_MENOS_RE: OnceLock<Regex> = OnceLock::new();

    let rules = RULES.get_or_init(|| {
        vec![
            (Regex::new(r"(?i)\bcela\s*,?\s*roma\b").unwrap(), "classroom"),
            (Regex::new(r"(?i)\bclass\s+run\b").unwrap(), "classroom"),
            (Regex::new(r"(?i)\b(?:clasrum|clarum)\b").unwrap(), "classroom"),
            (Regex::new(r"(?i)\btienes\s+exceso\s+a\b").unwrap(), "tienes acceso a"),
            (Regex::new(r"(?i)\b(?:ese\s+ducarpeta|en\s+du\s+carpeta)\b").unwrap(), "en tu carpeta"),
            (Regex::new(r"(?i)\bmontos\s+extracurriculares\b").unwrap(), "créditos extracurriculares"),
            (Regex::new(r"(?i)\b(?:abresen|abresendo|abrecen|abracen)\b").unwrap(), "abre zen"),
            (Regex::new(r"(?i)\b(?:punto\s+de\s+mede|punto\s+eme\s+de|punto\s+emede|punto\s+md)\b").unwrap(), ".md"),
        ]
    });
    let academic = ACADEMIC_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:curso|clase|compiladores|ppt|ppts|pptx|diapositiva|diapositivas|tema|temas|classroom|trabajo\s+de\s+clase)\b").unwrap()
    });
    let hace_menos = HACE_MENOS_RE.get_or_init(|| Regex::new(r"(?i)\bhace\s+menos\s+(\d{1,2})\b").unwrap());

    let mut out = raw.trim().to_string();
    for (re, rep) in rules {
        out = re.replace_all(&out, *rep).into_owned();
    }
    if academic.is_match(&fold_text(&out)) {
        out = hace_menos.replace_all(&out, "semana $1").into_owned();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct IntentRouter {
    courses: Vec<String>,
}

impl Default for IntentRouter {
    fn default() -> Self {
        Self::new(DEFAULT_COURSES.iter().map(|s| (*s).to_string()).collect())
    }
}

impl IntentRouter {
    pub fn new(courses: Vec<String>) -> Self {
        Self { courses }
    }

    fn detect_course(&self, folded: &str) -> String {
        for c in &self.courses {
            let fc = fold_text(c);
            if !fc.is_empty() && folded.contains(&fc) {
                return c.clone();
            }
        }
        String::new()
    }

    pub fn route(&self, raw_text: &str) -> RouteDecision {
        static DOWNLOAD_RE: OnceLock<Regex> = OnceLock::new();
        static MATERIAL_RE: OnceLock<Regex> = OnceLock::new();
        static SUMMARY_DOC_RE: OnceLock<Regex> = OnceLock::new();
        static EXPLICIT_BG_RE: OnceLock<Regex> = OnceLock::new();
        static FILE_WRITE_RE: OnceLock<Regex> = OnceLock::new();
        static AGENT_TOOLS_RE: OnceLock<Regex> = OnceLock::new();
        static SAVED_NOTES_RE: OnceLock<Regex> = OnceLock::new();
        static FORBIDS_SAVED_RE: OnceLock<Regex> = OnceLock::new();
        static TEMAS_RE: OnceLock<Regex> = OnceLock::new();

        let dl_re = DOWNLOAD_RE.get_or_init(|| Regex::new(r"\b(?:descarg\w*|baja\w*)\b").unwrap());
        let mat_re = MATERIAL_RE.get_or_init(|| {
            Regex::new(r"\b(?:ppt|ppts|pptx|powerpoint|diapositiva|diapositivas|material|materiales|trabajo\s+de\s+clase)\b").unwrap()
        });
        let sum_re = SUMMARY_DOC_RE.get_or_init(|| {
            Regex::new(r"\b(?:resum\w*|documento|carpeta|archivo|informe|guia|apuntes)\b").unwrap()
        });
        let bg_re = EXPLICIT_BG_RE.get_or_init(|| {
            Regex::new(r"\b(?:no\s+como\s+acciones\s+rapidas|con\s+tiempo|tomate\s+tu\s+tiempo|en\s+segundo\s+plano|analices\s+con\s+calma)\b").unwrap()
        });
        let fw_re = FILE_WRITE_RE.get_or_init(|| Regex::new(r"\b(?:crea|guarda|escribe)\s+un\s+(?:resumen|documento|archivo)\b").unwrap());
        let agent_re = AGENT_TOOLS_RE.get_or_init(|| {
            Regex::new(r"\b(?:classroom|trabajo\s+de\s+clase|ppt|ppts|pptx|powerpoint|diapositiva|diapositivas|descarg\w*|pantalla|ventana|captura|archivo|documento|carpeta|pdf|guarda|crea|edita|escribe|instala|ejecuta|terminal|clic|boton|horario|calendario|agenda|gmail|correo|correos|drive)\b").unwrap()
        });
        let notes_re = SAVED_NOTES_RE.get_or_init(|| {
            Regex::new(r"\b(?:recuerdos\.md|mis\s+notas|anota\s+en\s+mis\s+recuerdos|guarda\s+en\s+mis\s+recuerdos|reuniones\.md)\b").unwrap()
        });
        let forbid_notes_re = FORBIDS_SAVED_RE.get_or_init(|| {
            Regex::new(r"\b(?:classroom|gmail|ppt|ppts|pptx|diapositiva|diapositivas|trabajo\s+de\s+clase|descarg\w*)\b").unwrap()
        });
        let temas_re = TEMAS_RE.get_or_init(|| Regex::new(r"\b(?:temas|ultimos\s+temas|semana\s+\d+)\b").unwrap());

        let normalized = normalize_phonetics(raw_text);
        let folded = fold_text(&normalized);
        let course = self.detect_course(&folded);

        let has_dl = dl_re.is_match(&folded);
        let has_mat = mat_re.is_match(&folded);
        let has_sum = sum_re.is_match(&folded);
        let explicit_bg = bg_re.is_match(&folded);
        let req_write = fw_re.is_match(&folded);

        if explicit_bg || (has_dl && has_mat && has_sum) {
            let mut meta = Map::new();
            meta.insert("needs_drive_download".into(), Value::from(has_dl));
            meta.insert("requires_file_write".into(), Value::from(req_write));
            meta.insert("bypass_readonly_uni".into(), Value::from(true));
            return RouteDecision {
                route: "background_job".into(),
                normalized_text: normalized,
                reason: "heavy_academic_or_explicit_background".into(),
                target_course: course,
                should_background: true,
                metadata: meta,
            };
        }

        if notes_re.is_match(&folded) && !forbid_notes_re.is_match(&folded) {
            return RouteDecision {
                route: "saved_notes".into(),
                normalized_text: normalized,
                reason: "explicit_saved_notes".into(),
                target_course: course,
                should_background: false,
                metadata: Map::new(),
            };
        }

        if agent_re.is_match(&folded) || (!course.is_empty() && temas_re.is_match(&folded)) {
            let mut meta = Map::new();
            meta.insert("needs_drive_download".into(), Value::from(has_dl && has_mat));
            meta.insert("requires_file_write".into(), Value::from(req_write));
            meta.insert("bypass_readonly_uni".into(), Value::from(false));
            return RouteDecision {
                route: "gemini_agent".into(),
                normalized_text: normalized,
                reason: "requires_local_or_academic_tools".into(),
                target_course: course,
                should_background: false,
                metadata: meta,
            };
        }

        RouteDecision {
            route: "gemini_stream".into(),
            normalized_text: normalized,
            reason: "conversational_default".into(),
            target_course: course,
            should_background: false,
            metadata: Map::new(),
        }
    }
}
