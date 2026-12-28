//! Capturador y compresor de pantalla bajo pedido sin ciclos (`screen_vision`).
//!
//! Captura la pantalla únicamente cuando el usuario lo solicita, redimensiona a <= 1280 px de ancho
//! y comprime a JPEG ligero para ahorrar 60–80 % de tokens de visión. Devuelve solo los bytes al
//! `Orchestrator` (nunca invoca a `exec-llm` directamente).
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::{CoreError, Result, ScreenCaptureBytes, ScreenCapturer};
use image::ImageFormat;
use image::imageops::FilterType;
use std::io::Cursor;
use std::process::Command;

/// Capturador bajo pedido que limita resolución para minimizar consumo de tokens de visión.
pub struct ScreenVisionCapturer {
    pub max_width: u32,
}

impl Default for ScreenVisionCapturer {
    fn default() -> Self {
        Self { max_width: 1280 }
    }
}

impl ScreenVisionCapturer {
    /// Redimensiona una imagen PNG/JPEG cruda a <= `max_width` y la comprime en JPEG ligero.
    pub fn compress_raw_image(&self, raw_bytes: &[u8]) -> Result<ScreenCaptureBytes> {
        let img = image::load_from_memory(raw_bytes)
            .map_err(|e| CoreError::Execution(format!("imagen de captura inválida: {e}")))?;

        let resized = if img.width() > self.max_width {
            let new_h = (u64::from(img.height()) * u64::from(self.max_width)
                / u64::from(img.width()).max(1)) as u32;
            img.resize(self.max_width, new_h.max(1), FilterType::Triangle)
        } else {
            img
        };

        let mut out = Cursor::new(Vec::new());
        resized
            .write_to(&mut out, ImageFormat::Jpeg)
            .map_err(|e| CoreError::Execution(format!("error comprimiendo captura JPEG: {e}")))?;

        Ok(ScreenCaptureBytes {
            mime_type: "image/jpeg".to_string(),
            bytes: out.into_inner(),
            width: resized.width(),
            height: resized.height(),
        })
    }
}

impl ScreenCapturer for ScreenVisionCapturer {
    fn capture_compressed(&self) -> Result<ScreenCaptureBytes> {
        #[cfg(target_os = "linux")]
        {
            // Usa `grim -` en Wayland (stdout PNG sin tocar disco)
            let out = Command::new("grim")
                .arg("-")
                .output()
                .map_err(|e| {
                    CoreError::Execution(format!(
                        "No se pudo capturar pantalla con grim (instala grim en Wayland): {e}"
                    ))
                })?;
            if !out.status.success() || out.stdout.is_empty() {
                return Err(CoreError::Execution(
                    "grim no devolvió bytes de pantalla".into(),
                ));
            }
            self.compress_raw_image(&out.stdout)
        }

        #[cfg(target_os = "windows")]
        {
            Err(CoreError::ExecutorUnavailable(
                "Activa captura DXGI/xcap para Windows en la fase de empaquetado Windows".into(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, RgbImage};

    #[test]
    fn test_compress_raw_image_scales_down_to_1280() {
        let big = DynamicImage::ImageRgb8(RgbImage::new(2560, 1440));
        let mut png_buf = Cursor::new(Vec::new());
        big.write_to(&mut png_buf, ImageFormat::Png).unwrap();

        let cap = ScreenVisionCapturer::default();
        let compressed = cap.compress_raw_image(png_buf.get_ref()).unwrap();
        assert_eq!(compressed.mime_type, "image/jpeg");
        assert_eq!(compressed.width, 1280);
        assert_eq!(compressed.height, 720);
        assert!(!compressed.bytes.is_empty());
    }
}
