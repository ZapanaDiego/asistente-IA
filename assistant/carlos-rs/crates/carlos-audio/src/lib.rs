//! Fachada del subsistema de audio y voz de Carlos.
//!
//! Expone detección de actividad de voz (VAD), transcripción híbrida (STT) y máquina de estados de escucha por palabra de activación.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

pub mod listener;
pub mod stt;
pub mod vad;

#[cfg(test)]
mod tests {
    use super::*;

    fn make_wav(duration_sec: f64, amplitude: i16) -> Vec<u8> {
        let rate: u32 = 16_000;
        let n = (rate as f64 * duration_sec) as usize;
        let data_len = (n * 2) as u32;
        let riff_len = 36 + data_len;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&riff_len.to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for _ in 0..n {
            out.extend_from_slice(&amplitude.to_le_bytes());
        }
        out
    }

    #[test]
    fn test_wav_metrics_and_hybrid_strategy() {
        let short_clean = make_wav(1.5, 8_000);
        let m1 = stt::inspect_wav_metrics(&short_clean);
        assert!((m1.duration_sec - 1.5).abs() < 0.01);
        assert!(m1.peak_dbfs < -1.0);
        let s1 = stt::select_stt_strategy(&short_clean, None, true);
        assert!(s1.use_server);

        let clipped = make_wav(1.5, 32_700);
        let s2 = stt::select_stt_strategy(&clipped, None, true);
        if stt::default_small_model().is_file() {
            assert!(!s2.use_server);
            assert!(s2.anti_clip);
        }
    }

    #[test]
    fn test_spectral_vad_rejects_silence_and_detects_vocal_sine() {
        let mut seg = vad::VoiceSegmenter::new();
        let silence = vec![0u8; vad::BLOCK_BYTES];
        for _ in 0..50 {
            assert!(seg.feed(&silence).is_none());
        }

        // 500 Hz vocal-band sine wave for 400 ms (20 blocks) + 700 ms silence (35 blocks)
        let mut speech_block = vec![0u8; vad::BLOCK_BYTES];
        for i in 0..vad::BLOCK_SAMPLES {
            let t = (i as f32) / (vad::SAMPLE_RATE as f32);
            let s = ((2.0 * std::f32::consts::PI * 500.0 * t).sin() * 12_000.0) as i16;
            speech_block[i * 2..i * 2 + 2].copy_from_slice(&s.to_le_bytes());
        }
        let mut emitted = None;
        for _ in 0..20 {
            if let Some(u) = seg.feed(&speech_block) {
                emitted = Some(u);
            }
        }
        for _ in 0..35 {
            if let Some(u) = seg.feed(&silence) {
                emitted = Some(u);
            }
        }
        assert!(emitted.is_some());
    }

    #[test]
    fn test_wake_word_and_continuation() {
        assert_eq!(
            listener::extract_wake_command("Oye, Carlos, siguiente pestaña", false),
            listener::WakeAction::Command("siguiente pestana".into())
        );
        assert_eq!(
            listener::extract_wake_command("Oye, Carlos", false),
            listener::WakeAction::WakeOnly
        );
        assert_eq!(
            listener::extract_wake_command("pausa el video", true),
            listener::WakeAction::Command("pausa el video".into())
        );
        assert_eq!(
            listener::extract_wake_command("para", false),
            listener::WakeAction::Cancel
        );
    }
}
