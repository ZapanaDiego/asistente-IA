//! Ejecutores deterministas de acciones locales de escritorio.
//!
//! Ejecuta órdenes directas (abrir apps/URLs, enfocar ventanas, volumen, workspaces) revalidando el foco activo para evitar acciones erróneas.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use crate::hypr::{
    hypr_dispatch, hypr_eval, hypr_exec_detached, hypr_json, is_dry_dispatch, record_dry_dispatch,
    validate_address,
};
use crate::tabs;
use carlos_types::{fold_text, now_lima, ActionResult, IntentResult, IntentStep};
use chrono::{Datelike, Timelike};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};

pub const SHORTCUT_PROFILES: &[&str] = &["browser", "kitty", "vscode", "nemo"];
pub const KITTY_FORBIDDEN_ACTIONS: &[&str] = &["tab_close", "nav_back", "nav_forward", "reload"];
pub const SHORTCUT_ACTIONS: &[&str] = &[
    "tab_next",
    "tab_previous",
    "tab_prev",
    "tab_new",
    "tab_close",
    "tab_reopen",
    "tab_first",
    "tab_last",
    "tab_index",
    "nav_back",
    "nav_forward",
    "reload",
    "find",
    "zoom_in",
    "zoom_out",
    "zoom_reset",
    "scroll_edge",
    "scroll_top",
    "scroll_bottom",
];

pub const ALLOWED_MODS: &[&str] = &["", "CTRL", "ALT", "SHIFT", "CTRL SHIFT", "CTRL ALT"];
pub const ALLOWED_SHORTCUT_KEYS: &[&str] = &[
    "Tab",
    "t",
    "w",
    "n",
    "r",
    "f",
    "0",
    "1",
    "2",
    "3",
    "4",
    "5",
    "6",
    "7",
    "8",
    "9",
    "Left",
    "Right",
    "Page_Up",
    "Page_Down",
    "Home",
    "End",
    "F5",
    "plus",
    "minus",
    "equal",
    "BackSpace",
    "KP_0",
];

/// Minimum brightness percentage floor (`>= 5%`) enforced to prevent accidental screen blackout.
pub const BRIGHTNESS_MIN_PCT: i64 = 5;

const DIAS_ES: [&str; 7] = [
    "lunes",
    "martes",
    "miércoles",
    "jueves",
    "viernes",
    "sábado",
    "domingo",
];

const MESES_ES: [&str; 13] = [
    "",
    "enero",
    "febrero",
    "marzo",
    "abril",
    "mayo",
    "junio",
    "julio",
    "agosto",
    "septiembre",
    "octubre",
    "noviembre",
    "diciembre",
];

fn action_res(
    estado: &str,
    mensaje_voz: impl Into<String>,
    cerrar_notice: bool,
    detalle_log: impl Into<String>,
) -> ActionResult {
    ActionResult {
        estado: estado.to_string(),
        mensaje_voz: mensaje_voz.into(),
        cerrar_notice,
        delegate_prompt: String::new(),
        delegate_route: String::new(),
        detalle_log: detalle_log.into(),
        notice_dismissed: false,
    }
}

fn aclarar_res(mensaje_voz: impl Into<String>, detalle_log: impl Into<String>) -> ActionResult {
    action_res("aclarar", mensaje_voz, true, detalle_log)
}

// ---------------------------------------------------------------------------
// Application & Folder Catalog (`aplicaciones.toml` + `DynamicAppResolver`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEntry {
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub new_window_command: Vec<String>,
    #[serde(default)]
    pub classes: Vec<String>,
    #[serde(default)]
    pub shortcuts: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FolderSpec {
    Path(String),
    Table {
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        xdg: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppsConfig {
    #[serde(default)]
    pub apps: BTreeMap<String, AppEntry>,
    #[serde(default)]
    pub folders: BTreeMap<String, FolderSpec>,
    #[serde(default)]
    pub folder_aliases: BTreeMap<String, Vec<String>>,
}

/// Trait/callback for resolving dynamically discovered `.desktop` applications (supplied by `carlos-nlu` or runtime).
pub trait DynamicAppResolver: Send + Sync {
    fn resolve_app(&self, name: &str) -> Option<(String, AppEntry)>;
}

impl<F> DynamicAppResolver for F
where
    F: Fn(&str) -> Option<(String, AppEntry)> + Send + Sync,
{
    fn resolve_app(&self, name: &str) -> Option<(String, AppEntry)> {
        (self)(name)
    }
}

/// Trait/callback for queried Hyprland state (real IPC by default; overridable in unit tests for focus-race testing).
pub trait HyprBackend: Send + Sync {
    fn active_window(&self) -> Result<Map<String, Value>, String>;
    fn clients(&self) -> Result<Vec<Value>, String>;
    fn active_workspace(&self) -> Result<Map<String, Value>, String>;
}

pub struct RealHyprBackend;

impl HyprBackend for RealHyprBackend {
    fn active_window(&self) -> Result<Map<String, Value>, String> {
        active_window()
    }

    fn clients(&self) -> Result<Vec<Value>, String> {
        match hypr_json("clients")? {
            Value::Array(arr) => Ok(arr),
            _ => Ok(Vec::new()),
        }
    }

    fn active_workspace(&self) -> Result<Map<String, Value>, String> {
        match hypr_json("activeworkspace")? {
            Value::Object(obj) => Ok(obj),
            _ => Err("No pude consultar el escritorio activo.".to_string()),
        }
    }
}

/// Trait/callback for MPRIS player listing & capabilities (real `playerctl` + `gdbus` by default; mockable in tests).
pub trait MediaBackend: Send + Sync {
    fn list_players(&self) -> Vec<String>;
    fn player_status_and_caps(&self, player: &str) -> (String, HashMap<String, bool>);
}

pub struct RealMediaBackend;

impl MediaBackend for RealMediaBackend {
    fn list_players(&self) -> Vec<String> {
        list_players_cmd()
    }

    fn player_status_and_caps(&self, player: &str) -> (String, HashMap<String, bool>) {
        player_status_and_caps_cmd(player)
    }
}

/// Optional callback for delegating `agenda_*`, `tasks_*`, `reminder_*`, and `focus_*` steps to `carlos-storage`.
pub type StorageStepHandler =
    Arc<dyn Fn(&str, &Map<String, Value>) -> Option<ActionResult> + Send + Sync>;

pub fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/home/usuario"))
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        home_dir()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home_dir().join(rest)
    } else {
        PathBuf::from(raw)
    }
}

/// Load `~/.config/carlos/aplicaciones.toml` (or `$CARLOS_APPS_CONFIG`) with safe empty defaults if missing.
pub fn load_config(path: Option<&Path>) -> AppsConfig {
    let cfg_path = match path {
        Some(p) => p.to_path_buf(),
        None => std::env::var("CARLOS_APPS_CONFIG")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(|s| expand_tilde(s.trim()))
            .unwrap_or_else(|| home_dir().join(".config/carlos/aplicaciones.toml")),
    };
    if !cfg_path.is_file() {
        return AppsConfig::default();
    }
    let Ok(raw) = fs::read_to_string(&cfg_path) else {
        return AppsConfig::default();
    };
    toml::from_str::<AppsConfig>(&raw).unwrap_or_default()
}

/// Fetch and validate the currently focused Hyprland window (`address` must match `0x...`).
pub fn active_window() -> Result<Map<String, Value>, String> {
    let val = hypr_json("activewindow")?;
    let Some(obj) = val.as_object() else {
        return Err("No encontré una ventana activa.".to_string());
    };
    let addr = obj.get("address").and_then(Value::as_str).unwrap_or("");
    validate_address(addr)?;
    Ok(obj.clone())
}

pub fn run_cmd(argv: &[String], check: bool) -> Result<(i32, String, String), String> {
    if argv.is_empty() {
        return Err("Comando vacío.".to_string());
    }
    let out = Command::new(&argv[0]).args(&argv[1..]).output().map_err(|_| {
        let bin = Path::new(&argv[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&argv[0]);
        format!("No pude ejecutar {bin}.")
    })?;
    let code = out.status.code().unwrap_or(-1);
    if check && code != 0 {
        let bin = Path::new(&argv[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&argv[0]);
        return Err(format!("No pude ejecutar {bin}."));
    }
    Ok((
        code,
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

pub fn run_mutating_cmd(kind: &str, argv: &[String]) -> Result<String, String> {
    let joined = argv.join(" ");
    if is_dry_dispatch() {
        record_dry_dispatch(kind, json!({ "argv": argv }));
        return Ok(format!("dry:{kind}:{joined}"));
    }
    run_cmd(argv, true)?;
    Ok(format!("ok:{kind}:{joined}"))
}

// ---------------------------------------------------------------------------
// Helper extractors on `serde_json::Map<String, Value>`
// ---------------------------------------------------------------------------

fn param_str(params: &Map<String, Value>, keys: &[&str]) -> String {
    for &k in keys {
        if let Some(v) = params.get(k) {
            match v {
                Value::String(s) if !s.is_empty() => return s.clone(),
                Value::Number(n) => return n.to_string(),
                _ => {}
            }
        }
    }
    String::new()
}

fn param_i64(params: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    for &k in keys {
        let Some(v) = params.get(k) else { continue };
        match v {
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    return Some(i);
                }
                if let Some(f) = n.as_f64() {
                    return Some(f as i64);
                }
            }
            Value::String(s) => {
                if let Ok(i) = s.trim().parse::<i64>() {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn param_str_vec(params: &Map<String, Value>, key: &str) -> Vec<String> {
    params
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Shortcut profiles & double focus revalidation
// ---------------------------------------------------------------------------

fn default_class_profiles() -> HashMap<String, String> {
    let pairs = [
        ("zen", "browser"),
        ("zen-browser", "browser"),
        ("zen-alpha", "browser"),
        ("zen-beta", "browser"),
        ("app.zen_browser.zen", "browser"),
        ("firefox", "browser"),
        ("org.mozilla.firefox", "browser"),
        ("firefox-esr", "browser"),
        ("brave-browser", "browser"),
        ("brave", "browser"),
        ("chromium", "browser"),
        ("google-chrome", "browser"),
        ("librewolf", "browser"),
        ("kitty", "kitty"),
        ("code", "vscode"),
        ("command-code", "vscode"),
        ("visual-studio-code", "vscode"),
        ("code-oss", "vscode"),
        ("vscodium", "vscode"),
        ("nemo", "nemo"),
    ];
    pairs
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub fn class_profile_map(config: &AppsConfig) -> HashMap<String, String> {
    let mut mapping = default_class_profiles();
    for (app_key, app_cfg) in &config.apps {
        let profile = match &app_cfg.shortcuts {
            None if SHORTCUT_PROFILES.contains(&app_key.as_str()) => app_key.clone(),
            Some(s) => s.trim().to_lowercase(),
            None => "none".to_string(),
        };
        for cls in &app_cfg.classes {
            let cls_norm = cls.to_lowercase();
            if SHORTCUT_PROFILES.contains(&profile.as_str()) {
                mapping.insert(cls_norm, profile.clone());
            } else {
                mapping.remove(&cls_norm);
            }
        }
    }
    mapping
}

fn shortcut_table_lookup(profile: &str, action: &str) -> Option<(&'static str, &'static str)> {
    match (profile, action) {
        // browser
        ("browser", "tab_next") => Some(("CTRL", "Tab")),
        ("browser", "tab_previous") => Some(("CTRL SHIFT", "Tab")),
        ("browser", "tab_new") => Some(("CTRL", "t")),
        ("browser", "tab_close") => Some(("CTRL", "w")),
        ("browser", "tab_reopen") => Some(("CTRL SHIFT", "t")),
        ("browser", "tab_first") => Some(("CTRL", "1")),
        ("browser", "tab_last") => Some(("CTRL", "9")),
        ("browser", "nav_back") => Some(("ALT", "Left")),
        ("browser", "nav_forward") => Some(("ALT", "Right")),
        ("browser", "reload") => Some(("CTRL", "r")),
        ("browser", "find") => Some(("CTRL", "f")),
        ("browser", "zoom_in") => Some(("CTRL", "plus")),
        ("browser", "zoom_out") => Some(("CTRL", "minus")),
        ("browser", "zoom_reset") => Some(("CTRL", "0")),
        // kitty
        ("kitty", "tab_next") => Some(("CTRL SHIFT", "Right")),
        ("kitty", "tab_previous") => Some(("CTRL SHIFT", "Left")),
        ("kitty", "tab_new") => Some(("CTRL SHIFT", "t")),
        ("kitty", "find") => Some(("CTRL SHIFT", "f")),
        ("kitty", "zoom_in") => Some(("CTRL SHIFT", "equal")),
        ("kitty", "zoom_out") => Some(("CTRL SHIFT", "minus")),
        ("kitty", "zoom_reset") => Some(("CTRL SHIFT", "BackSpace")),
        // vscode
        ("vscode", "tab_next") => Some(("CTRL", "Page_Down")),
        ("vscode", "tab_previous") => Some(("CTRL", "Page_Up")),
        ("vscode", "tab_new") => Some(("CTRL", "n")),
        ("vscode", "tab_close") => Some(("CTRL", "w")),
        ("vscode", "tab_reopen") => Some(("CTRL SHIFT", "t")),
        ("vscode", "tab_first") => Some(("ALT", "1")),
        ("vscode", "nav_back") => Some(("CTRL ALT", "minus")),
        ("vscode", "nav_forward") => Some(("CTRL SHIFT", "minus")),
        ("vscode", "find") => Some(("CTRL", "f")),
        ("vscode", "zoom_in") => Some(("CTRL", "plus")),
        ("vscode", "zoom_out") => Some(("CTRL", "minus")),
        ("vscode", "zoom_reset") => Some(("CTRL", "KP_0")),
        // nemo
        ("nemo", "tab_next") => Some(("CTRL", "Page_Down")),
        ("nemo", "tab_previous") => Some(("CTRL", "Page_Up")),
        ("nemo", "tab_new") => Some(("CTRL", "t")),
        ("nemo", "tab_close") => Some(("CTRL", "w")),
        ("nemo", "tab_first") => Some(("ALT", "1")),
        ("nemo", "nav_back") => Some(("ALT", "Left")),
        ("nemo", "nav_forward") => Some(("ALT", "Right")),
        ("nemo", "reload") => Some(("", "F5")),
        ("nemo", "find") => Some(("CTRL", "f")),
        ("nemo", "zoom_in") => Some(("CTRL", "plus")),
        ("nemo", "zoom_out") => Some(("CTRL", "minus")),
        ("nemo", "zoom_reset") => Some(("CTRL", "0")),
        _ => None,
    }
}

pub fn resolve_shortcut(
    profile: &str,
    action: &str,
    params: &Map<String, Value>,
) -> Result<(String, String), ActionResult> {
    let mut effective_params = params.clone();
    let mut canon = if action == "tab_prev" {
        "tab_previous"
    } else {
        action
    };
    if canon == "scroll_top" {
        canon = "scroll_edge";
        effective_params.insert("edge".to_string(), Value::String("Home".to_string()));
    } else if canon == "scroll_bottom" {
        canon = "scroll_edge";
        effective_params.insert("edge".to_string(), Value::String("End".to_string()));
    }

    if profile == "kitty" && KITTY_FORBIDDEN_ACTIONS.contains(&canon) {
        return Err(aclarar_res(
            "Por seguridad no cierro ni recargo pestañas de terminal con atajos.",
            format!("shortcut_blocked:kitty:{canon}"),
        ));
    }

    if canon == "tab_index" {
        let Some(idx) = param_i64(&effective_params, &["index", "n", "tab", "target"]) else {
            return Err(aclarar_res(
                "Indica un número de pestaña del 1 al 8.",
                "",
            ));
        };
        if profile == "browser" {
            if idx == 9 {
                return Ok(("CTRL".to_string(), "9".to_string()));
            }
            if (1..=8).contains(&idx) {
                return Ok(("CTRL".to_string(), idx.to_string()));
            }
            return Err(aclarar_res("Indica una pestaña entre la 1 y la 8.", ""));
        }
        if matches!(profile, "vscode" | "nemo") {
            if (1..=8).contains(&idx) {
                return Ok(("ALT".to_string(), idx.to_string()));
            }
            return Err(aclarar_res("Indica una pestaña entre la 1 y la 8.", ""));
        }
        return Err(aclarar_res(
            "Esa acción de pestaña no está habilitada en la ventana actual.",
            format!("shortcut_unmapped:{profile}:tab_index"),
        ));
    }

    if canon == "scroll_edge" {
        if profile != "browser" {
            return Err(aclarar_res(
                "Esa acción de pestaña no está habilitada en la ventana actual.",
                format!("shortcut_unmapped:{profile}:scroll_edge"),
            ));
        }
        let raw_edge = param_str(
            &effective_params,
            &["edge", "direction", "key", "target"],
        )
        .trim()
        .to_lowercase();
        if matches!(
            raw_edge.as_str(),
            "home" | "top" | "start" | "inicio" | "principio" | "arriba" | "up"
        ) {
            return Ok((String::new(), "Home".to_string()));
        }
        if matches!(
            raw_edge.as_str(),
            "end" | "bottom" | "finish" | "final" | "fin" | "abajo" | "down"
        ) {
            return Ok((String::new(), "End".to_string()));
        }
        return Err(aclarar_res(
            "Indica si quieres ir al inicio o al final de la página.",
            "",
        ));
    }

    match shortcut_table_lookup(profile, canon) {
        Some((mods, key)) => Ok((mods.to_string(), key.to_string())),
        None => Err(aclarar_res(
            "Esa acción de pestaña no está habilitada en la ventana actual.",
            format!("shortcut_unmapped:{profile}:{canon}"),
        )),
    }
}

fn win_class_of(win: &Map<String, Value>) -> String {
    win.get("class")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| win.get("initialClass").and_then(Value::as_str))
        .unwrap_or("")
        .to_lowercase()
}

pub fn handle_shortcut_with(
    action: &str,
    params: &Map<String, Value>,
    config: &AppsConfig,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    let Ok(win1) = backend.active_window() else {
        return Ok(aclarar_res(
            "No hay una ventana activa donde aplicar ese atajo.",
            "shortcut:no_active_window",
        ));
    };

    let win_class = win_class_of(&win1);
    let profile_map = class_profile_map(config);
    let Some(profile) = profile_map
        .get(&win_class)
        .filter(|p| SHORTCUT_PROFILES.contains(&p.as_str()))
    else {
        let cls_log = if win_class.is_empty() {
            "unknown"
        } else {
            &win_class
        };
        return Ok(aclarar_res(
            "Esa acción de pestaña no está habilitada en la ventana actual.",
            format!("shortcut_blocked_class:{cls_log}:{action}"),
        ));
    };

    let (mods, key) = match resolve_shortcut(profile, action, params) {
        Ok(pair) => pair,
        Err(res) => return Ok(res),
    };

    if !ALLOWED_MODS.contains(&mods.as_str()) || !ALLOWED_SHORTCUT_KEYS.contains(&key.as_str()) {
        return Err("Combinación de atajo fuera de la lista blanca.".to_string());
    }

    let raw_addr = win1.get("address").and_then(Value::as_str).unwrap_or("");
    let address = validate_address(raw_addr)?.to_string();

    let Ok(win2) = backend.active_window() else {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            "shortcut_race:lost_active_window",
        ));
    };
    let win2_addr = win2.get("address").and_then(Value::as_str).unwrap_or("");
    let win2_class = win_class_of(&win2);
    if win2_addr != address || win2_class != win_class {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            format!("shortcut_race:{address}->{win2_addr}"),
        ));
    }

    let lua_expr = format!(
        "hl.dispatch(hl.dsp.send_shortcut({{window = \"address:{address}\", mods = \"{mods}\", key = \"{key}\"}}))"
    );
    hypr_eval(&lua_expr)?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("shortcut:{profile}:{action}:{address}:{mods}+{key}"),
    ))
}

pub fn handle_shortcut(
    action: &str,
    params: &Map<String, Value>,
    config: &AppsConfig,
) -> Result<ActionResult, String> {
    handle_shortcut_with(action, params, config, &RealHyprBackend)
}

// ---------------------------------------------------------------------------
// App focus, app open, folder open, web open & web search
// ---------------------------------------------------------------------------

fn default_new_window_command(app_key: &str) -> Option<Vec<String>> {
    let args: &[&str] = match app_key {
        "zen" => &["zen-browser", "--new-window"],
        "firefox" => &["firefox", "--new-window"],
        "brave" => &["brave", "--new-window"],
        "kitty" => &["kitty"],
        "nemo" => &["nemo"],
        "vscode" => &["code", "--new-window"],
        "steam" => &["steam"],
        _ => return None,
    };
    Some(args.iter().map(|s| (*s).to_string()).collect())
}

fn short_title(raw: &str, max_len: usize) -> String {
    let mut clean = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((head, _)) = clean.split_once(" — ") {
        clean = head.to_string();
    } else if clean.chars().count() > max_len {
        if let Some((head, _)) = clean.split_once(" - ") {
            clean = head.to_string();
        }
    }
    let count = clean.chars().count();
    if count > max_len {
        let prefix: String = clean.chars().take(max_len).collect();
        format!("{}…", prefix.trim_end())
    } else {
        clean
    }
}

pub fn find_app_entry(
    params: &Map<String, Value>,
    config: &AppsConfig,
    resolver: Option<&dyn DynamicAppResolver>,
) -> Option<(String, AppEntry)> {
    let raw_name = param_str(params, &["app", "app_id", "target", "name"])
        .trim()
        .to_string();
    let needle = raw_name.to_lowercase();
    let needle_folded = fold_text(&raw_name);

    if !needle.is_empty() {
        for (key, app_cfg) in &config.apps {
            if key.to_lowercase() == needle || fold_text(key) == needle_folded {
                return Some((key.clone(), app_cfg.clone()));
            }
        }
        for (key, app_cfg) in &config.apps {
            if app_cfg
                .aliases
                .iter()
                .any(|a| a.to_lowercase() == needle || fold_text(a) == needle_folded)
            {
                return Some((key.clone(), app_cfg.clone()));
            }
        }
    }

    let p_classes = param_str_vec(params, "classes");
    let p_cmd = param_str_vec(params, "command");
    let p_new_cmd = param_str_vec(params, "new_window_command");
    if !p_classes.is_empty() || !p_cmd.is_empty() || !p_new_cmd.is_empty() {
        let key = if needle.is_empty() {
            "custom".to_string()
        } else {
            needle
        };
        let new_cmd = if p_new_cmd.is_empty() {
            p_cmd.clone()
        } else {
            p_new_cmd
        };
        return Some((
            key,
            AppEntry {
                classes: p_classes,
                command: p_cmd,
                new_window_command: new_cmd,
                shortcuts: None,
                aliases: Vec::new(),
            },
        ));
    }

    if !needle.is_empty()
        && std::env::var("CARLOS_DISABLE_DESKTOP_SCAN").ok().as_deref() != Some("1")
    {
        if let Some(res) = resolver {
            if let Some(found) = res.resolve_app(&raw_name) {
                return Some(found);
            }
        }
    }
    None
}

fn matching_clients(
    classes: &HashSet<String>,
    backend: &dyn HyprBackend,
) -> Result<Vec<Map<String, Value>>, String> {
    if classes.is_empty() {
        return Ok(Vec::new());
    }
    let clients = backend.clients()?;
    let mut matches = Vec::new();
    for win in clients {
        let Some(obj) = win.as_object() else { continue };
        if obj.get("mapped").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let addr = obj.get("address").and_then(Value::as_str).unwrap_or("");
        if validate_address(addr).is_err() {
            continue;
        }
        let cls = obj
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        let init_cls = obj
            .get("initialClass")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        if classes.contains(&cls) || classes.contains(&init_cls) {
            matches.push(obj.clone());
        }
    }
    Ok(matches)
}

fn focus_address(
    address: &str,
    tag: &str,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    let valid_addr = validate_address(address)?.to_string();
    hypr_eval(&format!(
        "hl.dispatch(hl.dsp.focus({{window = \"address:{valid_addr}\"}}))"
    ))?;
    if !is_dry_dispatch() {
        if let Ok(active) = backend.active_window() {
            if active.get("address").and_then(Value::as_str) == Some(valid_addr.as_str()) {
                return Ok(action_res(
                    "confirmada",
                    "",
                    true,
                    format!("{tag}:{valid_addr}"),
                ));
            }
        }
    }
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("{tag}:{valid_addr}"),
    ))
}

fn focus_among_matches(
    matches: &[Map<String, Value>],
    tag: &str,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    if matches.len() == 1 {
        let addr = matches[0]
            .get("address")
            .and_then(Value::as_str)
            .unwrap_or("");
        return focus_address(addr, tag, backend);
    }
    if let Ok(active_ws) = backend.active_workspace() {
        if let Some(ws_id) = active_ws.get("id") {
            let in_ws: Vec<&Map<String, Value>> = matches
                .iter()
                .filter(|w| {
                    w.get("workspace")
                        .and_then(Value::as_object)
                        .and_then(|ws| ws.get("id"))
                        == Some(ws_id)
                })
                .collect();
            if in_ws.len() == 1 {
                let addr = in_ws[0]
                    .get("address")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return focus_address(addr, &format!("{tag}:active_ws"), backend);
            }
        }
    }
    let titles: Vec<String> = matches
        .iter()
        .take(3)
        .map(|w| {
            let raw = w
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| w.get("class").and_then(Value::as_str))
                .unwrap_or("ventana");
            short_title(raw, 38)
        })
        .collect();
    Ok(aclarar_res(
        format!(
            "Hay varias ventanas abiertas ({}). ¿Cuál quieres enfocar?",
            titles.join("; ")
        ),
        format!("{tag}:ambiguous:{}", matches.len()),
    ))
}

pub fn handle_app_focus_with(
    params: &Map<String, Value>,
    config: &AppsConfig,
    resolver: Option<&dyn DynamicAppResolver>,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    let Some((app_key, app_cfg)) = find_app_entry(params, config, resolver) else {
        return Ok(aclarar_res(
            "No reconocí esa aplicación para enfocar.",
            "",
        ));
    };
    let p_classes = param_str_vec(params, "classes");
    let src_classes = if p_classes.is_empty() {
        &app_cfg.classes
    } else {
        &p_classes
    };
    let classes: HashSet<String> = src_classes.iter().map(|c| c.to_lowercase()).collect();
    let matches = matching_clients(&classes, backend)?;
    if matches.is_empty() {
        return Ok(aclarar_res(
            "No encontré esa aplicación abierta.",
            format!("app_focus:none:{app_key}"),
        ));
    }
    focus_among_matches(&matches, &format!("app_focus:{app_key}"), backend)
}

pub fn handle_app_focus(
    params: &Map<String, Value>,
    config: &AppsConfig,
    resolver: Option<&dyn DynamicAppResolver>,
) -> Result<ActionResult, String> {
    handle_app_focus_with(params, config, resolver, &RealHyprBackend)
}

pub fn handle_app_open_with(
    params: &Map<String, Value>,
    config: &AppsConfig,
    resolver: Option<&dyn DynamicAppResolver>,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    let Some((app_key, app_cfg)) = find_app_entry(params, config, resolver) else {
        return Ok(aclarar_res("No reconocí esa aplicación para abrir.", ""));
    };
    let new_window = params
        .get("new_window")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let p_classes = param_str_vec(params, "classes");
    let src_classes = if p_classes.is_empty() {
        &app_cfg.classes
    } else {
        &p_classes
    };
    let classes: HashSet<String> = src_classes.iter().map(|c| c.to_lowercase()).collect();

    if new_window {
        let p_new = param_str_vec(params, "new_window_command");
        let p_cmd = param_str_vec(params, "command");
        let cmd = if !p_new.is_empty() {
            p_new
        } else if !app_cfg.new_window_command.is_empty() {
            app_cfg.new_window_command.clone()
        } else if let Some(def) = default_new_window_command(&app_key) {
            def
        } else if !p_cmd.is_empty() {
            p_cmd
        } else {
            app_cfg.command.clone()
        };
        if cmd.is_empty() {
            return Ok(action_res(
                "error",
                "No tengo comando configurado para abrir otra ventana.",
                true,
                "",
            ));
        }
        hypr_exec_detached(&cmd)?;
        return Ok(action_res(
            "enviada",
            "",
            true,
            format!("app_open_new:{app_key}"),
        ));
    }

    let matches = matching_clients(&classes, backend)?;
    if !matches.is_empty() {
        return focus_among_matches(&matches, &format!("app_open_focus:{app_key}"), backend);
    }

    let p_cmd = param_str_vec(params, "command");
    let cmd = if !p_cmd.is_empty() {
        p_cmd
    } else {
        app_cfg.command.clone()
    };
    if cmd.is_empty() {
        return Ok(action_res(
            "error",
            "No tengo comando configurado para abrir esa aplicación.",
            true,
            "",
        ));
    }
    hypr_exec_detached(&cmd)?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("app_open_exec:{app_key}"),
    ))
}

pub fn handle_app_open(
    params: &Map<String, Value>,
    config: &AppsConfig,
    resolver: Option<&dyn DynamicAppResolver>,
) -> Result<ActionResult, String> {
    handle_app_open_with(params, config, resolver, &RealHyprBackend)
}

fn resolve_folder_path(
    params: &Map<String, Value>,
    config: &AppsConfig,
) -> Result<Option<PathBuf>, String> {
    if let Some(direct) = params.get("path").and_then(Value::as_str) {
        let trimmed = direct.trim();
        if !trimmed.is_empty() {
            return Ok(Some(expand_tilde(trimmed)));
        }
    }

    let raw_key = param_str(params, &["folder", "target", "name"])
        .trim()
        .to_string();
    let needle = raw_key.to_lowercase();
    let needle_folded = fold_text(&raw_key);

    let mut resolved_spec: Option<String> = None;
    if !needle.is_empty() {
        for (k, v) in &config.folders {
            if k.to_lowercase() == needle || fold_text(k) == needle_folded {
                resolved_spec = match v {
                    FolderSpec::Path(s) => Some(s.clone()),
                    FolderSpec::Table { path, xdg } => path.clone().or_else(|| xdg.clone()),
                };
                break;
            }
        }
        if resolved_spec.is_none() {
            for (k, aliases) in &config.folder_aliases {
                if aliases
                    .iter()
                    .any(|a| a.to_lowercase() == needle || fold_text(a) == needle_folded)
                {
                    if let Some(v) = config.folders.get(k) {
                        resolved_spec = match v {
                            FolderSpec::Path(s) => Some(s.clone()),
                            FolderSpec::Table { path, xdg } => {
                                path.clone().or_else(|| xdg.clone())
                            }
                        };
                        break;
                    }
                }
            }
        }
    }

    let xdg_token = param_str(params, &["xdg"]).trim().to_string();
    if resolved_spec.is_none() && !xdg_token.is_empty() {
        resolved_spec = Some(xdg_token);
    }

    if let Some(spec_raw) = resolved_spec {
        let spec = spec_raw.trim();
        if !spec.is_empty() {
            if spec.starts_with('/') || spec.starts_with('~') {
                return Ok(Some(expand_tilde(spec)));
            }
            if spec.chars().all(|c| c.is_ascii_uppercase() || c == '_')
                && spec.chars().any(|c| c.is_ascii_uppercase())
            {
                let (_, stdout, _) =
                    run_cmd(&["xdg-user-dir".to_string(), spec.to_string()], true)?;
                return Ok(Some(PathBuf::from(stdout.trim())));
            }
            return Ok(Some(expand_tilde(spec)));
        }
    }
    Ok(None)
}

pub fn handle_folder_open(
    params: &Map<String, Value>,
    config: &AppsConfig,
) -> Result<ActionResult, String> {
    let directory = resolve_folder_path(params, config)?;
    let Some(dir) = directory.filter(|d| d.is_absolute() && d.is_dir()) else {
        return Ok(aclarar_res(
            "No encontré esa carpeta en tu equipo.",
            "folder_open:invalid",
        ));
    };
    let dir_str = dir.to_string_lossy().into_owned();
    hypr_exec_detached(&["xdg-open".to_string(), dir_str.clone()])?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("folder_open:{dir_str}"),
    ))
}

fn resolve_curated_website(raw_query: &str) -> Option<&'static str> {
    let mut norm = fold_text(raw_query);
    for prefix in [
        "la pagina de ",
        "pagina de ",
        "el sitio de ",
        "sitio de ",
        "la web de ",
        "web de ",
        "el ",
        "la ",
        "mi ",
    ] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            norm = rest.trim().to_string();
            break;
        }
    }
    match norm.as_str() {
        "youtube" | "you tube" | "yt" => Some("https://www.youtube.com"),
        "gmail" | "g mail" | "mi gmail" | "mi correo" | "correo" => Some("https://mail.google.com"),
        "classroom" | "google classroom" | "mi classroom" | "aula virtual" | "aula" => {
            Some("https://classroom.google.com")
        }
        "drive" | "google drive" | "mi drive" => Some("https://drive.google.com"),
        "github" | "git hub" => Some("https://github.com"),
        "whatsapp" | "whats app" | "whatsapp web" | "wasap" => Some("https://web.whatsapp.com"),
        "chatgpt" | "chat gpt" => Some("https://chatgpt.com"),
        "claude" | "claude ai" => Some("https://claude.ai"),
        "spotify" => Some("https://open.spotify.com"),
        "twitch" => Some("https://www.twitch.tv"),
        "netflix" => Some("https://www.netflix.com"),
        "google" => Some("https://www.google.com"),
        "calendar" | "google calendar" | "calendario de google" => {
            Some("https://calendar.google.com")
        }
        "traductor" | "google translate" | "translate" => Some("https://translate.google.com"),
        "wikipedia" => Some("https://es.wikipedia.org"),
        "campus" | "campus virtual" | "campus la salle" => Some("https://classroom.google.com"),
        _ => None,
    }
}

fn parse_http_url_host(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(&['/', '?', '#'][..]).next().unwrap_or("");
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    Some(host)
}

pub fn handle_web_open(params: &Map<String, Value>) -> Result<ActionResult, String> {
    let mut url = param_str(params, &["url"]).trim().to_string();
    let site_key = param_str(params, &["site", "target"]).trim().to_string();
    if url.is_empty() && !site_key.is_empty() {
        if let Some(resolved) = resolve_curated_website(&site_key) {
            url = resolved.to_string();
        }
    }
    let Some(host) = parse_http_url_host(&url) else {
        return Ok(aclarar_res(
            "Indica una página web válida para abrir.",
            "",
        ));
    };
    let tag = if site_key.is_empty() {
        host.to_string()
    } else {
        site_key
    };
    hypr_exec_detached(&["zen-browser".to_string(), url])?;
    Ok(action_res("enviada", "", true, format!("web_open:{tag}")))
}

/// URL query encoding identical to Python `urllib.parse.quote_plus`.
pub fn quote_plus(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn handle_web_search(params: &Map<String, Value>) -> Result<ActionResult, String> {
    let raw_engine = param_str(params, &["engine"]);
    let mut engine = if raw_engine.trim().is_empty() {
        "google".to_string()
    } else {
        raw_engine.trim().to_lowercase()
    };
    let query = param_str(params, &["query"]).trim().to_string();
    if query.is_empty() {
        return Ok(aclarar_res("Dime qué quieres buscar.", ""));
    }
    let encoded = quote_plus(&query);
    let url = match engine.as_str() {
        "youtube" => format!("https://www.youtube.com/results?search_query={encoded}"),
        "wikipedia" => format!("https://es.wikipedia.org/w/index.php?search={encoded}"),
        _ => {
            engine = "google".to_string();
            format!("https://www.google.com/search?q={encoded}")
        }
    };
    hypr_exec_detached(&["zen-browser".to_string(), url])?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("web_search:{engine}"),
    ))
}

// ---------------------------------------------------------------------------
// Window & Workspace management (with double activewindow race check)
// ---------------------------------------------------------------------------

pub fn handle_window_next_with(
    params: &Map<String, Value>,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    let direction = param_str(params, &["direction"]).trim().to_lowercase();
    if matches!(direction.as_str(), "left" | "right" | "up" | "down") {
        hypr_eval(&format!(
            "hl.dispatch(hl.dsp.focus({{direction = \"{direction}\"}}))"
        ))?;
        return Ok(action_res(
            "enviada",
            "",
            true,
            format!("window_next:dir:{direction}"),
        ));
    }

    if let (Ok(active), Ok(clients)) = (backend.active_window(), backend.clients()) {
        let active_addr = active
            .get("address")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ws_id = active
            .get("workspace")
            .and_then(Value::as_object)
            .and_then(|ws| ws.get("id"))
            .cloned();

        if let Some(ws_id) = ws_id {
            let mut ws_clients: Vec<(i64, i64, String)> = clients
                .iter()
                .filter_map(|w| w.as_object())
                .filter(|w| w.get("mapped").and_then(Value::as_bool) != Some(false))
                .filter(|w| {
                    w.get("workspace")
                        .and_then(Value::as_object)
                        .and_then(|ws| ws.get("id"))
                        == Some(&ws_id)
                })
                .filter_map(|w| {
                    let addr = w.get("address").and_then(Value::as_str)?;
                    validate_address(addr).ok()?;
                    let at = w.get("at").and_then(Value::as_array);
                    let x = at
                        .and_then(|a| a.first())
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    let y = at
                        .and_then(|a| a.get(1))
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    Some((x, y, addr.to_string()))
                })
                .collect();

            if ws_clients.len() >= 2 {
                ws_clients.sort();
                if let Some(pos) = ws_clients.iter().position(|(_, _, a)| a == &active_addr) {
                    let nxt = &ws_clients[(pos + 1) % ws_clients.len()].2;
                    return focus_address(nxt, "window_next:cycle", backend);
                }
            }
        }
    }

    hypr_eval("hl.dispatch(hl.dsp.focus({direction = \"right\"}))")?;
    Ok(action_res("enviada", "", true, "window_next:right"))
}

pub fn handle_window_next(params: &Map<String, Value>) -> Result<ActionResult, String> {
    handle_window_next_with(params, &RealHyprBackend)
}

pub fn handle_window_close_with(backend: &dyn HyprBackend) -> Result<ActionResult, String> {
    let Ok(win1) = backend.active_window() else {
        return Ok(aclarar_res(
            "No encontré una ventana activa para cerrar.",
            "",
        ));
    };
    let addr = validate_address(win1.get("address").and_then(Value::as_str).unwrap_or(""))?
        .to_string();
    let Ok(win2) = backend.active_window() else {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            "",
        ));
    };
    let addr2 = win2.get("address").and_then(Value::as_str).unwrap_or("");
    if addr2 != addr {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            format!("window_close_race:{addr}->{addr2}"),
        ));
    }
    hypr_eval("hl.dispatch(hl.dsp.window.close())")?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("window_close:{addr}"),
    ))
}

pub fn handle_window_close() -> Result<ActionResult, String> {
    handle_window_close_with(&RealHyprBackend)
}

pub fn handle_window_fullscreen_with(
    params: &Map<String, Value>,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    let Ok(win1) = backend.active_window() else {
        return Ok(aclarar_res("No encontré una ventana activa.", ""));
    };
    let addr = validate_address(win1.get("address").and_then(Value::as_str).unwrap_or(""))?
        .to_string();
    let current = match win1.get("fullscreen") {
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        _ => 0,
    };
    let next_state = match param_str(params, &["state"]).as_str() {
        "0" => 0,
        "1" => 1,
        "2" => 2,
        _ => {
            if current != 0 {
                0
            } else {
                1
            }
        }
    };

    let Ok(win2) = backend.active_window() else {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            "",
        ));
    };
    let addr2 = win2.get("address").and_then(Value::as_str).unwrap_or("");
    if addr2 != addr {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            format!("fullscreen_race:{addr}->{addr2}"),
        ));
    }
    hypr_eval(&format!(
        "hl.dispatch(hl.dsp.window.fullscreen_state({{internal = {next_state}, client = {next_state}, window = \"address:{addr}\"}}))"
    ))?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("window_fullscreen:{addr}:{next_state}"),
    ))
}

pub fn handle_window_fullscreen(params: &Map<String, Value>) -> Result<ActionResult, String> {
    handle_window_fullscreen_with(params, &RealHyprBackend)
}

fn parse_workspace_num(params: &Map<String, Value>) -> Option<i64> {
    let val = param_i64(params, &["workspace", "n", "id", "target"])?;
    (1..=20).contains(&val).then_some(val)
}

pub fn handle_workspace_goto(params: &Map<String, Value>) -> Result<ActionResult, String> {
    let Some(ws) = parse_workspace_num(params) else {
        return Ok(aclarar_res(
            "Indica un escritorio entre el 1 y el 20.",
            "",
        ));
    };
    hypr_eval(&format!("hl.dispatch(hl.dsp.focus({{workspace = {ws}}}))"))?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("workspace_goto:{ws}"),
    ))
}

pub fn handle_workspace_prev() -> Result<ActionResult, String> {
    hypr_dispatch("workspace", "previous")?;
    Ok(action_res("enviada", "", true, "workspace_prev"))
}

pub fn handle_workspace_query_with(backend: &dyn HyprBackend) -> Result<ActionResult, String> {
    let ws = backend.active_workspace()?;
    let label = ws
        .get("name")
        .and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .or_else(|| {
            ws.get("id").and_then(|v| match v {
                Value::Number(n) => Some(n.to_string()),
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                _ => None,
            })
        })
        .ok_or_else(|| "No pude consultar el escritorio activo.".to_string())?;

    Ok(action_res(
        "confirmada",
        format!("Estás en el escritorio {label}."),
        true,
        format!("workspace_query:{label}"),
    ))
}

pub fn handle_workspace_query() -> Result<ActionResult, String> {
    handle_workspace_query_with(&RealHyprBackend)
}

pub fn handle_window_move_ws_with(
    params: &Map<String, Value>,
    backend: &dyn HyprBackend,
) -> Result<ActionResult, String> {
    let Some(ws) = parse_workspace_num(params) else {
        return Ok(aclarar_res(
            "Indica un escritorio entre el 1 y el 20.",
            "",
        ));
    };
    let mut follow = params
        .get("follow")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if params.get("silent").and_then(Value::as_bool) == Some(true) {
        follow = false;
    }

    let Ok(win1) = backend.active_window() else {
        return Ok(aclarar_res(
            "No encontré una ventana activa para mover.",
            "",
        ));
    };
    let addr = validate_address(win1.get("address").and_then(Value::as_str).unwrap_or(""))?
        .to_string();
    let Ok(win2) = backend.active_window() else {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            "",
        ));
    };
    let addr2 = win2.get("address").and_then(Value::as_str).unwrap_or("");
    if addr2 != addr {
        return Ok(aclarar_res(
            "La ventana activa cambió; repite la orden.",
            format!("window_move_race:{addr}->{addr2}"),
        ));
    }

    let follow_lua = if follow { "true" } else { "false" };
    let follow_py = if follow { "True" } else { "False" };
    hypr_eval(&format!(
        "hl.dispatch(hl.dsp.window.move({{workspace = {ws}, follow = {follow_lua}, window = \"address:{addr}\"}}))"
    ))?;
    Ok(action_res(
        "enviada",
        "",
        true,
        format!("window_move_ws:{addr}:{ws}:follow={follow_py}"),
    ))
}

pub fn handle_window_move_ws(params: &Map<String, Value>) -> Result<ActionResult, String> {
    handle_window_move_ws_with(params, &RealHyprBackend)
}

// ---------------------------------------------------------------------------
// Media (`playerctl` + MPRIS capabilities via `gdbus`), Volume (`wpctl`), Brightness
// ---------------------------------------------------------------------------

fn list_players_cmd() -> Vec<String> {
    let Ok((code, stdout, _)) = run_cmd(&["playerctl".to_string(), "-l".to_string()], false)
    else {
        return Vec::new();
    };
    if code != 0 {
        return Vec::new();
    }
    let out = stdout.trim();
    if out.is_empty() || out.to_lowercase().contains("no players found") {
        return Vec::new();
    }
    out.lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && line
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        })
        .map(str::to_string)
        .collect()
}

pub fn parse_gdbus_mpris_properties(text: &str) -> (String, HashMap<String, bool>) {
    static STATUS_RE: OnceLock<Regex> = OnceLock::new();
    let status_re =
        STATUS_RE.get_or_init(|| Regex::new(r"'PlaybackStatus':\s*<'([^']+)'>").unwrap());

    let mut caps: HashMap<String, bool> = [
        ("CanPlay", true),
        ("CanPause", true),
        ("CanGoNext", true),
        ("CanGoPrevious", true),
        ("CanSeek", true),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();

    for cap_name in [
        "CanPlay",
        "CanPause",
        "CanGoNext",
        "CanGoPrevious",
        "CanSeek",
    ] {
        let pat = format!("'{cap_name}':");
        if let Some(idx) = text.find(&pat) {
            let tail = text[idx + pat.len()..].trim_start();
            if tail.starts_with("<true>") {
                caps.insert(cap_name.to_string(), true);
            } else if tail.starts_with("<false>") {
                caps.insert(cap_name.to_string(), false);
            }
        }
    }

    let status = status_re
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default();

    (status, caps)
}

fn player_status_and_caps_cmd(player: &str) -> (String, HashMap<String, bool>) {
    let dbus_args = vec![
        "gdbus".to_string(),
        "call".to_string(),
        "--session".to_string(),
        "--dest".to_string(),
        format!("org.mpris.MediaPlayer2.{player}"),
        "--object-path".to_string(),
        "/org/mpris/MediaPlayer2".to_string(),
        "--method".to_string(),
        "org.freedesktop.DBus.Properties.GetAll".to_string(),
        "org.mpris.MediaPlayer2.Player".to_string(),
    ];
    let (mut status, caps) = match run_cmd(&dbus_args, false) {
        Ok((0, stdout, _)) if !stdout.is_empty() => parse_gdbus_mpris_properties(&stdout),
        _ => parse_gdbus_mpris_properties(""),
    };

    if status.is_empty() {
        let p_args = vec![
            "playerctl".to_string(),
            "-p".to_string(),
            player.to_string(),
            "status".to_string(),
        ];
        if let Ok((0, stdout, _)) = run_cmd(&p_args, false) {
            status = stdout.trim().to_string();
        }
    }
    (status, caps)
}

fn format_seek_arg(params: &Map<String, Value>) -> Option<String> {
    static POS_RE: OnceLock<Regex> = OnceLock::new();
    let pos_re = POS_RE.get_or_init(|| Regex::new(r"^[1-9][0-9]{0,3}[+-]$").unwrap());

    let raw_pos = param_str(params, &["position", "arg"]);
    let trimmed_pos = raw_pos.trim();
    if pos_re.is_match(trimmed_pos) {
        return Some(trimmed_pos.to_string());
    }
    let val = param_i64(params, &["seconds", "delta", "offset"])?;
    if val == 0 || val.abs() > 3600 {
        return None;
    }
    let direction = param_str(params, &["direction"]).trim().to_lowercase();
    if val < 0 || matches!(direction.as_str(), "back" | "backward" | "atras" | "retrocede" | "-") {
        Some(format!("{}-", val.abs()))
    } else {
        Some(format!("{}+", val.abs()))
    }
}

pub fn handle_media_with(
    action: &str,
    params: &Map<String, Value>,
    media: &dyn MediaBackend,
) -> Result<ActionResult, String> {
    let mut players = media.list_players();
    let player_filter = param_str(params, &["player"]).trim().to_lowercase();
    if !player_filter.is_empty() {
        players.retain(|p| p.to_lowercase().contains(&player_filter));
    }
    if players.is_empty() {
        return Ok(aclarar_res(
            "No encontré ningún reproductor activo.",
            "media:0_players",
        ));
    }

    let info: HashMap<String, (String, HashMap<String, bool>)> = players
        .iter()
        .map(|p| (p.clone(), media.player_status_and_caps(p)))
        .collect();

    let canon = match action {
        "pause" => "media_pause",
        "play" => "media_play",
        "play_pause" | "media_toggle" => "media_play_pause",
        "next" => "media_next",
        "previous" | "media_prev" => "media_previous",
        "seek" => "media_seek",
        other => other,
    };

    let selected: String;
    let subcmd: &str;
    let mut extra_args: Vec<String> = Vec::new();
    let required_cap: &str;

    match canon {
        "media_pause" => {
            let playing: Vec<&String> = players
                .iter()
                .filter(|p| info[*p].0 == "Playing")
                .collect();
            if playing.len() == 1 {
                selected = playing[0].clone();
            } else if playing.len() >= 2 {
                return Ok(aclarar_res(
                    "Hay varios reproductores activos; dime cuál pausar.",
                    "media:multiple_playing",
                ));
            } else {
                return Ok(aclarar_res(
                    "No hay ningún reproductor reproduciendo ahora.",
                    "media:none_playing",
                ));
            }
            subcmd = "pause";
            required_cap = "CanPause";
        }
        "media_play" => {
            let paused: Vec<&String> = players
                .iter()
                .filter(|p| info[*p].0 != "Playing")
                .collect();
            if paused.len() == 1 {
                selected = paused[0].clone();
            } else if paused.len() >= 2 {
                return Ok(aclarar_res(
                    "Hay varios reproductores disponibles; dime cuál reanudar.",
                    "media:multiple_paused",
                ));
            } else {
                return Ok(action_res("confirmada", "", true, "media:already_playing"));
            }
            subcmd = "play";
            required_cap = "CanPlay";
        }
        "media_play_pause" => {
            let playing: Vec<&String> = players
                .iter()
                .filter(|p| info[*p].0 == "Playing")
                .collect();
            if playing.len() == 1 {
                selected = playing[0].clone();
                subcmd = "pause";
                required_cap = "CanPause";
            } else if players.len() == 1 {
                selected = players[0].clone();
                subcmd = "play";
                required_cap = "CanPlay";
            } else {
                return Ok(aclarar_res(
                    "Hay varios reproductores abiertos; dime cuál controlar.",
                    "media:ambiguous_toggle",
                ));
            }
        }
        "media_next" | "media_previous" | "media_seek" => {
            let playing: Vec<&String> = players
                .iter()
                .filter(|p| info[*p].0 == "Playing")
                .collect();
            if playing.len() == 1 {
                selected = playing[0].clone();
            } else if playing.len() >= 2 {
                return Ok(aclarar_res(
                    "Hay varios reproductores activos; dime cuál controlar.",
                    "media:multiple_playing",
                ));
            } else if players.len() == 1 {
                selected = players[0].clone();
            } else {
                return Ok(aclarar_res(
                    "Hay varios reproductores abiertos; dime cuál controlar.",
                    "media:multiple_idle",
                ));
            }

            if canon == "media_next" {
                subcmd = "next";
                required_cap = "CanGoNext";
            } else if canon == "media_previous" {
                subcmd = "previous";
                required_cap = "CanGoPrevious";
            } else {
                subcmd = "position";
                required_cap = "CanSeek";
                let Some(pos_arg) = format_seek_arg(params) else {
                    return Ok(aclarar_res(
                        "Indica cuántos segundos quieres adelantar o retroceder.",
                        "",
                    ));
                };
                extra_args.push(pos_arg);
            }
        }
        _ => return Ok(aclarar_res("No reconocí esa orden multimedia.", "")),
    }

    let caps = &info[&selected].1;
    if !caps.get(required_cap).copied().unwrap_or(true) {
        let cap_msg = match required_cap {
            "CanPause" => "Ese reproductor no permite pausar.",
            "CanPlay" => "Ese reproductor no permite reanudar.",
            "CanGoNext" => "No hay pista siguiente disponible en el reproductor.",
            "CanGoPrevious" => "No hay pista anterior disponible en el reproductor.",
            "CanSeek" => "Ese reproductor no permite adelantar ni retroceder.",
            _ => "Operación no soportada por el reproductor.",
        };
        return Ok(aclarar_res(
            cap_msg,
            format!("media:cap_denied:{selected}:{required_cap}"),
        ));
    }

    let mut argv = vec![
        "playerctl".to_string(),
        "-p".to_string(),
        selected,
        subcmd.to_string(),
    ];
    argv.extend(extra_args);
    let detail = run_mutating_cmd("playerctl", &argv)?;
    Ok(action_res("enviada", "", true, detail))
}

pub fn handle_media(action: &str, params: &Map<String, Value>) -> Result<ActionResult, String> {
    handle_media_with(action, params, &RealMediaBackend)
}

/// Control PipeWire output volume (`@DEFAULT_AUDIO_SINK@` ONLY — never touches `@DEFAULT_AUDIO_SOURCE@`/microphone).
pub fn handle_volume(action: &str, params: &Map<String, Value>) -> Result<ActionResult, String> {
    const SINK: &str = "@DEFAULT_AUDIO_SINK@";

    if action == "volume_step" {
        let delta = if params.contains_key("delta_pct")
            || params.contains_key("delta")
            || params.contains_key("step")
        {
            let Some(d) = param_i64(params, &["delta_pct", "delta", "step"]) else {
                return Ok(aclarar_res(
                    "Indica cuánto quieres subir o bajar el volumen.",
                    "",
                ));
            };
            d
        } else {
            5
        };
        if delta == 0 {
            return Ok(aclarar_res(
                "Indica cuánto quieres subir o bajar el volumen.",
                "",
            ));
        }
        let step = delta.abs().clamp(1, 50);
        let argv = if delta > 0 {
            vec![
                "wpctl".into(),
                "set-volume".into(),
                "-l".into(),
                "1.5".into(),
                SINK.into(),
                format!("{step}%+"),
            ]
        } else {
            vec![
                "wpctl".into(),
                "set-volume".into(),
                SINK.into(),
                format!("{step}%-"),
            ]
        };
        let detail = run_mutating_cmd("wpctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if action == "volume_up" {
        let step = param_i64(params, &["step", "delta", "delta_pct"])
            .unwrap_or(5)
            .clamp(1, 50);
        let argv = vec![
            "wpctl".into(),
            "set-volume".into(),
            "-l".into(),
            "1.5".into(),
            SINK.into(),
            format!("{step}%+"),
        ];
        let detail = run_mutating_cmd("wpctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if action == "volume_down" {
        let step = param_i64(params, &["step", "delta", "delta_pct"])
            .unwrap_or(5)
            .clamp(1, 50);
        let argv = vec![
            "wpctl".into(),
            "set-volume".into(),
            SINK.into(),
            format!("{step}%-"),
        ];
        let detail = run_mutating_cmd("wpctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if action == "volume_set" {
        let Some(level) = param_i64(params, &["level", "percent", "value", "target"]) else {
            return Ok(aclarar_res(
                "Indica un volumen entre 0 y 150 por ciento.",
                "",
            ));
        };
        if !(0..=150).contains(&level) {
            return Ok(aclarar_res(
                "Indica un volumen entre 0 y 150 por ciento.",
                "",
            ));
        }
        let argv = vec![
            "wpctl".into(),
            "set-volume".into(),
            "-l".into(),
            "1.5".into(),
            SINK.into(),
            format!("{level}%"),
        ];
        let detail = run_mutating_cmd("wpctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if matches!(
        action,
        "volume_mute" | "volume_unmute" | "volume_mute_toggle" | "mute_output" | "unmute_output"
    ) {
        let flag = if matches!(action, "volume_unmute" | "unmute_output")
            || params.get("mute").and_then(Value::as_bool) == Some(false)
        {
            "0"
        } else if action == "volume_mute_toggle"
            || params.get("toggle").and_then(Value::as_bool) == Some(true)
        {
            "toggle"
        } else {
            "1"
        };
        let argv = vec!["wpctl".into(), "set-mute".into(), SINK.into(), flag.into()];
        let detail = run_mutating_cmd("wpctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    Ok(aclarar_res("No reconocí esa orden de volumen.", ""))
}

/// Control backlight brightness via `brightnessctl` enforcing a safety floor `>= 5%` (`-n 5%` and clamping `1..5` to `5%`).
pub fn handle_brightness(
    action: &str,
    params: &Map<String, Value>,
) -> Result<ActionResult, String> {
    let base: Vec<String> = vec![
        "brightnessctl".into(),
        "-c".into(),
        "backlight".into(),
        "-n".into(),
        format!("{BRIGHTNESS_MIN_PCT}%"),
        "set".into(),
    ];

    if action == "brightness_step" {
        let delta = if params.contains_key("delta_pct")
            || params.contains_key("delta")
            || params.contains_key("step")
        {
            let Some(d) = param_i64(params, &["delta_pct", "delta", "step"]) else {
                return Ok(aclarar_res(
                    "Indica cuánto quieres subir o bajar el brillo.",
                    "",
                ));
            };
            d
        } else {
            5
        };
        if delta == 0 {
            return Ok(aclarar_res(
                "Indica cuánto quieres subir o bajar el brillo.",
                "",
            ));
        }
        let step = delta.abs().clamp(1, 50);
        let arg = if delta > 0 {
            format!("+{step}%")
        } else {
            format!("{step}%-")
        };
        let mut argv = base;
        argv.push(arg);
        let detail = run_mutating_cmd("brightnessctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if action == "brightness_up" {
        let step = param_i64(params, &["step", "delta", "delta_pct"])
            .unwrap_or(5)
            .clamp(1, 50);
        let mut argv = base;
        argv.push(format!("+{step}%"));
        let detail = run_mutating_cmd("brightnessctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if action == "brightness_down" {
        let step = param_i64(params, &["step", "delta", "delta_pct"])
            .unwrap_or(5)
            .clamp(1, 50);
        let mut argv = base;
        argv.push(format!("{step}%-"));
        let detail = run_mutating_cmd("brightnessctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if action == "brightness_set" {
        let Some(level) = param_i64(params, &["level", "percent", "value", "target"]) else {
            return Ok(aclarar_res(
                "Indica un brillo entre 5 y 100 por ciento.",
                "",
            ));
        };
        if !(1..=100).contains(&level) {
            return Ok(aclarar_res(
                "Indica un brillo entre 5 y 100 por ciento.",
                "",
            ));
        }
        let safe_level = level.max(BRIGHTNESS_MIN_PCT);
        let mut argv = base;
        argv.push(format!("{safe_level}%"));
        let detail = run_mutating_cmd("brightnessctl", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    Ok(aclarar_res("No reconocí esa orden de brillo.", ""))
}

// ---------------------------------------------------------------------------
// Clock (`America/Lima`), Battery (`/sys/class/power_supply/BAT*`), Input (`carlos-pc`), Control
// ---------------------------------------------------------------------------

pub fn handle_clock(action: &str) -> ActionResult {
    let now = now_lima();
    if matches!(action, "time_now" | "time") {
        let hour = now.hour();
        let minute = now.minute();
        let prefix = if hour == 1 { "Es la" } else { "Son las" };
        return action_res(
            "confirmada",
            format!("{prefix} {hour}:{minute:02}."),
            true,
            format!("time_now:{hour:02}:{minute:02}"),
        );
    }
    let weekday_idx = now.weekday().num_days_from_monday() as usize;
    let dia = DIAS_ES[weekday_idx];
    let mes = MESES_ES[now.month() as usize];
    action_res(
        "confirmada",
        format!("Hoy es {dia} {} de {mes} de {}.", now.day(), now.year()),
        true,
        format!(
            "date_now:{:04}-{:02}-{:02}",
            now.year(),
            now.month(),
            now.day()
        ),
    )
}

pub fn handle_battery(power_dir: Option<&Path>) -> Result<ActionResult, String> {
    let root = power_dir.unwrap_or_else(|| Path::new("/sys/class/power_supply"));
    let mut batteries: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name
                .to_str()
                .map(|s| s.starts_with("BAT"))
                .unwrap_or(false)
            {
                let p = entry.path();
                if p.join("capacity").is_file() {
                    batteries.push(p);
                }
            }
        }
    }
    batteries.sort();
    let Some(bat) = batteries.first() else {
        return Err("No encontré una batería para consultar.".to_string());
    };

    let cap_raw = fs::read_to_string(bat.join("capacity"))
        .map_err(|_| "No pude leer la carga de la batería.".to_string())?;
    let charge: i64 = cap_raw
        .trim()
        .parse()
        .map_err(|_| "Lectura de batería inválida.".to_string())?;

    let raw_status = fs::read_to_string(bat.join("status"))
        .unwrap_or_default()
        .trim()
        .to_string();
    let suffix = match raw_status.as_str() {
        "Charging" => "y está cargando",
        "Discharging" => "y se está descargando",
        "Full" => "con carga completa",
        "Not charging" => "conectada sin cargar",
        _ => "",
    };
    let msg = if suffix.is_empty() {
        format!("La batería está al {charge} por ciento.")
    } else {
        format!("La batería está al {charge} por ciento {suffix}.")
    };
    let st_log = if raw_status.is_empty() {
        "unknown"
    } else {
        &raw_status
    };
    Ok(action_res(
        "confirmada",
        msg,
        true,
        format!("battery:{charge}:{st_log}"),
    ))
}

fn canonical_special_key(raw_key: &str) -> Option<&'static str> {
    let low = raw_key.trim().to_lowercase();
    let mapped = match low.as_str() {
        "return" | "enter" | "intro" => "Return",
        "escape" | "esc" => "Escape",
        "tab" | "tabulador" => "Tab",
        "backspace" | "borrar" | "retroceso" => "BackSpace",
        "space" | "espacio" => "space",
        "up" | "arriba" => "Up",
        "down" | "abajo" => "Down",
        "left" | "izquierda" => "Left",
        "right" | "derecha" => "Right",
        "home" | "inicio" => "Home",
        "end" | "fin" => "End",
        "page_up" | "prior" | "repag" => "Page_Up",
        "page_down" | "next" | "avpag" => "Page_Down",
        "f1" => "F1",
        "f2" => "F2",
        "f3" => "F3",
        "f4" => "F4",
        "f5" => "F5",
        "f6" => "F6",
        "f7" => "F7",
        "f8" => "F8",
        "f9" => "F9",
        "f10" => "F10",
        "f11" => "F11",
        "f12" => "F12",
        _ => return None,
    };
    Some(mapped)
}

pub fn handle_input_device(
    action: &str,
    params: &Map<String, Value>,
) -> Result<ActionResult, String> {
    let carlos_pc = home_dir()
        .join(".local/bin/carlos-pc")
        .to_string_lossy()
        .into_owned();

    let semantic_target = param_str(params, &["label", "element", "target_text"])
        .trim()
        .to_string();
    if !semantic_target.is_empty() && !params.contains_key("x") && !params.contains_key("y") {
        let p_prompt = param_str(params, &["prompt"]);
        let prompt = if p_prompt.is_empty() {
            format!("Haz clic en {semantic_target}")
        } else {
            p_prompt
        };
        return Ok(ActionResult {
            estado: "delegar".to_string(),
            mensaje_voz: String::new(),
            cerrar_notice: false,
            delegate_prompt: prompt,
            delegate_route: "follow_up".to_string(),
            detalle_log: format!("mouse_semantic_delegate:{semantic_target}"),
            notice_dismissed: false,
        });
    }

    if action == "mouse_move" {
        let (Some(x), Some(y)) = (param_i64(params, &["x"]), param_i64(params, &["y"])) else {
            return Ok(aclarar_res(
                "Indica las coordenadas numéricas X e Y.",
                "",
            ));
        };
        if !(0..=10_000).contains(&x) || !(0..=10_000).contains(&y) {
            return Ok(aclarar_res(
                "Las coordenadas están fuera del rango permitido.",
                "",
            ));
        }
        let argv = vec![carlos_pc, "mover".into(), x.to_string(), y.to_string()];
        let detail = run_mutating_cmd("carlos-pc", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if matches!(
        action,
        "mouse_click"
            | "mouse_left_click"
            | "mouse_right_click"
            | "mouse_double_click"
            | "mouse_middle_click"
    ) {
        let btn_raw = param_str(params, &["button"]).trim().to_lowercase();
        let btn = if action == "mouse_right_click" {
            "derecho"
        } else if action == "mouse_double_click" {
            "doble"
        } else if action == "mouse_middle_click" {
            "medio"
        } else {
            match btn_raw.as_str() {
                "" | "izquierdo" | "left" => "izquierdo",
                "derecho" | "right" => "derecho",
                "medio" | "middle" => "medio",
                "doble" | "double" => "doble",
                _ => "",
            }
        };
        if btn.is_empty() {
            return Ok(aclarar_res("Tipo de clic no válido.", ""));
        }
        let mut argv = vec![carlos_pc, "clic".into(), btn.into()];
        if params.contains_key("x") || params.contains_key("y") {
            let (Some(x), Some(y)) = (param_i64(params, &["x"]), param_i64(params, &["y"])) else {
                return Ok(aclarar_res("Coordenadas de clic no válidas.", ""));
            };
            if !(0..=10_000).contains(&x) || !(0..=10_000).contains(&y) {
                return Ok(aclarar_res("Coordenadas de clic fuera de rango.", ""));
            }
            argv.push(x.to_string());
            argv.push(y.to_string());
        }
        let detail = run_mutating_cmd("carlos-pc", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if matches!(action, "mouse_scroll" | "scroll") {
        let delta = if params.contains_key("delta") || params.contains_key("amount") {
            let Some(d) = param_i64(params, &["delta", "amount"]) else {
                return Ok(aclarar_res("Desplazamiento inválido.", ""));
            };
            d
        } else {
            let dir = param_str(params, &["direction"]).trim().to_lowercase();
            if matches!(dir.as_str(), "up" | "arriba" | "+") {
                5
            } else {
                -5
            }
        };
        if delta == 0 || delta.abs() > 50 {
            return Ok(aclarar_res("Desplazamiento fuera de rango.", ""));
        }
        let argv = vec![carlos_pc, "scroll".into(), delta.to_string()];
        let detail = run_mutating_cmd("carlos-pc", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    if action == "key_press" {
        let raw_key = param_str(params, &["key", "target"]);
        let Some(canon_key) = canonical_special_key(&raw_key) else {
            return Ok(aclarar_res("Esa tecla no está permitida por voz.", ""));
        };
        let argv = vec![carlos_pc, "atajo".into(), canon_key.into()];
        let detail = run_mutating_cmd("carlos-pc", &argv)?;
        return Ok(action_res("enviada", "", true, detail));
    }

    Ok(aclarar_res(
        "Acción de ratón o teclado no reconocida.",
        "",
    ))
}

pub fn handle_meetings_local(params: &Map<String, Value>) -> ActionResult {
    static COMMENT_RE: OnceLock<Regex> = OnceLock::new();
    static URL_RE: OnceLock<Regex> = OnceLock::new();
    let comment_re = COMMENT_RE.get_or_init(|| Regex::new(r"(?s)<!--.*?-->").unwrap());
    let url_re = URL_RE.get_or_init(|| Regex::new(r"https?://\S+").unwrap());

    let p_override = param_str(params, &["path"]);
    let override_raw = if !p_override.trim().is_empty() {
        p_override.trim().to_string()
    } else {
        std::env::var("CARLOS_REUNIONES_FILE")
            .unwrap_or_default()
            .trim()
            .to_string()
    };

    let candidates = if !override_raw.is_empty() {
        vec![expand_tilde(&override_raw)]
    } else {
        let home = home_dir();
        vec![
            home.join("Recuerdos Asistente Carlos/reuniones.md"),
            home.join("Escritorio/Carlos/reuniones.md"),
        ]
    };

    let notes_path = candidates
        .into_iter()
        .find(|p| p.exists())
        .and_then(|p| fs::canonicalize(&p).ok().or(Some(p)));
    let Some(notes_path) = notes_path.filter(|p| p.is_file()) else {
        return action_res(
            "error",
            "No pude abrir tu archivo de reuniones.",
            true,
            "meetings_local:missing",
        );
    };

    let raw = fs::read_to_string(&notes_path).unwrap_or_default();
    let cleaned = comment_re.replace_all(&raw, "");
    let mut headings = Vec::new();
    let mut bullets = Vec::new();
    let mut in_active_section = false;

    for line in cleaned.lines() {
        let stripped = line.trim();
        if let Some(sec) = stripped.strip_prefix("## ") {
            in_active_section = !sec.to_lowercase().contains("finalizadas");
            continue;
        }
        if !in_active_section {
            continue;
        }
        if let Some(h) = stripped.strip_prefix("### ") {
            let no_url = url_re.replace_all(h, "");
            let item = no_url.trim_matches(&[' ', '-', '—', ':'][..]).to_string();
            if !item.is_empty() {
                headings.push(item);
            }
        } else if let Some(b) = stripped
            .strip_prefix("- ")
            .or_else(|| stripped.strip_prefix("* "))
        {
            let no_url = url_re.replace_all(b, "").replace("**", "");
            let item = no_url.trim().to_string();
            if !item.is_empty() {
                bullets.push(item);
            }
        }
    }

    let source = if !headings.is_empty() {
        headings
    } else {
        bullets
    };
    let entries: Vec<String> = source.into_iter().take(4).collect();
    if entries.is_empty() {
        return action_res(
            "confirmada",
            "No tienes reuniones pendientes anotadas.",
            true,
            "meetings_local:0",
        );
    }
    let count = entries.len();
    action_res(
        "confirmada",
        format!(
            "Tienes anotadas estas reuniones: {}. Los detalles están en reuniones.md.",
            entries.join("; ")
        ),
        true,
        format!("meetings_local:{count}"),
    )
}

pub fn handle_control(action: &str, params: &Map<String, Value>) -> Result<ActionResult, String> {
    match action {
        "identity" => Ok(action_res(
            "confirmada",
            "Soy Carlos.",
            true,
            "control:identity",
        )),
        "listen_status" => Ok(action_res(
            "confirmada",
            "Sí, te escucho.",
            true,
            "control:listen_status",
        )),
        "no_action" => {
            let raw = param_str(params, &["msg", "mensaje", "message"]);
            let msg = if raw.is_empty() {
                "De acuerdo.".to_string()
            } else {
                raw
            };
            Ok(action_res("confirmada", msg, true, "control:no_action"))
        }
        "listen_off" => {
            let argv = vec![
                "systemctl".into(),
                "--user".into(),
                "stop".into(),
                "carlos-voz.service".into(),
            ];
            let detail = run_mutating_cmd("systemctl", &argv)?;
            Ok(action_res("confirmada", "Escucha apagada.", true, detail))
        }
        "repeat_last" => {
            let state_dir = std::env::var("ASISTENTE_STATE")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(|s| PathBuf::from(s.trim()))
                .unwrap_or_else(|| home_dir().join(".local/state/asistente-voz"));
            let last_file = state_dir.join("ultima-respuesta.txt");
            if last_file.is_file() {
                if let Ok(raw) = fs::read_to_string(&last_file) {
                    let text = raw.trim();
                    if !text.is_empty() {
                        return Ok(ActionResult {
                            estado: "confirmada".to_string(),
                            mensaje_voz: text.to_string(),
                            cerrar_notice: true,
                            delegate_prompt: String::new(),
                            delegate_route: "repeat_last".to_string(),
                            detalle_log: "control:repeat_last".to_string(),
                            notice_dismissed: false,
                        });
                    }
                }
            }
            Ok(ActionResult {
                estado: "aclarar".to_string(),
                mensaje_voz: "Aún no tengo una respuesta reciente para repetir.".to_string(),
                cerrar_notice: true,
                delegate_prompt: String::new(),
                delegate_route: "repeat_last".to_string(),
                detalle_log: "control:repeat_last_empty".to_string(),
                notice_dismissed: false,
            })
        }
        "forget_memory" | "memory_clear" | "clear_memory" => {
            let memoria_bin = home_dir()
                .join(".local/bin/carlos-memoria")
                .to_string_lossy()
                .into_owned();
            let argv = vec![memoria_bin, "clear".into()];
            let detail = run_mutating_cmd("carlos-memoria", &argv)?;
            Ok(action_res(
                "confirmada",
                "Olvidé nuestra conversación reciente.",
                true,
                detail,
            ))
        }
        "stop" | "cancel" => {
            let hablar_bin = home_dir()
                .join(".local/bin/hablar")
                .to_string_lossy()
                .into_owned();
            let argv = vec![hablar_bin, "stop".into()];
            let detail = run_mutating_cmd("hablar", &argv)?;
            Ok(action_res("enviada", "", true, detail))
        }
        _ => Ok(aclarar_res("Orden de control no reconocida.", "")),
    }
}

// ---------------------------------------------------------------------------
// High-level `DesktopExecutor` (`execute` & `safe_execute`)
// ---------------------------------------------------------------------------

pub struct DesktopExecutor {
    pub config: Option<AppsConfig>,
    pub dynamic_resolver: Option<Arc<dyn DynamicAppResolver>>,
    pub hypr_backend: Arc<dyn HyprBackend>,
    pub media_backend: Arc<dyn MediaBackend>,
    pub storage_handler: Option<StorageStepHandler>,
}

impl Default for DesktopExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopExecutor {
    pub fn new() -> Self {
        Self {
            config: None,
            dynamic_resolver: None,
            hypr_backend: Arc::new(RealHyprBackend),
            media_backend: Arc::new(RealMediaBackend),
            storage_handler: None,
        }
    }

    pub fn with_config(mut self, config: AppsConfig) -> Self {
        self.config = Some(config);
        self
    }

    pub fn with_dynamic_resolver(mut self, resolver: Arc<dyn DynamicAppResolver>) -> Self {
        self.dynamic_resolver = Some(resolver);
        self
    }

    pub fn with_hypr_backend(mut self, backend: Arc<dyn HyprBackend>) -> Self {
        self.hypr_backend = backend;
        self
    }

    pub fn with_media_backend(mut self, backend: Arc<dyn MediaBackend>) -> Self {
        self.media_backend = backend;
        self
    }

    pub fn with_storage_handler(mut self, handler: StorageStepHandler) -> Self {
        self.storage_handler = Some(handler);
        self
    }

    fn effective_config(&self) -> AppsConfig {
        self.config.clone().unwrap_or_else(|| load_config(None))
    }

    fn adapt_steps(&self, intent: &IntentResult, config: &AppsConfig) -> Vec<IntentStep> {
        if !intent.pasos.is_empty() {
            return intent.pasos.clone();
        }
        if intent.estado == "cancelada" {
            return vec![IntentStep {
                ruta: "control".into(),
                accion: "stop".into(),
                params: Map::new(),
            }];
        }
        if intent.accion.is_empty() {
            return Vec::new();
        }
        let arg = intent.argumento.as_str();
        let mut params = Map::new();
        match intent.accion.as_str() {
            "abre" => {
                if config.folders.contains_key(arg) {
                    params.insert("folder".into(), Value::String(arg.into()));
                    vec![IntentStep {
                        ruta: "local".into(),
                        accion: "folder_open".into(),
                        params,
                    }]
                } else {
                    params.insert("app".into(), Value::String(arg.into()));
                    params.insert("new_window".into(), Value::Bool(false));
                    vec![IntentStep {
                        ruta: "local".into(),
                        accion: "app_open".into(),
                        params,
                    }]
                }
            }
            "enfoca" => {
                params.insert("app".into(), Value::String(arg.into()));
                vec![IntentStep {
                    ruta: "local".into(),
                    accion: "app_focus".into(),
                    params,
                }]
            }
            "tab_index" => {
                if let Ok(idx) = arg.parse::<i64>() {
                    params.insert("index".into(), Value::from(idx));
                }
                vec![IntentStep {
                    ruta: "local".into(),
                    accion: "tab_index".into(),
                    params,
                }]
            }
            "workspace" => {
                if let Ok(ws) = arg.parse::<i64>() {
                    params.insert("workspace".into(), Value::from(ws));
                }
                vec![IntentStep {
                    ruta: "local".into(),
                    accion: "workspace_goto".into(),
                    params,
                }]
            }
            "tab_name" => {
                params.insert("query".into(), Value::String(arg.into()));
                vec![IntentStep {
                    ruta: "local".into(),
                    accion: "tab_name".into(),
                    params,
                }]
            }
            other => {
                if !arg.is_empty() {
                    params.insert("target".into(), Value::String(arg.into()));
                }
                vec![IntentStep {
                    ruta: "local".into(),
                    accion: other.into(),
                    params,
                }]
            }
        }
    }

    pub fn execute_step(
        &self,
        step: &IntentStep,
        config: &AppsConfig,
    ) -> Result<ActionResult, String> {
        let ruta = if step.ruta.is_empty() {
            "local"
        } else {
            step.ruta.as_str()
        };
        let action = step.accion.as_str();
        let params = &step.params;

        if ruta == "universidad_fast" || action == "universidad_fast" {
            let fast_cmd = if ruta == "universidad_fast" {
                action.to_string()
            } else {
                let c = param_str(params, &["cmd", "fast", "prompt", "kind"]);
                if c.is_empty() {
                    "universidad_fast".to_string()
                } else {
                    c
                }
            };
            return Ok(ActionResult {
                estado: "delegar".to_string(),
                mensaje_voz: String::new(),
                cerrar_notice: false,
                delegate_prompt: fast_cmd.clone(),
                delegate_route: "universidad_fast".to_string(),
                detalle_log: format!("universidad_fast:{fast_cmd}"),
                notice_dismissed: false,
            });
        }

        if matches!(ruta, "gemini_conv" | "gemini_tools" | "follow_up") {
            let p = param_str(params, &["prompt", "text"]);
            let prompt = if p.is_empty() {
                action.to_string()
            } else {
                p
            };
            return Ok(ActionResult {
                estado: "delegar".to_string(),
                mensaje_voz: String::new(),
                cerrar_notice: false,
                delegate_prompt: prompt,
                delegate_route: "follow_up".to_string(),
                detalle_log: format!("delegate:{ruta}"),
                notice_dismissed: false,
            });
        }

        if ruta == "control"
            || matches!(
                action,
                "identity"
                    | "listen_status"
                    | "no_action"
                    | "listen_off"
                    | "repeat_last"
                    | "forget_memory"
                    | "memory_clear"
                    | "clear_memory"
                    | "stop"
                    | "cancel"
            )
        {
            return handle_control(action, params);
        }

        if SHORTCUT_ACTIONS.contains(&action) {
            return handle_shortcut_with(action, params, config, self.hypr_backend.as_ref());
        }

        if matches!(action, "tab_name" | "tab_by_name") {
            let query = param_str(params, &["query", "name", "target"])
                .trim()
                .to_string();
            if query.is_empty() {
                return Ok(aclarar_res(
                    "Dime el nombre de la pestaña que quieres activar.",
                    "",
                ));
            }
            let tabs_dir_override = std::env::var("CARLOS_TABS_DIR")
                .unwrap_or_default()
                .trim()
                .to_string();
            if is_dry_dispatch() && tabs_dir_override.is_empty() {
                record_dry_dispatch("pestanas", json!({ "query": query }));
                return Ok(action_res(
                    "confirmada",
                    "",
                    true,
                    format!("dry:tab_name:{query}"),
                ));
            }
            let override_path = if tabs_dir_override.is_empty() {
                None
            } else {
                Some(Path::new(tabs_dir_override.as_str()))
            };
            let hb = Arc::clone(&self.hypr_backend);
            match tabs::activate_by_name_with_clients(&query, override_path, move || {
                hb.clients().ok()
            }) {
                Ok((st, msg)) => {
                    return Ok(action_res(&st, msg, true, format!("tab_name:{query}")));
                }
                Err(_) => {
                    return Ok(action_res(
                        "error",
                        "El puente de pestañas no está disponible.",
                        true,
                        "tab_name:bridge_error",
                    ));
                }
            }
        }

        let resolver_ref = self.dynamic_resolver.as_deref();
        match action {
            "app_focus" => {
                return handle_app_focus_with(
                    params,
                    config,
                    resolver_ref,
                    self.hypr_backend.as_ref(),
                );
            }
            "app_open" => {
                return handle_app_open_with(
                    params,
                    config,
                    resolver_ref,
                    self.hypr_backend.as_ref(),
                );
            }
            "app_open_new" => {
                let mut p2 = params.clone();
                p2.insert("new_window".to_string(), Value::Bool(true));
                return handle_app_open_with(&p2, config, resolver_ref, self.hypr_backend.as_ref());
            }
            "folder_open" => return handle_folder_open(params, config),
            "web_open" => return handle_web_open(params),
            "web_search" => return handle_web_search(params),
            "window_next" | "window_cycle" | "next_window" => {
                return handle_window_next_with(params, self.hypr_backend.as_ref());
            }
            "window_close" | "close_window" => {
                return handle_window_close_with(self.hypr_backend.as_ref());
            }
            "window_fullscreen" | "fullscreen" => {
                return handle_window_fullscreen_with(params, self.hypr_backend.as_ref());
            }
            "workspace_goto" | "workspace" => return handle_workspace_goto(params),
            "workspace_prev" | "workspace_previous" | "workspace_back" => {
                return handle_workspace_prev();
            }
            "workspace_query" | "workspace_current" | "workspace_status" => {
                return handle_workspace_query_with(self.hypr_backend.as_ref());
            }
            "window_move_ws" | "window_move_workspace" | "move_to_workspace" => {
                return handle_window_move_ws_with(params, self.hypr_backend.as_ref());
            }
            _ => {}
        }

        if action.starts_with("media_")
            || matches!(
                action,
                "play" | "pause" | "play_pause" | "next" | "previous" | "seek"
            )
        {
            return handle_media_with(action, params, self.media_backend.as_ref());
        }

        if action.starts_with("volume_") || matches!(action, "mute_output" | "unmute_output") {
            return handle_volume(action, params);
        }

        if action.starts_with("brightness_") {
            return handle_brightness(action, params);
        }

        if matches!(action, "time_now" | "time" | "date_now" | "date") {
            return Ok(handle_clock(action));
        }

        if matches!(action, "battery_status" | "battery") {
            return handle_battery(None);
        }

        if action.starts_with("mouse_") || matches!(action, "scroll" | "key_press") {
            return handle_input_device(action, params);
        }

        if let Some(storage) = &self.storage_handler {
            if let Some(res) = storage(action, params) {
                return Ok(res);
            }
        }

        if matches!(action, "meetings_local" | "reuniones_locales") {
            return Ok(handle_meetings_local(params));
        }

        Ok(aclarar_res(
            "Esa acción local aún no está disponible.",
            format!("unknown_action:{action}"),
        ))
    }

    pub fn execute(&self, intent: &IntentResult) -> Result<ActionResult, String> {
        if intent.estado == "desconocida" {
            return Ok(action_res("delegar", "", false, "desconocida"));
        }
        if intent.estado == "ambigua" {
            let msg = if intent.aclaracion.is_empty() {
                "¿Qué quieres abrir, cerrar o enfocar?".to_string()
            } else {
                intent.aclaracion.clone()
            };
            return Ok(action_res("aclarar", msg, true, "ambigua"));
        }

        let config = self.effective_config();
        let pasos = self.adapt_steps(intent, &config);

        if intent.estado == "cancelada" {
            if let Some(first) = pasos.first() {
                if !matches!(first.accion.as_str(), "" | "stop" | "cancel") {
                    return self.execute_step(first, &config);
                }
            }
            return handle_control("stop", &Map::new());
        }

        if intent.estado == "compuesta" {
            if pasos.len() < 2 {
                let msg = if intent.aclaracion.is_empty() {
                    "No entendí la segunda parte de la orden.".to_string()
                } else {
                    intent.aclaracion.clone()
                };
                return Ok(aclarar_res(msg, ""));
            }
            let first = self.execute_step(&pasos[0], &config)?;
            if matches!(first.estado.as_str(), "error" | "aclarar") {
                return Ok(first);
            }
            let step2 = &pasos[1];
            let s2_ruta = if step2.ruta.is_empty() {
                "follow_up"
            } else {
                step2.ruta.as_str()
            };
            let p_str = param_str(&step2.params, &["prompt", "text", "query"]);
            let s2_prompt = if p_str.is_empty() {
                step2.accion.clone()
            } else {
                p_str
            };
            let route = if s2_ruta == "universidad_fast" {
                "universidad_fast"
            } else {
                "follow_up"
            };
            return Ok(ActionResult {
                estado: "delegar".to_string(),
                mensaje_voz: String::new(),
                cerrar_notice: false,
                delegate_prompt: s2_prompt,
                delegate_route: route.to_string(),
                detalle_log: format!("compuesta:{}->{route}", first.detalle_log),
                notice_dismissed: false,
            });
        }

        let Some(first) = pasos.first() else {
            let msg = if intent.aclaracion.is_empty() {
                "¿Qué acción quieres realizar?".to_string()
            } else {
                intent.aclaracion.clone()
            };
            return Ok(aclarar_res(msg, ""));
        };

        self.execute_step(first, &config)
    }

    pub fn safe_execute(&self, intent: &IntentResult) -> ActionResult {
        match self.execute(intent) {
            Ok(mut res) => {
                res.notice_dismissed = maybe_dismiss_notice(&res);
                res
            }
            Err(err) => {
                let mut res = action_res("error", &err, true, format!("exception:{err}"));
                res.notice_dismissed = maybe_dismiss_notice(&res);
                res
            }
        }
    }
}

pub fn maybe_dismiss_notice(result: &ActionResult) -> bool {
    if !result.cerrar_notice {
        return false;
    }
    let Ok(state_raw) = std::env::var("ASISTENTE_STATE") else {
        return false;
    };
    let trimmed = state_raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    carlos_control::dismiss_notice(Path::new(trimmed))
}

pub fn execute(intent: &IntentResult) -> Result<ActionResult, String> {
    DesktopExecutor::new().execute(intent)
}

pub fn safe_execute(intent: &IntentResult) -> ActionResult {
    DesktopExecutor::new().safe_execute(intent)
}
