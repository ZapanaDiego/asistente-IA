//! Filtro Markdown-a-voz y helper de síntesis TTS (Piper).
//!
//! Limpia enlaces, negritas y bloques de código del texto antes de enviarlo al sintetizador de voz local.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use regex::Regex;
use std::sync::OnceLock;

/// Clean Markdown formatting, URLs, and code fences for natural Spanish TTS playback.
pub fn filter_text_for_speech(raw: &str) -> String {
    static CODE_RE: OnceLock<Regex> = OnceLock::new();
    static URL_RE: OnceLock<Regex> = OnceLock::new();
    static MD_LINK_RE: OnceLock<Regex> = OnceLock::new();
    static MD_SYM_RE: OnceLock<Regex> = OnceLock::new();

    let code_re = CODE_RE.get_or_init(|| Regex::new(r"(?s)```.*?```").unwrap());
    let url_re = URL_RE.get_or_init(|| Regex::new(r"https?://\S+").unwrap());
    let link_re = MD_LINK_RE.get_or_init(|| Regex::new(r"\[([^\]]+)\]\([^)]+\)").unwrap());
    let sym_re = MD_SYM_RE.get_or_init(|| Regex::new(r"[*_`#>]+").unwrap());

    let s = code_re.replace_all(raw, " ");
    let s = link_re.replace_all(&s, "$1");
    let s = url_re.replace_all(&s, "");
    let s = sym_re.replace_all(&s, "");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn is_mute_test() -> bool {
    std::env::var("HABLAR_MUTE_TEST").ok().as_deref() == Some("1")
}
