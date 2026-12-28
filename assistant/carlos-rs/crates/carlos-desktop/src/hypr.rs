//! Cliente IPC nativo de Hyprland (Wayland).
//!
//! Descubre la sesión gráfica activa, consulta ventanas y workspaces por socket Unix y ejecuta despachos seguros en Hyprland.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

pub const ALLOWED_JSON_SUBCMDS: &[&str] = &[
    "activewindow",
    "clients",
    "workspaces",
    "activeworkspace",
    "monitors",
];

static DRY_DISPATCH_LOG: OnceLock<Mutex<Vec<Map<String, Value>>>> = OnceLock::new();

fn dry_log_mutex() -> &'static Mutex<Vec<Map<String, Value>>> {
    DRY_DISPATCH_LOG.get_or_init(|| Mutex::new(Vec::new()))
}

/// Return `true` when mutating desktop/audio/media commands must be simulated (`CARLOS_DRY_DISPATCH=1`).
pub fn is_dry_dispatch() -> bool {
    std::env::var("CARLOS_DRY_DISPATCH").ok().as_deref() == Some("1")
}

/// Record a validated dry-run operation in memory without mutating the desktop.
pub fn record_dry_dispatch(kind: &str, details: Value) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("kind".to_string(), Value::String(kind.to_string()));
    if let Some(obj) = details.as_object() {
        for (k, v) in obj {
            entry.insert(k.clone(), v.clone());
        }
    }
    if let Ok(mut guard) = dry_log_mutex().lock() {
        guard.push(entry.clone());
    }
    entry
}

/// Return a snapshot of recorded dry-dispatch operations.
pub fn get_dry_dispatch_log() -> Vec<Map<String, Value>> {
    dry_log_mutex()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// Clear the in-memory dry-dispatch log.
pub fn clear_dry_dispatch_log() {
    if let Ok(mut guard) = dry_log_mutex().lock() {
        guard.clear();
    }
}

/// POSIX shell single-quote escaping identical to Python `shlex.quote`.
pub fn shlex_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    let is_safe = s.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-' | b'_'
            )
    });
    if is_safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

/// Resolve `$XDG_RUNTIME_DIR`, defaulting to `/run/user/$UID` for systemd services.
pub fn resolve_runtime_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    // SAFETY: POSIX `getuid()` is always safe.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/run/user/{uid}"))
}

/// Resolve `HYPRLAND_INSTANCE_SIGNATURE`, inspecting `$XDG_RUNTIME_DIR/hypr/*/.socket.sock` (most recent) if needed.
pub fn resolve_hyprland_signature(runtime_dir: Option<&Path>) -> Result<String, String> {
    let owned_rdir;
    let rdir = match runtime_dir {
        Some(p) => p,
        None => {
            owned_rdir = resolve_runtime_dir();
            &owned_rdir
        }
    };
    let hypr_dir = rdir.join("hypr");
    let env_sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
        .unwrap_or_default()
        .trim()
        .to_string();

    if !env_sig.is_empty()
        && (hypr_dir.join(&env_sig).join(".socket.sock").exists() || !hypr_dir.is_dir())
    {
        return Ok(env_sig);
    }

    if hypr_dir.is_dir() {
        let mut candidates: Vec<(SystemTime, String)> = Vec::new();
        if let Ok(entries) = fs::read_dir(&hypr_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                if path.join(".socket.sock").exists() {
                    let mtime = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        candidates.push((mtime, name.to_string()));
                    }
                }
            }
        }
        if !candidates.is_empty() {
            candidates.sort_by(|a, b| b.0.cmp(&a.0));
            return Ok(candidates.remove(0).1);
        }
    }

    if !env_sig.is_empty() {
        return Ok(env_sig);
    }
    Err(format!(
        "No se encontró sesión activa de Hyprland en {}.",
        hypr_dir.display()
    ))
}

/// Resolve `WAYLAND_DISPLAY` if missing in process environment.
pub fn resolve_wayland_display(runtime_dir: Option<&Path>) -> String {
    if let Ok(raw) = std::env::var("WAYLAND_DISPLAY") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let owned_rdir;
    let rdir = match runtime_dir {
        Some(p) => p,
        None => {
            owned_rdir = resolve_runtime_dir();
            &owned_rdir
        }
    };
    if rdir.is_dir() {
        let mut candidates: Vec<(SystemTime, String)> = Vec::new();
        if let Ok(entries) = fs::read_dir(rdir) {
            for entry in entries.flatten() {
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if !name.starts_with("wayland-") || name.ends_with(".lock") {
                    continue;
                }
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                candidates.push((mtime, name.to_string()));
            }
        }
        if !candidates.is_empty() {
            candidates.sort_by(|a, b| b.0.cmp(&a.0));
            return candidates.remove(0).1;
        }
    }
    String::new()
}

/// Build environment map guaranteed to carry `XDG_RUNTIME_DIR`, `HYPRLAND_INSTANCE_SIGNATURE`, and `WAYLAND_DISPLAY`.
pub fn hypr_env() -> Result<HashMap<String, String>, String> {
    let rdir = resolve_runtime_dir();
    let sig = resolve_hyprland_signature(Some(&rdir))?;
    let mut env: HashMap<String, String> = std::env::vars().collect();
    env.insert("XDG_RUNTIME_DIR".to_string(), rdir.to_string_lossy().into_owned());
    env.insert("HYPRLAND_INSTANCE_SIGNATURE".to_string(), sig);
    let wl = resolve_wayland_display(Some(&rdir));
    if !wl.is_empty() {
        env.insert("WAYLAND_DISPLAY".to_string(), wl);
    }
    Ok(env)
}

/// Resolve Hyprland `.socket.sock` (command socket) path.
pub fn hypr_socket_path(runtime_dir: Option<&Path>) -> Result<PathBuf, String> {
    let owned_rdir;
    let rdir = match runtime_dir {
        Some(p) => p,
        None => {
            owned_rdir = resolve_runtime_dir();
            &owned_rdir
        }
    };
    let sig = resolve_hyprland_signature(Some(rdir))?;
    Ok(rdir.join("hypr").join(sig).join(".socket.sock"))
}

/// Resolve Hyprland `.socket2.sock` (event stream socket) path.
pub fn hypr_event_socket_path(runtime_dir: Option<&Path>) -> Result<PathBuf, String> {
    let owned_rdir;
    let rdir = match runtime_dir {
        Some(p) => p,
        None => {
            owned_rdir = resolve_runtime_dir();
            &owned_rdir
        }
    };
    let sig = resolve_hyprland_signature(Some(rdir))?;
    Ok(rdir.join("hypr").join(sig).join(".socket2.sock"))
}

/// Encode a string as a safe double-quoted Lua literal (byte-for-byte identical to `hypr.py::lua_quote`).
pub fn lua_quote(value: &str) -> Result<String, String> {
    if value.contains('\0') {
        return Err("Carácter nulo no permitido en expresión Lua.".to_string());
    }
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        let code = ch as u32;
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if code < 32 || code == 127 => {
                out.push_str(&format!("\\{code:03}"));
            }
            _ => out.push(ch),
        }
    }
    out.push('"');
    Ok(out)
}

/// Validate a Hyprland hexadecimal window address (`0x[0-9a-fA-F]+`).
pub fn validate_address(address: &str) -> Result<&str, String> {
    if let Some(hex) = address.strip_prefix("0x") {
        if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(address);
        }
    }
    Err("No encontré una ventana activa con dirección válida.".to_string())
}

fn is_valid_dispatcher(dispatcher: &str) -> bool {
    !dispatcher.is_empty()
        && dispatcher
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-'))
}

/// Send a raw request over Hyprland `.socket.sock` directly (`< 0.3 ms` IPC).
pub fn send_socket_command(socket_path: &Path, payload: &str) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket_path)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut resp = String::new();
    stream.read_to_string(&mut resp)?;
    Ok(resp)
}

fn hyprctl_fallback(args: &[&str], env: &HashMap<String, String>) -> Result<String, String> {
    let output = Command::new("hyprctl")
        .args(args)
        .envs(env)
        .output()
        .map_err(|e| format!("No pude ejecutar hyprctl: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(detail);
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Query Hyprland state in JSON (`j/activewindow`, `j/clients`, `j/workspaces`, `j/activeworkspace`, `j/monitors`).
/// Uses direct Unix socket IPC when available, with safe fallback to `hyprctl <subcmd> -j`.
pub fn hypr_json(subcmd: &str) -> Result<Value, String> {
    hypr_json_at(subcmd, None)
}

/// Query Hyprland state in JSON with an optional custom `runtime_dir` (useful for tests with mock Unix sockets).
pub fn hypr_json_at(subcmd: &str, runtime_dir: Option<&Path>) -> Result<Value, String> {
    if !ALLOWED_JSON_SUBCMDS.contains(&subcmd) {
        return Err(format!("Subcomando JSON de Hyprland no permitido: {subcmd:?}"));
    }

    let sock_res = hypr_socket_path(runtime_dir);
    let raw_res = match &sock_res {
        Ok(sock_path) if sock_path.exists() => {
            let wire = format!("j/{subcmd}");
            match send_socket_command(sock_path, &wire) {
                Ok(text) => Ok(text),
                Err(_) if runtime_dir.is_none() => {
                    let env = hypr_env()?;
                    hyprctl_fallback(&[subcmd, "-j"], &env)
                        .map_err(|d| format!("No pude consultar Hyprland ({subcmd}): {d}"))
                }
                Err(e) => Err(format!("No pude consultar Hyprland ({subcmd}): {e}")),
            }
        }
        _ if runtime_dir.is_none() => {
            let env = hypr_env()?;
            hyprctl_fallback(&[subcmd, "-j"], &env)
                .map_err(|d| format!("No pude consultar Hyprland ({subcmd}): {d}"))
        }
        Err(e) => Err(e.clone()),
        Ok(sock_path) => Err(format!(
            "Socket de Hyprland no existe: {}",
            sock_path.display()
        )),
    }?;

    let trimmed = raw_res.trim();
    if trimmed.is_empty() {
        return Ok(if matches!(subcmd, "activewindow" | "activeworkspace") {
            json!({})
        } else {
            json!([])
        });
    }
    serde_json::from_str(trimmed)
        .map_err(|e| format!("JSON inválido de Hyprland ({subcmd}): {e}"))
}

/// Evaluate a validated Lua expression in Hyprland, asserting an `"ok"` response.
/// Respects `CARLOS_DRY_DISPATCH=1` and records in-memory log for tests.
pub fn hypr_eval(lua_expr: &str) -> Result<(), String> {
    hypr_eval_at(lua_expr, None)
}

/// Evaluate a validated Lua expression with an optional custom `runtime_dir`.
pub fn hypr_eval_at(lua_expr: &str, runtime_dir: Option<&Path>) -> Result<(), String> {
    if lua_expr.trim().is_empty() || lua_expr.contains('\0') {
        return Err("Expresión Lua inválida para Hyprland.".to_string());
    }
    let sig = resolve_hyprland_signature(runtime_dir).unwrap_or_else(|_| "dry".to_string());
    if is_dry_dispatch() {
        record_dry_dispatch(
            "hypr_eval",
            json!({
                "lua_expr": lua_expr,
                "signature": sig,
            }),
        );
        return Ok(());
    }

    let sock_path = hypr_socket_path(runtime_dir)?;
    let output = if sock_path.exists() {
        let wire = format!("/eval {lua_expr}");
        match send_socket_command(&sock_path, &wire) {
            Ok(resp) => resp,
            Err(_) if runtime_dir.is_none() => {
                let env = hypr_env()?;
                hyprctl_fallback(&["eval", lua_expr], &env)
                    .map_err(|d| format!("Hyprland no confirmó la operación: {d}"))?
            }
            Err(e) => return Err(format!("Hyprland no confirmó la operación: {e}")),
        }
    } else if runtime_dir.is_none() {
        let env = hypr_env()?;
        hyprctl_fallback(&["eval", lua_expr], &env)
            .map_err(|d| format!("Hyprland no confirmó la operación: {d}"))?
    } else {
        return Err(format!("Socket de Hyprland no disponible: {}", sock_path.display()));
    };

    let trimmed = output.trim();
    if trimmed != "ok" {
        return Err(format!("Hyprland no confirmó la operación: {trimmed}"));
    }
    Ok(())
}

/// Dispatch a Hyprland command (`dispatch <dispatcher> [arg]`), asserting `"ok"`.
/// Respects `CARLOS_DRY_DISPATCH=1`.
pub fn hypr_dispatch(dispatcher: &str, arg: &str) -> Result<(), String> {
    hypr_dispatch_at(dispatcher, arg, None)
}

/// Dispatch a Hyprland command with an optional custom `runtime_dir`.
pub fn hypr_dispatch_at(
    dispatcher: &str,
    arg: &str,
    runtime_dir: Option<&Path>,
) -> Result<(), String> {
    if !is_valid_dispatcher(dispatcher) {
        return Err(format!("Dispatcher de Hyprland inválido: {dispatcher:?}"));
    }
    if arg.contains('\0') {
        return Err("Argumento inválido para hyprctl dispatch.".to_string());
    }
    let sig = resolve_hyprland_signature(runtime_dir).unwrap_or_else(|_| "dry".to_string());
    let mut argv = vec![
        "hyprctl".to_string(),
        "dispatch".to_string(),
        dispatcher.to_string(),
    ];
    if !arg.is_empty() {
        argv.push(arg.to_string());
    }

    if is_dry_dispatch() {
        record_dry_dispatch(
            "hypr_dispatch",
            json!({
                "argv": argv,
                "signature": sig,
            }),
        );
        return Ok(());
    }

    let sock_path = hypr_socket_path(runtime_dir)?;
    let output = if sock_path.exists() {
        let wire = if arg.is_empty() {
            format!("/dispatch {dispatcher}")
        } else {
            format!("/dispatch {dispatcher} {arg}")
        };
        match send_socket_command(&sock_path, &wire) {
            Ok(resp) => resp,
            Err(_) if runtime_dir.is_none() => {
                let env = hypr_env()?;
                let args_ref: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
                hyprctl_fallback(&args_ref, &env)
                    .map_err(|d| format!("Hyprland no confirmó dispatch {dispatcher}: {d}"))?
            }
            Err(e) => return Err(format!("Hyprland no confirmó dispatch {dispatcher}: {e}")),
        }
    } else if runtime_dir.is_none() {
        let env = hypr_env()?;
        let args_ref: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
        hyprctl_fallback(&args_ref, &env)
            .map_err(|d| format!("Hyprland no confirmó dispatch {dispatcher}: {d}"))?
    } else {
        return Err(format!("Socket de Hyprland no disponible: {}", sock_path.display()));
    };

    let trimmed = output.trim();
    if trimmed != "ok" {
        return Err(format!("Hyprland no confirmó dispatch {dispatcher}: {trimmed}"));
    }
    Ok(())
}

/// Launch `argv` under Hyprland's compositor cgroup via `hl.exec_cmd(...)`.
pub fn hypr_exec_detached(argv: &[String]) -> Result<(), String> {
    hypr_exec_detached_at(argv, None)
}

/// Launch `argv` under Hyprland's compositor cgroup with an optional custom `runtime_dir`.
pub fn hypr_exec_detached_at(argv: &[String], runtime_dir: Option<&Path>) -> Result<(), String> {
    if argv.is_empty() {
        return Err("Se requiere una lista de argumentos no vacía para lanzar aplicación.".to_string());
    }
    for item in argv {
        if item.contains('\0') {
            return Err("Argumento inválido en hypr_exec_detached.".to_string());
        }
    }
    if argv[0].trim().is_empty() {
        return Err("El ejecutable en hypr_exec_detached no puede estar vacío.".to_string());
    }

    let cmd_str = argv
        .iter()
        .map(|part| shlex_quote(part))
        .collect::<Vec<_>>()
        .join(" ");
    let lua_expr = format!("hl.exec_cmd({})", lua_quote(&cmd_str)?);

    if is_dry_dispatch() {
        let sig = resolve_hyprland_signature(runtime_dir).unwrap_or_else(|_| "dry".to_string());
        record_dry_dispatch(
            "hypr_exec_detached",
            json!({
                "argv": argv,
                "cmd": cmd_str,
                "lua_expr": lua_expr,
                "signature": sig,
            }),
        );
        return Ok(());
    }

    hypr_eval_at(&lua_expr, runtime_dir)
}

// ---------------------------------------------------------------------------
// Non-blocking `.socket2.sock` event stream reader for `carlosd`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HyprEvent {
    /// `activewindowv2>>ADDRESS` (address normalized with `0x` prefix when non-empty)
    ActiveWindowV2 { address: String },
    /// `workspacev2>>ID,NAME`
    WorkspaceV2 { id: String, name: String },
    /// `openwindow>>ADDRESS,WORKSPACE,CLASS,TITLE`
    OpenWindow {
        address: String,
        workspace: String,
        class: String,
        title: String,
    },
    /// `closewindow>>ADDRESS`
    CloseWindow { address: String },
    /// Any other Hyprland IPC event `EVENT>>DATA`
    Other { name: String, data: String },
}

fn normalize_event_addr(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.starts_with("0x") {
        trimmed.to_string()
    } else {
        format!("0x{trimmed}")
    }
}

/// Parse a single Hyprland `.socket2.sock` event line (`EVENT>>DATA`).
pub fn parse_hypr_event_line(line: &str) -> Option<HyprEvent> {
    let clean = line.trim_end_matches(&['\r', '\n'][..]);
    let (name, data) = clean.split_once(">>")?;
    match name {
        "activewindowv2" => Some(HyprEvent::ActiveWindowV2 {
            address: normalize_event_addr(data),
        }),
        "workspacev2" => {
            let (id, ws_name) = data.split_once(',').unwrap_or((data, data));
            Some(HyprEvent::WorkspaceV2 {
                id: id.trim().to_string(),
                name: ws_name.trim().to_string(),
            })
        }
        "openwindow" => {
            let mut parts = data.splitn(4, ',');
            let addr = parts.next().unwrap_or("");
            let ws = parts.next().unwrap_or("");
            let cls = parts.next().unwrap_or("");
            let title = parts.next().unwrap_or("");
            Some(HyprEvent::OpenWindow {
                address: normalize_event_addr(addr),
                workspace: ws.trim().to_string(),
                class: cls.trim().to_string(),
                title: title.to_string(),
            })
        }
        "closewindow" => Some(HyprEvent::CloseWindow {
            address: normalize_event_addr(data),
        }),
        other => Some(HyprEvent::Other {
            name: other.to_string(),
            data: data.to_string(),
        }),
    }
}

/// Non-blocking line-buffered event reader attached to Hyprland's `.socket2.sock`.
pub struct HyprEventReader {
    reader: BufReader<UnixStream>,
    line_buf: String,
}

impl HyprEventReader {
    /// Connect to the active Hyprland `.socket2.sock` in non-blocking mode.
    pub fn connect(runtime_dir: Option<&Path>) -> Result<Self, String> {
        let path = hypr_event_socket_path(runtime_dir)?;
        Self::connect_path(&path).map_err(|e| {
            format!(
                "No pude conectar a socket2 de Hyprland ({}): {e}",
                path.display()
            )
        })
    }

    /// Connect to an explicit `.socket2.sock` path in non-blocking mode.
    pub fn connect_path(path: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        stream.set_nonblocking(true)?;
        Ok(Self {
            reader: BufReader::new(stream),
            line_buf: String::new(),
        })
    }

    /// Poll all complete event lines currently available without blocking.
    /// Returns `Ok(events)` (empty when `WouldBlock`) or `Err` on fatal I/O errors.
    pub fn poll_events(&mut self) -> io::Result<Vec<HyprEvent>> {
        let mut events = Vec::new();
        loop {
            match self.reader.read_line(&mut self.line_buf) {
                Ok(0) => break,
                Ok(_) => {
                    if self.line_buf.ends_with('\n') {
                        if let Some(ev) = parse_hypr_event_line(&self.line_buf) {
                            events.push(ev);
                        }
                        self.line_buf.clear();
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(events)
    }
}
