//! Alias de compatibilidad hacia `AgendaStore`.
//!
//! Reexporta `AgendaStore` como `CalDb` para mantener compatibilidad con módulos previos tras eliminar SQLite.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

pub use crate::store::AgendaStore as CalDb;
