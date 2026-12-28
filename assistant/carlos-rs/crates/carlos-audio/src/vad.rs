//! Detector espectral de actividad de voz (VAD).
//!
//! Analiza audio en tiempo real con `rustfft` sin asignaciones por trama para detectar inicio y fin de habla con bajo consumo de CPU.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::Arc;

pub const SAMPLE_RATE: usize = 16_000;
pub const BLOCK_SAMPLES: usize = 320; // 20 ms @ 16 kHz
pub const BLOCK_BYTES: usize = BLOCK_SAMPLES * 2; // 640 bytes s16le
pub const RING_BLOCKS: usize = 100; // 2.0 s = 64 KB
pub const PRE_ROLL_BLOCKS: usize = 10;
pub const MIN_SPEECH_BLOCKS: usize = 12;
pub const END_SILENCE_BLOCKS: usize = 30;
pub const MAX_CAPTURE_BLOCKS: usize = 600;

pub struct SpectralVad {
    fft: Arc<dyn Fft<f32>>,
    window: [f32; BLOCK_SAMPLES],
    vocal_mask: [bool; BLOCK_SAMPLES / 2 + 1],
    fft_buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    min_rms: f32,
    snr_factor: f32,
    min_vocal_ratio: f32,
    min_zcr: f32,
    max_zcr: f32,
    pub noise_rms: f32,
}

impl Default for SpectralVad {
    fn default() -> Self {
        Self::new()
    }
}

impl SpectralVad {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(BLOCK_SAMPLES);
        let scratch_len = fft.get_inplace_scratch_len();

        let mut window = [0.0f32; BLOCK_SAMPLES];
        for (i, w) in window.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * (i as f32) / ((BLOCK_SAMPLES - 1) as f32)).cos());
        }

        let mut vocal_mask = [false; BLOCK_SAMPLES / 2 + 1];
        let df = (SAMPLE_RATE as f32) / (BLOCK_SAMPLES as f32);
        for (bin, flag) in vocal_mask.iter_mut().enumerate() {
            let freq = (bin as f32) * df;
            *flag = (300.0..=3400.0).contains(&freq);
        }

        Self {
            fft,
            window,
            vocal_mask,
            fft_buf: vec![Complex::new(0.0, 0.0); BLOCK_SAMPLES],
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            min_rms: 0.015,
            snr_factor: 2.6,
            min_vocal_ratio: 0.45,
            min_zcr: 0.015,
            max_zcr: 0.35,
            noise_rms: 0.004,
        }
    }

    /// Classify one 20 ms (640-byte) s16le PCM block with zero heap allocations.
    pub fn is_speech(&mut self, pcm_block: &[u8]) -> bool {
        if pcm_block.len() < BLOCK_BYTES {
            return false;
        }
        let mut sum_sq = 0.0f32;
        let mut zcr_count = 0u32;
        let mut prev_pos = false;

        for (i, chunk) in pcm_block[..BLOCK_BYTES].chunks_exact(2).enumerate() {
            let s = (i16::from_le_bytes([chunk[0], chunk[1]]) as f32) / 32768.0;
            sum_sq += s * s;
            let pos = s >= 0.0;
            if i > 0 && pos != prev_pos {
                zcr_count += 1;
            }
            prev_pos = pos;
            self.fft_buf[i] = Complex::new(s * self.window[i], 0.0);
        }

        let rms = (sum_sq / (BLOCK_SAMPLES as f32)).sqrt();
        let threshold = self.min_rms.max(self.noise_rms * self.snr_factor);
        if rms < threshold {
            self.noise_rms = (self.noise_rms * 0.95 + rms * 0.05).min(0.05);
            return false;
        }

        let zcr = (zcr_count as f32) / ((BLOCK_SAMPLES - 1) as f32);
        if !(self.min_zcr..=self.max_zcr).contains(&zcr) {
            self.noise_rms = (self.noise_rms * 0.98 + rms * 0.02).min(0.05);
            return false;
        }

        self.fft.process_with_scratch(&mut self.fft_buf, &mut self.scratch);

        let mut total_energy = 1e-12f32;
        let mut vocal_energy = 0.0f32;
        for (bin, &is_vocal) in self.vocal_mask.iter().enumerate() {
            let e = self.fft_buf[bin].norm_sqr();
            total_energy += e;
            if is_vocal {
                vocal_energy += e;
            }
        }

        if (vocal_energy / total_energy) < self.min_vocal_ratio {
            self.noise_rms = (self.noise_rms * 0.98 + rms * 0.02).min(0.05);
            return false;
        }
        true
    }
}

pub struct VoiceSegmenter {
    pub vad: SpectralVad,
    ring: VecDeque<[u8; BLOCK_BYTES]>,
    voiced_window: VecDeque<u8>,
    silence_run: usize,
    capturing: bool,
    captured: Vec<u8>,
}

impl Default for VoiceSegmenter {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceSegmenter {
    pub fn new() -> Self {
        Self {
            vad: SpectralVad::new(),
            ring: VecDeque::with_capacity(RING_BLOCKS),
            voiced_window: VecDeque::with_capacity(35),
            silence_run: 0,
            capturing: false,
            captured: Vec::new(),
        }
    }

    pub fn is_capturing(&self) -> bool {
        self.capturing
    }

    pub fn reset(&mut self) {
        self.ring.clear();
        self.voiced_window.clear();
        self.silence_run = 0;
        self.capturing = false;
        self.captured.clear();
    }

    pub fn feed(&mut self, pcm_block: &[u8]) -> Option<Vec<u8>> {
        if pcm_block.len() < BLOCK_BYTES {
            return None;
        }
        let mut fixed = [0u8; BLOCK_BYTES];
        fixed.copy_from_slice(&pcm_block[..BLOCK_BYTES]);
        if self.ring.len() == RING_BLOCKS {
            self.ring.pop_front();
        }
        self.ring.push_back(fixed);

        let voiced = self.vad.is_speech(&fixed);
        if !self.capturing {
            if self.voiced_window.len() == 35 {
                self.voiced_window.pop_front();
            }
            self.voiced_window.push_back(u8::from(voiced));
            let sum: usize = self.voiced_window.iter().map(|&b| b as usize).sum();
            if sum >= MIN_SPEECH_BLOCKS {
                self.capturing = true;
                self.silence_run = 0;
                self.captured.clear();
                let pre_count = (self.voiced_window.len() + PRE_ROLL_BLOCKS).min(self.ring.len());
                let start = self.ring.len() - pre_count;
                for blk in self.ring.iter().skip(start) {
                    self.captured.extend_from_slice(blk);
                }
                self.voiced_window.clear();
            }
            return None;
        }

        self.captured.extend_from_slice(&fixed);
        if voiced {
            self.silence_run = 0;
        } else {
            self.silence_run += 1;
        }

        if self.silence_run >= END_SILENCE_BLOCKS
            || (self.captured.len() / BLOCK_BYTES) >= MAX_CAPTURE_BLOCKS
        {
            let out = std::mem::take(&mut self.captured);
            self.capturing = false;
            self.voiced_window.clear();
            self.silence_run = 0;
            return Some(out);
        }
        None
    }
}
