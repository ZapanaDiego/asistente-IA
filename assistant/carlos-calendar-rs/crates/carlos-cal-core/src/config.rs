//! Carga y persistencia atómica de `sources.toml`.
//!
//! Gestiona rutas XDG, escritura atómica (`.tmp` + `sync_all` + `rename` sin borrados destructivos) y configuración de fuentes/alertas.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

use crate::error::{CalError, Result};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Configuración cargada desde `sources.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarConfig {
    pub enable_carlos_md: bool,
    pub enable_classroom: bool,
    pub ics_urls: Vec<String>,
    pub alert_minutes_before: Vec<i32>,
    pub task_alert_hours_before: Vec<i32>,
}

impl Default for CalendarConfig {
    fn default() -> Self {
        Self {
            enable_carlos_md: true,
            enable_classroom: true,
            ics_urls: Vec::new(),
            alert_minutes_before: vec![60, 10],
            task_alert_hours_before: vec![24, 12, 2],
        }
    }
}

/// Directorio `$HOME`.
pub fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or(CalError::MissingEnv("HOME"))
}

/// Ruta por defecto de `~/.config/carlos-calendar/sources.toml`.
pub fn default_config_path() -> Result<PathBuf> {
    Ok(home_dir()?
        .join(".config")
        .join("carlos-calendar")
        .join("sources.toml"))
}

/// Directorio de datos `~/.local/share/carlos-calendar`.
pub fn default_data_dir() -> Result<PathBuf> {
    Ok(home_dir()?
        .join(".local")
        .join("share")
        .join("carlos-calendar"))
}

/// Ruta por defecto de `~/.local/share/carlos-calendar/agenda.json`.
pub fn default_store_path() -> Result<PathBuf> {
    Ok(default_data_dir()?.join("agenda.json"))
}

/// Ruta por defecto del resumen legible `~/.local/share/carlos-calendar/agenda.md`.
pub fn default_markdown_path() -> Result<PathBuf> {
    Ok(default_data_dir()?.join("agenda.md"))
}

/// Alias histórico compatible para la ruta de datos.
pub fn default_db_path() -> Result<PathBuf> {
    default_store_path()
}

/// Escribe un archivo de forma atómica usando `.tmp.<pid>` + `sync_all` + `rename`.
///
/// Cumple la política de `clippy.toml` (sin `remove_file` ni `set_len`).
pub fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| CalError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    let mut file = File::create(&tmp_path).map_err(|source| CalError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    file.write_all(content).map_err(|source| CalError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    file.sync_all().map_err(|source| CalError::Io {
        path: tmp_path.clone(),
        source,
    })?;
    drop(file);
    fs::rename(&tmp_path, path).map_err(|source| CalError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

/// Lee la configuración desde `path` (si no existe, devuelve valores por defecto).
#[cfg(feature = "config")]
#[must_use]
pub fn load_config_from(path: &Path) -> CalendarConfig {
    let mut cfg = CalendarConfig::default();
    let Ok(raw_text) = fs::read_to_string(path) else {
        return cfg;
    };
    let Ok(raw) = raw_text.parse::<toml::Table>() else {
        return cfg;
    };

    let apply_table = |tbl: &toml::Table, cfg: &mut CalendarConfig| {
        if let Some(v) = tbl.get("enable_carlos_md").and_then(toml::Value::as_bool) {
            cfg.enable_carlos_md = v;
        }
        if let Some(v) = tbl.get("enable_classroom").and_then(toml::Value::as_bool) {
            cfg.enable_classroom = v;
        }
        if let Some(arr) = tbl.get("ics_urls").and_then(toml::Value::as_array) {
            cfg.ics_urls = arr
                .iter()
                .filter_map(toml::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
        if let Some(arr) = tbl
            .get("alert_minutes_before")
            .and_then(toml::Value::as_array)
        {
            let mut vals: Vec<i32> = arr
                .iter()
                .filter_map(toml::Value::as_integer)
                .filter_map(|n| i32::try_from(n).ok())
                .collect();
            if !vals.is_empty() {
                vals.sort_unstable_by(|a, b| b.cmp(a));
                vals.dedup();
                cfg.alert_minutes_before = vals;
            }
        }
        if let Some(arr) = tbl
            .get("task_alert_hours_before")
            .and_then(toml::Value::as_array)
        {
            let mut vals: Vec<i32> = arr
                .iter()
                .filter_map(toml::Value::as_integer)
                .filter_map(|n| i32::try_from(n).ok())
                .collect();
            if !vals.is_empty() {
                vals.sort_unstable_by(|a, b| b.cmp(a));
                vals.dedup();
                cfg.task_alert_hours_before = vals;
            }
        }
    };

    for section in ["sources", "alerts"] {
        if let Some(sub) = raw.get(section).and_then(toml::Value::as_table) {
            apply_table(sub, &mut cfg);
        }
    }
    apply_table(&raw, &mut cfg);
    cfg
}

/// Lee la configuración desde la ruta por defecto.
#[cfg(feature = "config")]
#[must_use]
pub fn load_default_config() -> CalendarConfig {
    default_config_path()
        .map(|p| load_config_from(&p))
        .unwrap_or_default()
}

/// Indica si existe al menos una URL HTTP/HTTPS configurada en `ics_urls`.
#[cfg(feature = "config")]
#[must_use]
pub fn has_gcal_ics_configured() -> bool {
    load_default_config()
        .ics_urls
        .iter()
        .any(|u| u.starts_with("https://") || u.starts_with("http://"))
}

/// Valida y guarda una URL `.ics` en `sources.toml` (añadiéndola si ya existen otras).
#[cfg(feature = "config")]
pub fn save_gcal_ics_url(raw_url: &str) -> Result<()> {
    let url = raw_url.trim();
    if url.len() < 12 || (!url.starts_with("https://") && !url.starts_with("http://")) {
        return Err(CalError::InvalidInput(
            "La URL debe comenzar con https:// o http://".into(),
        ));
    }
    if url.contains('"') || url.contains('\n') || url.contains('\r') {
        return Err(CalError::InvalidInput(
            "La URL contiene caracteres no válidos.".into(),
        ));
    }

    let path = default_config_path()?;
    let mut cfg = load_config_from(&path);
    if !cfg.ics_urls.iter().any(|u| u == url) {
        cfg.ics_urls.push(url.to_string());
    }

    let urls_toml = cfg
        .ics_urls
        .iter()
        .map(|u| format!("\"{u}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let alert_mins = cfg
        .alert_minutes_before
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let task_hours = cfg
        .task_alert_hours_before
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(", ");

    let content = format!(
        "# Configuración de fuentes y alertas para Carlos Agenda (carlos-calendar)\n\
         enable_carlos_md = {}\n\
         enable_classroom = {}\n\
         ics_urls = [{urls_toml}]\n\
         alert_minutes_before = [{alert_mins}]\n\
         task_alert_hours_before = [{task_hours}]\n",
        cfg.enable_carlos_md, cfg.enable_classroom
    );

    write_atomic(&path, content.as_bytes())
}

#[cfg(all(test, feature = "config"))]
mod tests {
    use super::*;

    #[test]
    fn test_load_config_defaults() {
        let cfg = load_config_from(Path::new("/nonexistent/path/sources.toml"));
        assert!(cfg.enable_carlos_md);
        assert!(cfg.enable_classroom);
        assert!(cfg.ics_urls.is_empty());
        assert_eq!(cfg.alert_minutes_before, vec![60, 10]);
        assert_eq!(cfg.task_alert_hours_before, vec![24, 12, 2]);
    }
}
