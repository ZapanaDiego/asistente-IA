//! Ejecutores modulares de una sola responsabilidad (`assistant-executors`).
//!
//! Contiene `exec-llm` (Gemini Hydrogen Low / OpenRouter vía `ureq` + `keyring`), búsqueda y lectura
//! de archivos (`ignore`, `zip` + `quick-xml`), control de escritorio multiplataforma (Linux/Windows)
//! y captura de pantalla comprimida (`screen_vision`) sin dependencias circulares.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

pub mod desktop;
pub mod files;
pub mod llm;
pub mod screen_vision;

use assistant_core::ExecutorRegistry;
use std::path::PathBuf;
use std::sync::Arc;

/// Registra todos los ejecutores locales y el ejecutor LLM configurado en un `ExecutorRegistry`.
pub fn build_default_registry(llm_cfg: llm::LlmConfig, search_roots: Vec<PathBuf>) -> ExecutorRegistry {
    let mut reg = ExecutorRegistry::new();
    reg.register(Arc::new(llm::LlmExecutor::new(llm_cfg)));
    reg.register(Arc::new(desktop::DesktopAppsExecutor));
    reg.register(Arc::new(desktop::DesktopWmExecutor));
    reg.register(Arc::new(desktop::BrowserTabsExecutor));
    reg.register(Arc::new(files::FileSearchExecutor::new(search_roots)));
    reg.register(Arc::new(files::FileReadExecutor));
    reg.set_screen_capturer(Arc::new(screen_vision::ScreenVisionCapturer::default()));
    reg
}
