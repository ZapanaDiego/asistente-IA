//! Fachada de IA, enrutamiento, streaming y herramientas seguras.
//!
//! Reúne el router de intenciones, streaming de frases hacia voz, filtro TTS, tareas en segundo plano y escritura segura verificada.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

pub mod gemini;
pub mod jobs;
pub mod router;
pub mod tools;
pub mod tts;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::fs;
    use std::path::Path;

    #[test]
    fn test_router_15_of_15_golden_corpus_parity() {
        let corpus_path = Path::new("/home/usuario/.local/src/carlos-rs-fixtures/golden_corpus.json");
        let raw = fs::read_to_string(corpus_path).expect("golden_corpus.json debe existir");
        let data: Value = serde_json::from_str(&raw).unwrap();
        let cases = data["router"].as_array().unwrap();
        assert_eq!(cases.len(), 15);

        let r = router::IntentRouter::default();
        for (idx, item) in cases.iter().enumerate() {
            let input = item["input"].as_str().unwrap();
            let exp = &item["expected"];
            let got = r.route(input);
            assert_eq!(
                got.route,
                exp["route"].as_str().unwrap(),
                "Case #{} route mismatch for input: {:?}",
                idx + 1,
                input
            );
            assert_eq!(
                got.should_background,
                exp["should_background"].as_bool().unwrap(),
                "Case #{} should_background mismatch",
                idx + 1
            );
            assert_eq!(
                got.target_course.to_lowercase(),
                exp["target_course"].as_str().unwrap().to_lowercase(),
                "Case #{} target_course mismatch",
                idx + 1
            );
        }
    }

    #[test]
    fn test_phrase_segmenter_abbreviations_decimals_code_and_tail() {
        let mut seg = gemini::PhraseSegmenter::new();
        let mut out = Vec::new();
        for chunk in [
            "El Dr. Pérez midió 3.14 metros, aprox. ",
            "en la pág. 2. ",
            "1. Primero revisa el código:\n",
            "```python\nx = 1.0\nprint(x)\n```\n",
            "Y listo sin punto final",
        ] {
            out.extend(seg.push(chunk));
        }
        if let Some(tail) = seg.finish() {
            out.push(tail);
        }
        assert_eq!(out[0], "El Dr. Pérez midió 3.14 metros, aprox. en la pág. 2.");
        assert!(out.iter().any(|p| p.contains("```python") && p.contains("print(x)")));
        assert_eq!(out.last().unwrap(), "Y listo sin punto final");
    }

    #[test]
    fn test_background_job_runner_drive_check_and_save_idempotent() {
        let dir = std::env::temp_dir().join(format!("carlos_ai_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let runner = jobs::BackgroundJobRunner::with_drive_checker(|| false);
        let rec = runner
            .start_job(&dir, "descarga ppts", "Compiladores", true, false)
            .unwrap();
        assert_eq!(rec.status, "failed");
        assert!(rec.error.contains("carlos-universidad autorizar"));

        let dst = dir.join("nota.md");
        let s1 = tools::save_idempotent(&dst, "contenido 1\n", false).unwrap();
        assert!(s1.written);
        let s2 = tools::save_idempotent(&dst, "contenido 1\n", false).unwrap();
        assert!(!s2.written);
        assert_eq!(s2.status, "idempotent");
        assert!(tools::save_idempotent(&dst, "otro\n", false).is_err());

        assert_eq!(
            tts::filter_text_for_speech("Hola **Diego**, mira [esto](https://example.com) ```code```"),
            "Hola Diego, mira esto"
        );
    }
}
