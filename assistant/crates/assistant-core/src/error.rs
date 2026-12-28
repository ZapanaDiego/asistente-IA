//! Tipos de error centralizados para `assistant-core`.
//!
//! Usa `thiserror` para propagar fallos de seguridad, enrutamiento, protocolo y ejecutores sin pánicos.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use thiserror::Error;

/// Error principal del núcleo del asistente.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("acción bloqueada por seguridad: {0}")]
    SecurityDenied(String),

    #[error("se requiere confirmación explícita del usuario: {0}")]
    ConfirmationRequired(String),

    #[error("ejecutor no disponible: {0}")]
    ExecutorUnavailable(String),

    #[error("entrada inválida: {0}")]
    InvalidInput(String),

    #[error("error de protocolo IPC: {0}")]
    Protocol(String),

    #[error("error de ejecución: {0}")]
    Execution(String),
}

/// Alias de resultado estándar para `assistant-core`.
pub type Result<T> = std::result::Result<T, CoreError>;
