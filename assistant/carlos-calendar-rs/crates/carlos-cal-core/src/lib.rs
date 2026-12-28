//! Núcleo compartido de **Carlos Agenda** (`carlos-cal-core`).
//!
//! 100% Rust puro sin SQLite:
//! - Almacén atómico JSON (`~/.local/share/carlos-calendar/agenda.json`) con bloqueo `flock`
//!   y espejo legible Markdown (`agenda.md`).
//! - Modelos de dominio con colores reales de Google Calendar (`color_hex`), nombre de calendario
//!   y descripciones completas.
//! - Helpers de zona horaria `America/Lima` y parseo de fechas/horas ISO y en español.
//! - Configuración atómica en `~/.config/carlos-calendar/sources.toml`.
//! - Parser iCalendar (RFC 5545) con expansión de `RRULE`, `EXDATE` y `RECURRENCE-ID`.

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
