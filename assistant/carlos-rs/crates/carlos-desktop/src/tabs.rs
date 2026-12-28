//! Puente Native Messaging para pestañas del navegador.
//!
//! Se comunica por socket Unix con la extensión WebExtension de Zen/Firefox para listar, cambiar o cerrar pestañas abiertas.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use crate::hypr;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use unicode_normalization::UnicodeNormalization;

pub const MAX_FRAME: usize = 1_048_576;

pub const BROWSER_CLASSES: &[&str] = &[
    "zen",
    "zen-browser",
    "zen-alpha",
    "zen-beta",
    "app.zen_browser.zen",
    "firefox",
    "org.mozilla.firefox",
    "firefox-esr",
    "brave-browser",
    "brave",
    "chromium",
    "google-chrome",
    "librewolf",
];

fn wake_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:oye[, ]+|hola[, ]+)?carlos(?:[, ]+|$)").unwrap())
}

/// Normalize tab queries/titles identically to `intenciones.normalize` used by `pestanas.py`:
/// NFD accent folding, lowercase, punctuation stripped (preserving internal dots in hostnames like `mail.google.com`),
/// and leading wake-phrase removed.
pub fn normalize_tab_text(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    for ch in text.nfd() {
        if !unicode_normalization::char::is_combining_mark(ch) {
            for lc in ch.to_lowercase() {
                stripped.push(lc);
            }
        }
    }

    let chars: Vec<char> = stripped.chars().collect();
    let mut cleaned = String::with_capacity(chars.len());
    for (i, &ch) in chars.iter().enumerate() {
        let is_punct = matches!(
            ch,
            ',' | ';'
                | ':'
                | '¡'
                | '!'
                | '¿'
                | '?'
                | '…'
                | '"'
                | '\''
                | '«'
                | '»'
                | '('
                | ')'
                | '['
                | ']'
                | '—'
                | '–'
        );
        if is_punct {
            cleaned.push(' ');
        } else if ch == '.' {
            let prev_alnum = i > 0 && chars[i - 1].is_ascii_alphanumeric();
            let next_alnum = i + 1 < chars.len() && chars[i + 1].is_ascii_alphanumeric();
            if prev_alnum && next_alnum {
                cleaned.push('.');
            } else {
                cleaned.push(' ');
            }
        } else {
            cleaned.push(ch);
        }
    }

    let trimmed = cleaned.trim_matches(&[' ', '\t', '\r', '\n', '-'][..]);
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    wake_prefix_re().replace(&collapsed, "").trim().to_string()
}

/// Resolve per-instance socket directory (`$CARLOS_TABS_DIR` or `$XDG_RUNTIME_DIR/carlos/tabs`) with `0o700` mode.
pub fn resolve_tabs_dir(tabs_dir: Option<&Path>) -> io::Result<PathBuf> {
    let base = match tabs_dir {
        Some(p) => p.to_path_buf(),
        None => {
            let env_dir = std::env::var("CARLOS_TABS_DIR").unwrap_or_default();
            let trimmed = env_dir.trim();
            if !trimmed.is_empty() {
                PathBuf::from(trimmed)
            } else {
                hypr::resolve_runtime_dir().join("carlos").join("tabs")
            }
        }
    };
    fs::create_dir_all(&base)?;
    let _ = fs::set_permissions(&base, fs::Permissions::from_mode(0o700));
    Ok(base)
}

/// Resolve `<tabs_dir>/<pid>.sock` for the current or specified PID.
pub fn instance_socket_path(tabs_dir: Option<&Path>, pid: Option<u32>) -> io::Result<PathBuf> {
    let dir = resolve_tabs_dir(tabs_dir)?;
    let p = pid.unwrap_or_else(std::process::id);
    Ok(dir.join(format!("{p}.sock")))
}

/// Read a Native Messaging JSON object frame (`u32` little-endian length prefix, `1..=MAX_FRAME`).
pub fn read_frame<R: Read>(stream: &mut R) -> io::Result<Map<String, Value>> {
    let mut hdr = [0u8; 4];
    let mut read_hdr = 0usize;
    while read_hdr < 4 {
        match stream.read(&mut hdr[read_hdr..]) {
            Ok(0) => {
                if read_hdr == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "EOF"));
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Encabezado incompleto.",
                ));
            }
            Ok(n) => read_hdr += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }

    let size = u32::from_le_bytes(hdr) as usize;
    if size == 0 || size > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Mensaje fuera de tamaño.",
        ));
    }

    let mut data = vec![0u8; size];
    stream.read_exact(&mut data).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            io::Error::new(io::ErrorKind::InvalidData, "Mensaje incompleto.")
        } else {
            e
        }
    })?;

    let parsed: Value = serde_json::from_slice(&data)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Se esperaba un objeto.",
        )),
    }
}

/// Write a Native Messaging JSON object frame (`u32` little-endian length prefix, `<= MAX_FRAME`).
pub fn write_frame<W: Write>(stream: &mut W, data: &Map<String, Value>) -> io::Result<()> {
    let body = serde_json::to_vec(&Value::Object(data.clone()))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if body.is_empty() || body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Mensaje fuera de tamaño.",
        ));
    }
    let len_bytes = (body.len() as u32).to_le_bytes();
    stream.write_all(&len_bytes)?;
    stream.write_all(&body)?;
    stream.flush()
}

/// Verify peer UID via `getsockopt(SOL_SOCKET, SO_PEERCRED)` (`uid == getuid()`).
pub fn verify_peer_fd(fd: i32) -> io::Result<()> {
    // SAFETY: calling POSIX `getsockopt(SOL_SOCKET, SO_PEERCRED)` with valid `libc::ucred` struct size.
    unsafe {
        let mut cred = libc::ucred {
            pid: 0,
            uid: u32::MAX,
            gid: u32::MAX,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        );
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        let my_uid = libc::getuid();
        if cred.uid != my_uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Usuario distinto al dueño de la sesión.",
            ));
        }
    }
    Ok(())
}

/// Verify peer UID on a `UnixStream`.
pub fn verify_peer(peer: &UnixStream) -> io::Result<()> {
    verify_peer_fd(peer.as_raw_fd())
}

fn poll_readable(fd: i32, timeout_ms: i32) -> io::Result<bool> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: valid single `pollfd` passed to `libc::poll`.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(rc > 0);
    }
}

/// Serve Native Messaging host over custom I/O fds/streams (testable core for `serve_native_host`).
pub fn serve_native_host_io<R, W>(
    tabs_dir: Option<&Path>,
    pid: Option<u32>,
    stdin_fd: i32,
    mut host_in: R,
    mut host_out: W,
) -> io::Result<()>
where
    R: Read,
    W: Write,
{
    let sock_path = instance_socket_path(tabs_dir, pid)?;
    let listener = UnixListener::bind(&sock_path)?;
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600))?;

    let listener_fd = listener.as_raw_fd();
    loop {
        let mut pfds = [
            libc::pollfd {
                fd: listener_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stdin_fd,
                events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
                revents: 0,
            },
        ];

        // SAFETY: valid 2-element `pollfd` array passed to `libc::poll`.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }

        // If browser closed stdin or sent unexpected unsolicited input, exit cleanly like `pestanas.py`.
        if pfds[1].revents != 0 {
            return Ok(());
        }

        if (pfds[0].revents & libc::POLLIN) != 0 {
            let Ok((mut peer, _)) = listener.accept() else {
                continue;
            };
            let handle_res = (|| -> io::Result<bool> {
                verify_peer(&peer)?;
                peer.set_read_timeout(Some(Duration::from_secs(3)))?;
                peer.set_write_timeout(Some(Duration::from_secs(3)))?;
                let message = read_frame(&mut peer)?;
                let op = message
                    .get("operation")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !matches!(op, "list" | "activate") {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Operación desconocida.",
                    ));
                }
                write_frame(&mut host_out, &message)?;
                if !poll_readable(stdin_fd, 3_000)? {
                    return Ok(false);
                }
                let reply = read_frame(&mut host_in)?;
                write_frame(&mut peer, &reply)?;
                Ok(true)
            })();

            if let Ok(false) = handle_res {
                return Ok(());
            }
        }
    }
}

/// Serve Native Messaging host on `stdin`/`stdout` + `$XDG_RUNTIME_DIR/carlos/tabs/<pid>.sock` (`0o600`).
pub fn serve_native_host(tabs_dir: Option<&Path>) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let stdin_lock = stdin.lock();
    let stdin_fd = stdin_lock.as_raw_fd();
    let stdout_lock = stdout.lock();
    serve_native_host_io(tabs_dir, None, stdin_fd, stdin_lock, stdout_lock)
}

/// Send a framed request to a per-instance browser tab socket and verify `SO_PEERCRED`.
pub fn request_socket(
    sock_path: &Path,
    data: &Map<String, Value>,
    timeout: Duration,
) -> Result<Map<String, Value>, String> {
    let mut peer =
        UnixStream::connect(sock_path).map_err(|e| format!("Error conectando socket: {e}"))?;
    let _ = peer.set_read_timeout(Some(timeout));
    let _ = peer.set_write_timeout(Some(timeout));
    verify_peer(&peer).map_err(|e| e.to_string())?;
    write_frame(&mut peer, data).map_err(|e| e.to_string())?;
    let response = read_frame(&mut peer).map_err(|e| e.to_string())?;
    if let Some(err_val) = response.get("error") {
        let err_str = err_val
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| err_val.to_string());
        if !err_str.is_empty() && !err_val.is_null() && err_val != &Value::Bool(false) {
            return Err(err_str);
        }
    }
    Ok(response)
}

/// Query all live browser instances in `$XDG_RUNTIME_DIR/carlos/tabs/*.sock` (0 `unlink`/`remove_file`).
pub fn list_all_tabs(tabs_dir: Option<&Path>) -> io::Result<Vec<Map<String, Value>>> {
    let base = resolve_tabs_dir(tabs_dir)?;
    let mut sock_paths: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&base)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("sock") {
            sock_paths.push(path);
        }
    }
    sock_paths.sort();

    let mut req = Map::new();
    req.insert("operation".to_string(), Value::String("list".to_string()));

    let mut all_tabs = Vec::new();
    for sock_path in sock_paths {
        let Ok(resp) = request_socket(&sock_path, &req, Duration::from_secs(2)) else {
            // Ignore stale/dead sockets without unlinking (strictly compliant with clippy.toml).
            continue;
        };
        if let Some(tabs) = resp.get("tabs").and_then(Value::as_array) {
            for tab in tabs {
                if let Some(obj) = tab.as_object() {
                    let mut entry = obj.clone();
                    entry.insert(
                        "_sock_path".to_string(),
                        Value::String(sock_path.to_string_lossy().into_owned()),
                    );
                    all_tabs.push(entry);
                }
            }
        }
    }
    Ok(all_tabs)
}

/// Filter non-incognito tabs whose normalized `title` or `url_host` contains the normalized `query`.
pub fn select_tabs(tabs: &[Map<String, Value>], query: &str) -> Vec<Map<String, Value>> {
    let q = normalize_tab_text(query);
    if q.is_empty() {
        return Vec::new();
    }
    tabs.iter()
        .filter(|tab| {
            let incognito = tab
                .get("incognito")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if incognito {
                return false;
            }
            let title = tab.get("title").and_then(Value::as_str).unwrap_or("");
            let host = tab.get("url_host").and_then(Value::as_str).unwrap_or("");
            normalize_tab_text(title).contains(&q) || normalize_tab_text(host).contains(&q)
        })
        .cloned()
        .collect()
}

/// Focus the matching browser window among Hyprland `clients` (respects `CARLOS_DRY_DISPATCH=1`).
pub fn focus_browser_window_hypr_with_clients(
    clients: &[Value],
    title: &str,
    url_host: &str,
) -> Result<bool, String> {
    let mut browsers: Vec<&Map<String, Value>> = Vec::new();
    for win in clients {
        let Some(obj) = win.as_object() else {
            continue;
        };
        if obj.get("mapped").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let cls = obj
            .get("class")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| obj.get("initialClass").and_then(Value::as_str))
            .unwrap_or("")
            .to_lowercase();
        let addr = obj.get("address").and_then(Value::as_str).unwrap_or("");
        if BROWSER_CLASSES.contains(&cls.as_str()) && !addr.is_empty() {
            browsers.push(obj);
        }
    }
    if browsers.is_empty() {
        return Ok(false);
    }

    let norm_title = normalize_tab_text(title);
    let norm_host = normalize_tab_text(url_host);
    let mut chosen: Option<&Map<String, Value>> = None;
    for win in &browsers {
        let wtitle = normalize_tab_text(win.get("title").and_then(Value::as_str).unwrap_or(""));
        if (!norm_title.is_empty() && wtitle.contains(&norm_title))
            || (!norm_host.is_empty() && wtitle.contains(&norm_host))
        {
            chosen = Some(*win);
            break;
        }
    }
    let chosen = chosen.unwrap_or(browsers[0]);
    let raw_addr = chosen.get("address").and_then(Value::as_str).unwrap_or("");
    let addr = hypr::validate_address(raw_addr)?;
    hypr::hypr_eval(&format!(
        "hl.dispatch(hl.dsp.focus({{window = \"address:{addr}\"}}))"
    ))?;
    Ok(true)
}

/// Bring the matching Zen/Firefox window to front in Hyprland (respects `CARLOS_DRY_DISPATCH=1`).
pub fn focus_browser_window_hypr(title: &str, url_host: &str) -> bool {
    let Ok(Value::Array(clients)) = hypr::hypr_json("clients") else {
        return false;
    };
    focus_browser_window_hypr_with_clients(&clients, title, url_host).unwrap_or(false)
}

/// Activate a tab by name using a customizable client list fetcher (for deterministic unit testing).
pub fn activate_by_name_with_clients<F>(
    query: &str,
    tabs_dir: Option<&Path>,
    fetch_clients: F,
) -> Result<(String, String), String>
where
    F: FnOnce() -> Option<Vec<Value>>,
{
    let tabs = list_all_tabs(tabs_dir).map_err(|e| e.to_string())?;
    let matches = select_tabs(&tabs, query);
    if matches.is_empty() {
        return Ok((
            "aclarar".to_string(),
            "No encontré una pestaña que coincida.".to_string(),
        ));
    }
    if matches.len() >= 2 {
        let titles: Vec<String> = matches
            .iter()
            .take(3)
            .map(|m| {
                m.get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        m.get("url_host")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                    })
                    .unwrap_or("pestaña")
                    .trim()
                    .to_string()
            })
            .collect();
        return Ok((
            "aclarar".to_string(),
            format!(
                "Encontré varias pestañas: {}. ¿Cuál quieres?",
                titles.join("; ")
            ),
        ));
    }

    let tab = &matches[0];
    let sock_path = tab
        .get("_sock_path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "No se encontró el socket de la instancia del navegador.".to_string())?;

    let req_val = json!({
        "operation": "activate",
        "tabId": tab.get("id").cloned().unwrap_or(Value::Null),
        "windowId": tab.get("windowId").cloned().unwrap_or(Value::Null),
        "title": tab.get("title").and_then(Value::as_str).unwrap_or(""),
        "url_host": tab.get("url_host").and_then(Value::as_str).unwrap_or(""),
    });
    let req_map = req_val.as_object().cloned().unwrap_or_default();
    let response = request_socket(Path::new(sock_path), &req_map, Duration::from_secs(2))?;
    if response.get("active").and_then(Value::as_bool) != Some(true) {
        return Err("El navegador no confirmó la pestaña activa.".to_string());
    }

    let btitle = response
        .get("browser_title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| tab.get("title").and_then(Value::as_str))
        .unwrap_or("");
    let uhost = tab.get("url_host").and_then(Value::as_str).unwrap_or("");

    if let Some(clients) = fetch_clients() {
        let _ = focus_browser_window_hypr_with_clients(&clients, btitle, uhost);
    }

    Ok(("confirmada".to_string(), String::new()))
}

/// Find and activate a browser tab across all live instances, then focus its Hyprland window.
pub fn activate_by_name(query: &str, tabs_dir: Option<&Path>) -> Result<(String, String), String> {
    activate_by_name_with_clients(query, tabs_dir, || match hypr::hypr_json("clients") {
        Ok(Value::Array(arr)) => Some(arr),
        _ => None,
    })
}
