//! Demonio de sesión ultraligero `carlosd`.
//!
//! Escucha en socket Unix abstracto (`\0carlosd-<uid>`) para atender órdenes rápidas en memoria sin costo de arranque repetido.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_nlu::onnx_nlu::OnnxSemanticMatcher;
use carlos_nlu::rules;
use carlos_types::monotonic_ms;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::{Duration, Instant};

const IDLE_UNLOAD_SECS: u64 = 600;

fn abstract_socket_name() -> Vec<u8> {
    // SAFETY: getuid is always safe.
    let uid = unsafe { libc::getuid() };
    format!("carlosd-{uid}").into_bytes()
}

fn verify_peer_uid(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: valid fd and ucred pointer.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if rc != 0 {
        return false;
    }
    let my_uid = unsafe { libc::getuid() };
    cred.uid == my_uid
}

fn handle_request(
    req: &Value,
    matcher: &mut OnnxSemanticMatcher,
    last_onnx_use: &mut Option<Instant>,
    started_ms: u64,
) -> Value {
    let op = req.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "ping" => json!({
            "ok": true,
            "pong": true,
            "pid": std::process::id(),
            "uptime_ms": monotonic_ms().saturating_sub(started_ms),
        }),
        "status" => json!({
            "ok": true,
            "pid": std::process::id(),
            "onnx_available": matcher.is_available(),
            "onnx_loaded": matcher.is_loaded(),
            "uptime_ms": monotonic_ms().saturating_sub(started_ms),
        }),
        "classify" => {
            let text = req.get("text").and_then(Value::as_str).unwrap_or("");
            let intent = rules::classify(text);
            json!({ "ok": true, "intent": intent })
        }
        "nlu_semantic" => {
            let text = req.get("text").and_then(Value::as_str).unwrap_or("");
            *last_onnx_use = Some(Instant::now());
            match matcher.match_text(text) {
                Ok(m) => json!({ "ok": true, "match": m }),
                Err(e) => json!({ "ok": false, "error": e }),
            }
        }
        _ => json!({ "ok": false, "error": format!("Operación desconocida: {op}") }),
    }
}

fn main() {
    let addr = match SocketAddr::from_abstract_name(abstract_socket_name()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("carlosd: error creando dirección abstracta: {e}");
            std::process::exit(1);
        }
    };
    let listener = match UnixListener::bind_addr(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("carlosd: no pude abrir socket abstracto: {e}");
            std::process::exit(1);
        }
    };
    let _ = listener.set_nonblocking(true);

    let started_ms = monotonic_ms();
    let mut matcher = OnnxSemanticMatcher::new(None, None);
    let mut last_onnx_use: Option<Instant> = None;

    loop {
        if matcher.is_loaded() {
            if let Some(t) = last_onnx_use {
                if t.elapsed() >= Duration::from_secs(IDLE_UNLOAD_SECS) {
                    matcher.unload();
                    last_onnx_use = None;
                }
            }
        }

        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                if !verify_peer_uid(&stream) {
                    continue;
                }
                let mut line = String::new();
                if let Ok(mut reader) = stream.try_clone().map(BufReader::new) {
                    if reader.read_line(&mut line).is_ok() && !line.trim().is_empty() {
                        let resp = match serde_json::from_str::<Value>(&line) {
                            Ok(req) => handle_request(&req, &mut matcher, &mut last_onnx_use, started_ms),
                            Err(e) => json!({ "ok": false, "error": format!("JSON inválido: {e}") }),
                        };
                        if let Ok(s) = serde_json::to_string(&resp) {
                            let _ = writeln!(stream, "{s}");
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}
