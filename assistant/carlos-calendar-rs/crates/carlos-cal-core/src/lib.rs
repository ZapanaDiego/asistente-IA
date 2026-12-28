//! Núcleo compartido de Carlos Agenda (`carlos-cal-core`).
//!
//! Provee almacén atómico JSON + espejo Markdown sin SQLite, modelos de dominio con colores/descripciones, zona UTC−5 fija y parser `.ics` opcional.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

pub mod config;
pub mod db;
pub mod error;
#[cfg(feature = "ics")]
pub mod ics;
pub mod models;
pub mod store;
pub mod time_lima;

pub use config::{
    CalendarConfig, default_config_path, default_data_dir, default_db_path, default_markdown_path,
    default_store_path, write_atomic,
};
#[cfg(feature = "config")]
pub use config::{
    has_gcal_ics_configured, load_config_from, load_default_config, save_gcal_ics_url,
};
pub use db::CalDb;
pub use error::{CalError, Result};
#[cfg(feature = "ics")]
pub use ics::{IcsEvent, parse_ics_events, stable_hash};
pub use models::{
    AgendaData, CalendarInfo, Event, MonthDay, MonthSummary, NewEvent, NewTask, ScheduleBlock,
    StudySession, Task, TaskStatus, TimerStatus,
};
pub use store::AgendaStore;
