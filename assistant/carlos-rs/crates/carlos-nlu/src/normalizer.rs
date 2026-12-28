//! Normalizador de transcripciones STT y prompt de Whisper.
//!
//! Corrige errores frecuentes del dictado por voz en español y construye el prompt dinámico con vocabulario del usuario para mejorar precisión.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

pub const BASE_PROMPT_TERMS: &[&str] = &[
    "Carlos",
    "Zen",
    "Firefox",
    "Brave",
    "Kitty",
    "Nemo",
    "VS Code",
    "Steam",
    "Hyprland",
    "Arequipa",
    "Misti",
    "Classroom",
    "Gmail",
    "PPT",
    "PowerPoint",
    "horario",
    "agenda",
    "semana",
    "Markdown",
    ".md",
    "temario",
    "YouTube",
    "Discord",
    "GitHub",
];

static ACADEMIC_CONTEXT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:curso|clase|compiladores|ppt|ppts|pptx|diapositiva|diapositivas|tema|temas|classroom|trabajo\s+de\s+clase)\b",
    )
    .expect("valid ACADEMIC_CONTEXT_RE")
});

static PHONETIC_RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        (
            Regex::new(r"(?i)\bcela\s*,?\s*roma\b").expect("valid regex"),
            "classroom",
        ),
        (
            Regex::new(r"(?i)\bclass\s+run\b").expect("valid regex"),
            "classroom",
        ),
        (
            Regex::new(r"(?i)\b(?:clasrum|clarum)\b").expect("valid regex"),
            "classroom",
        ),
        (
            Regex::new(r"(?i)\btienes\s+exceso\s+a\b").expect("valid regex"),
            "tienes acceso a",
        ),
        (
            Regex::new(r"(?i)\b(?:ese\s+ducarpeta|en\s+du\s+carpeta)\b").expect("valid regex"),
            "en tu carpeta",
        ),
        (
            Regex::new(r"(?i)\bmontos\s+extracurriculares\b").expect("valid regex"),
            "créditos extracurriculares",
        ),
        (
            Regex::new(r"(?i)\b(?:abresen|abresendo|abrecen|abracen)\b").expect("valid regex"),
            "abre zen",
        ),
        (
            Regex::new(r"(?i)\bpunto\s+(?:de\s+mede|eme\s+de|emede|md)\b").expect("valid regex"),
            ".md",
        ),
    ]
});

static HACE_MENOS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bhace\s+menos\s+(\d{1,2})\b").expect("valid HACE_MENOS_RE")
});

fn fold_simple(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    for ch in text.nfd() {
        if !unicode_normalization::char::is_combining_mark(ch) {
            for lc in ch.to_lowercase() {
                stripped.push(lc);
            }
        }
    }
    stripped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Apply phonetic STT fixes and academic context rules (`hace menos N` -> `semana N`).
pub fn normalize_for_routing(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut out = trimmed.to_string();
    for (pattern, replacement) in PHONETIC_RULES.iter() {
        out = pattern.replace_all(&out, *replacement).into_owned();
    }
    if ACADEMIC_CONTEXT_RE.is_match(&fold_simple(&out)) {
        out = HACE_MENOS_RE.replace_all(&out, "semana $1").into_owned();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Build Whisper STT prompt combining base terms and deduplicated known course names.
pub fn build_stt_prompt<S: AsRef<str>>(known_courses: &[S]) -> String {
    let mut terms: Vec<String> = Vec::with_capacity(BASE_PROMPT_TERMS.len() + known_courses.len());
    let mut seen: HashSet<String> = HashSet::new();

    for &item in BASE_PROMPT_TERMS {
        let clean = item.trim();
        let key = fold_simple(clean);
        if !clean.is_empty() && seen.insert(key) {
            terms.push(clean.to_string());
        }
    }

    for course in known_courses {
        let clean = course.as_ref().trim();
        let key = fold_simple(clean);
        if !clean.is_empty() && seen.insert(key) {
            terms.push(clean.to_string());
        }
    }

    format!(
        "Transcripción en español peruano. Nombres propios y términos: {}.",
        terms.join(", ")
    )
}

/// Stateful wrapper matching Python's `TranscriptNormalizer`.
#[derive(Debug, Clone, Default)]
pub struct TranscriptNormalizer {
    known_courses: Vec<String>,
}

impl TranscriptNormalizer {
    pub fn new(known_courses: Vec<String>) -> Self {
        Self { known_courses }
    }

    pub fn normalize_for_routing(&self, text: &str) -> String {
        normalize_for_routing(text)
    }

    pub fn build_stt_prompt(&self) -> String {
        build_stt_prompt(&self.known_courses)
    }
}
