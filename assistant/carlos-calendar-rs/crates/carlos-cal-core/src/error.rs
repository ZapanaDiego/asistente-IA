//! Tipos de error centralizados de `carlos-cal-core`.
//!
//! Define `CalError` y el alias `Result` con `thiserror` para propagar fallos de E/S, serialización y validación de forma explícita.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

use std::path::PathBuf;
use thiserror::Error;

/// Error unificado de todas las operaciones de Carlos Agenda.
#[derive(Debug, Error)]
pub enum CalError {
    /// Error de entrada/salida en el sistema de archivos.
    #[error("error de E/S en {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// Error genérico de E/S sin ruta específica.
    #[error("error de E/S: {0}")]
    IoPlain(#[from] std::io::Error),

    /// Error de parseo TOML.
    #[error("error leyendo configuración TOML: {0}")]
    Toml(#[from] toml::de::Error),

    /// Error de serialización/deserialización JSON.
    #[error("error JSON: {0}")]
    Json(#[from] serde_json::Error),

    /// Error de validación de argumentos o formatos de fecha/hora.
    #[error("{0}")]
    InvalidInput(String),

    /// Variable de entorno requerida faltante (por ejemplo, `HOME`).
    #[error("variable de entorno requerida no definida: {0}")]
    MissingEnv(&'static str),
}

/// Alias de resultado estándar para todo el workspace.
pub type Result<T> = std::result::Result<T, CalError>;
