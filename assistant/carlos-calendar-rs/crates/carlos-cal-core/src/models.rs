//! Modelos serializables de Carlos Agenda.
//!
//! Define `AgendaData`, `CalendarInfo`, `Event`, `ScheduleBlock`, `Task`, `StudySession`, `TimerStatus` y resúmenes mensuales.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

use serde::{Deserialize, Serialize};

/// Metadatos de un calendario sincronizado desde Google Calendar (solo lectura).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarInfo {
    pub id: String,
    pub name: String,
    pub color_hex: String,
    #[serde(default)]
    pub primary: bool,
}

/// Evento o bloque horario sincronizado (Google Calendar, ICS, Markdown o local).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub id: i64,
    pub external_id: Option<String>,
    pub source: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub start_ts: i64,
    pub end_ts: Option<i64>,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default = "default_general")]
    pub category: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub calendar_name: String,
    #[serde(default)]
    pub color_hex: Option<String>,
    #[serde(default)]
    pub is_schedule: bool,
    #[serde(default)]
    pub notified_mask: i32,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_general() -> String {
    "general".to_string()
}

/// Parámetros para insertar o actualizar un evento/bloque horario.
#[derive(Debug, Clone)]
pub struct NewEvent<'a> {
    pub external_id: Option<&'a str>,
    pub source: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub start_ts: i64,
    pub end_ts: Option<i64>,
    pub all_day: bool,
    pub category: &'a str,
    pub location: &'a str,
    pub calendar_name: &'a str,
    pub color_hex: Option<&'a str>,
    pub is_schedule: bool,
}

/// Bloque recurrente del horario semanal local (`1=Lun .. 7=Dom`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleBlock {
    pub id: i64,
    pub weekday: i32,
    pub start_min: i32,
    pub end_min: i32,
    pub title: String,
    #[serde(default)]
    pub location: String,
    #[serde(default = "default_clase")]
    pub category: String,
}

fn default_clase() -> String {
    "clase".to_string()
}

/// Estado válido de una tarea.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Pending,
    Done,
}

impl TaskStatus {
    /// Representación textual persistida.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
        }
    }

    /// Parsea `"pending"` o `"done"`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

/// Tarea, entrega de Classroom o anuncio pendiente/completado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: i64,
    pub external_id: Option<String>,
    pub source: String,
    pub title: String,
    #[serde(default)]
    pub course: String,
    pub due_ts: Option<i64>,
    #[serde(default = "default_pending")]
    pub status: String,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "default_tarea")]
    pub item_type: String,
    #[serde(default = "default_tu")]
    pub author: String,
    #[serde(default)]
    pub notified_mask: i32,
    #[serde(default)]
    pub updated_at: i64,
}

fn default_pending() -> String {
    "pending".to_string()
}

const fn default_priority() -> i32 {
    1
}

fn default_tarea() -> String {
    "tarea".to_string()
}

fn default_tu() -> String {
    "Tú".to_string()
}

impl Task {
    /// Indica si la tarea corresponde a un anuncio de Classroom.
    #[must_use]
    pub fn is_announcement(&self) -> bool {
        self.item_type == "anuncio"
    }

    /// Indica si la tarea está completada.
    #[must_use]
    pub fn is_done(&self) -> bool {
        self.status == "done" || self.status == "completed"
    }
}

/// Parámetros para insertar o actualizar una tarea.
#[derive(Debug, Clone)]
pub struct NewTask<'a> {
    pub external_id: Option<&'a str>,
    pub source: &'a str,
    pub title: &'a str,
    pub course: &'a str,
    pub due_ts: Option<i64>,
    pub status: TaskStatus,
    pub priority: i32,
    pub notes: &'a str,
    pub item_type: &'a str,
    pub author: &'a str,
    pub preserve_done: bool,
}

/// Sesión de estudio registrada por el temporizador local.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StudySession {
    pub id: i64,
    pub label: String,
    pub start_ts: i64,
    pub end_ts: Option<i64>,
    #[serde(default)]
    pub duration_sec: i64,
}

/// Estado agregado del temporizador de estudio (activo, hoy y semana actual).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimerStatus {
    pub active: bool,
    pub current: Option<StudySession>,
    pub elapsed_sec: i64,
    pub today_sec: i64,
    pub week_sec: i64,
}

/// Conteo de eventos, bloques horarios y tareas para un día específico del mes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonthDay {
    pub day: u32,
    pub event_count: u32,
    pub task_count: u32,
    pub schedule_count: u32,
}

/// Resumen mensual (indexado `1..=days_in_month` vía `days[day as usize]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthSummary {
    pub year: i32,
    pub month: u32,
    pub days_in_month: u32,
    pub days: [MonthDay; 32],
}

/// Estructura raíz persistida en `~/.local/share/carlos-calendar/agenda.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgendaData {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub calendar_api_connected: bool,
    #[serde(default)]
    pub calendars: Vec<CalendarInfo>,
    #[serde(default = "default_next_id")]
    pub next_id: i64,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub weekly_schedule: Vec<ScheduleBlock>,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default)]
    pub study_sessions: Vec<StudySession>,
}

const fn default_version() -> u32 {
    2
}

const fn default_next_id() -> i64 {
    1
}

impl Default for AgendaData {
    fn default() -> Self {
        Self {
            version: 2,
            updated_at: 0,
            calendar_api_connected: false,
            calendars: Vec::new(),
            next_id: 1,
            events: Vec::new(),
            weekly_schedule: Vec::new(),
            tasks: Vec::new(),
            study_sessions: Vec::new(),
        }
    }
}
