//! Normalizador fonético y limpiador de texto de dictado (`text_normalizer`).
//!
//! Corrige errores comunes del reconocimiento de voz en español usando reglas base y un diccionario
//! configurable (`diccionario_voz.json`) antes de pasar el texto al router determinista.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use std::collections::HashMap;

/// Normalizador ligero de transcripciones y texto libre.
#[derive(Debug, Clone)]
pub struct TextNormalizer {
    replacements: Vec<(String, String)>,
}

impl Default for TextNormalizer {
    fn default() -> Self {
        Self::with_custom(HashMap::new())
    }
}

impl TextNormalizer {
    /// Crea un normalizador combinando correcciones base en español y entradas personalizadas.
    #[must_use]
    pub fn with_custom(custom: HashMap<String, String>) -> Self {
        let mut pairs: Vec<(String, String)> = vec![
            ("clasrum".into(), "classroom".into()),
            ("clarum".into(), "classroom".into()),
            ("class run".into(), "classroom".into()),
            ("abresen".into(), "abre zen".into()),
            ("abrecen".into(), "abre zen".into()),
            ("montos extracurriculares".into(), "créditos extracurriculares".into()),
            ("punto md".into(), ".md".into()),
            ("punto emede".into(), ".md".into()),
        ];
        for (k, v) in custom {
            let clean_k = k.trim().to_lowercase();
            let clean_v = v.trim().to_string();
            if !clean_k.is_empty() && !clean_v.is_empty() {
                pairs.push((clean_k, clean_v));
            }
        }
        Self { replacements: pairs }
    }

    /// Limpia espacios sobrantes y aplica las sustituciones configuradas preservando legibilidad.
    #[must_use]
    pub fn normalize(&self, raw: &str) -> String {
        let mut out = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        for (needle, rep) in &self.replacements {
            let low = out.to_lowercase();
            if low.contains(needle) {
                out = replace_case_insensitive(&out, needle, rep);
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

fn replace_case_insensitive(text: &str, needle_lower: &str, replacement: &str) -> String {
    let lower = text.to_lowercase();
    if lower.len() != text.len() {
        // Fallback seguro si algún carácter Unicode cambia longitud de bytes al pasar a minúsculas.
        return lower.replace(needle_lower, replacement);
    }
    let mut result = String::with_capacity(text.len());
    let mut last = 0;
    for (idx, _) in lower.match_indices(needle_lower) {
        result.push_str(&text[last..idx]);
        result.push_str(replacement);
        last = idx + needle_lower.len();
    }
    result.push_str(&text[last..]);
    result
}

/// Convierte texto a forma ASCII minúscula sin tildes para comparaciones rápidas de reglas.
#[must_use]
pub fn fold_spanish(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            'á' | 'Á' => 'a',
            'é' | 'É' => 'e',
            'í' | 'Í' => 'i',
            'ó' | 'Ó' => 'o',
            'ú' | 'Ú' | 'ü' | 'Ü' => 'u',
            'ñ' | 'Ñ' => 'n',
            other => other.to_ascii_lowercase(),
        };
        out.push(mapped);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalizer_and_fold() {
        let norm = TextNormalizer::default();
        assert_eq!(norm.normalize("  revisa   clasrum  hoy "), "revisa classroom hoy");
        assert_eq!(fold_spanish("Pestaña Número 2"), "pestana numero 2");
    }
}
