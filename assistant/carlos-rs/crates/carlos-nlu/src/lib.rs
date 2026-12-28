//! Carlos NLU crate:
//! - `normalizer`: phonetic STT transcript normalizer & Whisper prompt builder
//! - `catalog`: dynamic `.desktop` + `aplicaciones.toml` and curated web site catalogs
//! - `rules`: deterministic `< 0.3 ms` Spanish intent classifier (10 families + compound intents)
//! - `onnx_nlu`: 100% native Rust Layer-2 semantic NLU via ONNX Runtime C API (`dlopen`)

pub mod catalog;
pub mod normalizer;
pub mod onnx_nlu;
pub mod rules;

pub use catalog::{
    DesktopAppEntry, DynamicDesktopCatalog, WebSiteCatalog, WebSiteEntry, get_desktop_catalog,
    get_web_catalog,
};
pub use normalizer::{TranscriptNormalizer, build_stt_prompt, normalize_for_routing};
pub use onnx_nlu::{INTENT_PROTOTYPES, OOD_LABEL, OnnxSemanticMatcher, passes_lexical_guard};
pub use rules::{
    classify, classify_with_config, load_catalog, normalize, parse_duration_minutes,
    parse_spanish_int,
};

#[cfg(test)]
mod tests {
    use super::*;
    use carlos_types::IntentResult;
    use serde::Deserialize;
    use std::fs;
    use std::path::Path;
    use std::time::Instant;

    const GOLDEN_CORPUS_PATH: &str = "/home/diego/.local/src/carlos-rs-fixtures/golden_corpus.json";

    #[derive(Debug, Deserialize)]
    struct GoldenCorpus {
        intenciones: Vec<IntentCase>,
        normalizer: Vec<NormalizerCase>,
    }

    #[derive(Debug, Deserialize)]
    struct IntentCase {
        input: String,
        expected: IntentResult,
    }

    #[derive(Debug, Deserialize)]
    struct NormalizerCase {
        input: String,
        expected: String,
    }

    fn load_golden() -> GoldenCorpus {
        let raw = fs::read_to_string(Path::new(GOLDEN_CORPUS_PATH))
            .expect("golden_corpus.json must be readable");
        serde_json::from_str(&raw).expect("golden_corpus.json must be valid JSON")
    }

    #[test]
    fn test_golden_normalizer_15_of_15() {
        let corpus = load_golden();
        assert_eq!(corpus.normalizer.len(), 15);
        for (i, case) in corpus.normalizer.iter().enumerate() {
            let got = normalize_for_routing(&case.input);
            assert_eq!(
                got, case.expected,
                "normalizer mismatch at case #{i} for input {:?}",
                case.input
            );
        }

        let prompt = build_stt_prompt(&["Compiladores", "Sistemas operativos", "Gmail"]);
        assert!(prompt.starts_with("Transcripción en español peruano."));
        assert!(prompt.contains("Compiladores"));
        assert!(prompt.contains("Sistemas operativos"));
        // "Gmail" is already in BASE_PROMPT_TERMS and must not be duplicated
        assert_eq!(prompt.matches("Gmail").count(), 1);
    }

    #[test]
    fn test_golden_intenciones_80_of_80_and_benchmark() {
        let corpus = load_golden();
        assert_eq!(corpus.intenciones.len(), 80);

        // Warm up regexes & catalog cache
        let _ = classify("siguiente pestaña");

        for (i, case) in corpus.intenciones.iter().enumerate() {
            let got = classify(&case.input);
            assert_eq!(
                got.estado, case.expected.estado,
                "estado mismatch at case #{i} ({:?}): got={got:?} expected={:?}",
                case.input, case.expected
            );
            assert_eq!(
                got.accion, case.expected.accion,
                "accion mismatch at case #{i} ({:?}): got={got:?} expected={:?}",
                case.input, case.expected
            );
            assert_eq!(
                got.argumento, case.expected.argumento,
                "argumento mismatch at case #{i} ({:?}): got={got:?} expected={:?}",
                case.input, case.expected
            );
            assert_eq!(
                got.pasos, case.expected.pasos,
                "pasos mismatch at case #{i} ({:?}): got={got:?} expected={:?}",
                case.input, case.expected
            );
        }

        // Benchmark: 20 iterations across all 80 utterances
        let iters = 20usize;
        let t0 = Instant::now();
        for _ in 0..iters {
            for case in &corpus.intenciones {
                let res = classify(&case.input);
                std::hint::black_box(res);
            }
        }
        let elapsed = t0.elapsed();
        let total_calls = (iters * corpus.intenciones.len()) as f64;
        let avg_ms = (elapsed.as_secs_f64() * 1000.0) / total_calls;
        eprintln!(
            "[carlos-nlu] rules::classify() benchmark: {:.4} ms/frase ({} llamadas en {:.2} ms)",
            avg_ms,
            iters * corpus.intenciones.len(),
            elapsed.as_secs_f64() * 1000.0
        );
        assert!(
            avg_ms < 0.3,
            "classify() average latency {avg_ms:.4} ms exceeded 0.3 ms budget"
        );
    }

    #[test]
    fn test_spanish_numbers_0_to_999_and_durations() {
        assert_eq!(parse_spanish_int("cero", false), Some(0));
        assert_eq!(parse_spanish_int("cuarenta y cinco", false), Some(45));
        assert_eq!(parse_spanish_int("ciento veinte", false), Some(120));
        assert_eq!(parse_spanish_int("doscientos treinta y cuatro", false), Some(234));
        assert_eq!(parse_spanish_int("novecientos noventa y nueve", false), Some(999));
        assert_eq!(parse_spanish_int("tercera", true), Some(3));

        assert_eq!(parse_duration_minutes("media hora"), Some(30));
        assert_eq!(parse_duration_minutes("hora y media"), Some(90));
        assert_eq!(parse_duration_minutes("un cuarto de hora"), Some(15));
        assert_eq!(parse_duration_minutes("10 minutos"), Some(10));
    }

    #[test]
    fn test_onnx_semantic_matcher_real() {
        let mut matcher = OnnxSemanticMatcher::default();
        assert!(
            matcher.is_available(),
            "ONNX model or libonnxruntime.so not found at {:?} / {:?}",
            matcher.model_dir,
            matcher.lib_path
        );

        let positives = [
            ("cámbiame a la pestaña de al lado", "tab_next"),
            ("pon el audio un poquito más fuerte", "volume_step"),
            ("está muy brillante la pantalla bájale", "brightness_step"),
            ("detén la canción un momento", "media_pause"),
        ];

        // Warm load
        matcher.ensure_loaded().expect("ONNX session must load");

        let t0 = Instant::now();
        for (phrase, expected_intent) in positives {
            let m = matcher
                .match_text(phrase)
                .expect("ONNX inference must succeed");
            let matched = m.unwrap_or_else(|| {
                panic!("Expected positive semantic match for {phrase:?}, got None")
            });
            assert_eq!(
                matched.intent, expected_intent,
                "Unexpected intent for {phrase:?}: {matched:?}"
            );
            eprintln!(
                "[carlos-nlu] ONNX positive {:?} -> {} (score={:.4})",
                phrase, matched.intent, matched.score
            );
        }
        let pos_ms = (t0.elapsed().as_secs_f64() * 1000.0) / (positives.len() as f64);
        eprintln!("[carlos-nlu] ONNX avg inference latency: {:.2} ms/frase", pos_ms);

        let negatives = [
            "explícame qué es un compilador",
            "no cierres esta pestaña",
            "cuéntame un chiste",
        ];
        for phrase in negatives {
            let m = matcher
                .match_text(phrase)
                .expect("ONNX negative check must succeed");
            assert!(
                m.is_none(),
                "Expected negative rejection for {phrase:?}, got {m:?}"
            );
        }

        // Verify unload() cleanly drops session
        matcher.unload();
        assert!(!matcher.is_loaded());
    }
}
