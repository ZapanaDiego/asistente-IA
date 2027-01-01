//! Plano de control fuera de banda de Carlos.
//!
//! Gestiona cancelación de peticiones en curso, estados de ejecución, señales de interrupción rápida y control seguro de sesiones sin bloquear el hilo principal.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_types::{atomic_write_0600, monotonic_ms};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const INFLIGHT_FILE: &str = "inflight.json";
const CANCELLED_RING_FILE: &str = "cancelled.json";
const INFLIGHT_LOCK: &str = "inflight.lock";
const NOTICE_FILE: &str = "notice.id";
const CANCELLED_RING_LIMIT: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelReport {
    pub cancelled: bool,
    pub req_id: String,
    pub escalated_sigkill: bool,
    pub notice_dismissed: bool,
}

struct FlockGuard {
    file: File,
}

impl FlockGuard {
    fn acquire(state_dir: &Path, exclusive: bool) -> io::Result<Self> {
        fs::create_dir_all(state_dir)?;
        let lock_path = state_dir.join(INFLIGHT_LOCK);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
        let op = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH };
        // SAFETY: valid file descriptor and flock operation.
        let rc = unsafe { libc::flock(file.as_raw_fd(), op) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { file })
    }
}

impl Drop for FlockGuard {
    fn drop(&mut self) {
        // SAFETY: valid file descriptor held by `self.file`.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn read_json_map(path: &Path) -> Value {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({}))
}

fn write_json_atomic(path: &Path, val: &Value) -> io::Result<()> {
    let mut s = serde_json::to_string(val)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    s.push('\n');
    atomic_write_0600(path, s.as_bytes())?;
    Ok(())
}

fn read_cancelled_ring(state_dir: &Path) -> Vec<String> {
    let data = read_json_map(&state_dir.join(CANCELLED_RING_FILE));
    data.get("ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn write_cancelled_ring(state_dir: &Path, ids: &[String]) -> io::Result<()> {
    let start = ids.len().saturating_sub(CANCELLED_RING_LIMIT);
    let trimmed = &ids[start..];
    write_json_atomic(&state_dir.join(CANCELLED_RING_FILE), &json!({ "ids": trimmed }))
}

/// Return `(state_char, pgrp, uid)` for `pid` from `/proc/<pid>/stat`.
fn proc_stat_info(pid: i32) -> Option<(char, i32, u32)> {
    if pid <= 0 {
        return None;
    }
    let proc_dir = format!("/proc/{pid}");
    let uid = fs::metadata(&proc_dir).ok()?.uid();
    let raw = fs::read_to_string(format!("{proc_dir}/stat")).ok()?;
    let rpar = raw.rfind(')')?;
    let fields: Vec<&str> = raw[rpar + 2..].split_whitespace().collect();
    if fields.len() < 3 {
        return None;
    }
    let state = fields[0].chars().next()?;
    let pgrp = fields[2].parse::<i32>().ok()?;
    Some((state, pgrp, uid))
}

fn is_running_state(state: char) -> bool {
    !matches!(state, 'Z' | 'X' | 'x')
}

fn scan_pgrp_members(pgid: i32) -> Vec<(i32, char, u32)> {
    if pgid <= 1 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = s.parse::<i32>() else { continue };
        if let Some((state, pgrp, uid)) = proc_stat_info(pid) {
            if pgrp == pgid {
                out.push((pid, state, uid));
            }
        }
    }
    out
}

fn kill_probe(target: i32) -> Result<(), i32> {
    // SAFETY: signal 0 only probes existence/permission.
    let rc = unsafe { libc::kill(target, 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error().raw_os_error().unwrap_or(0))
    }
}

fn target_is_alive(pid: i32, pgid: i32, use_pgid: bool) -> bool {
    if use_pgid && pgid > 1 {
        if let Err(errno) = kill_probe(-pgid) {
            if errno == libc::ESRCH {
                return false;
            }
        }
        if let Some((state, pgrp, _)) = proc_stat_info(pid) {
            if pgrp == pgid && is_running_state(state) {
                return true;
            }
        }
        return scan_pgrp_members(pgid)
            .into_iter()
            .any(|(_, state, _)| is_running_state(state));
    }
    proc_stat_info(pid)
        .map(|(state, _, _)| is_running_state(state))
        .unwrap_or(false)
}

fn send_signal(pid: i32, pgid: i32, use_pgid: bool, sig: i32, my_pid: i32) {
    // SAFETY: sending SIGTERM/SIGKILL to verified process/group owned by current user.
    unsafe {
        if use_pgid && pgid > 1 {
            libc::kill(-pgid, sig);
        } else if pid > 1 && pid != my_pid {
            libc::kill(pid, sig);
        }
    }
}

fn inspect_kill_plan(pid: i32, pgid: i32, my_uid: u32, my_pid: i32, my_pgid: i32) -> (bool, bool, bool) {
    let proc_info = proc_stat_info(pid);
    let pgrp_candidate = pgid > 1 && pgid != my_pgid;

    if let Some((state, _, uid)) = proc_info {
        if uid != my_uid {
            return (false, false, false);
        }
        let (use_pgid, has_live_group) = if pgrp_candidate {
            match kill_probe(-pgid) {
                Ok(()) => (true, true),
                Err(_) => (false, false),
            }
        } else {
            (false, false)
        };
        let should_signal = (is_running_state(state) && pid > 1 && pid != my_pid) || has_live_group;
        return (true, should_signal, use_pgid);
    }

    if pgrp_candidate {
        match kill_probe(-pgid) {
            Err(libc::ESRCH) => return (true, false, false),
            Err(libc::EPERM) => return (false, false, false),
            _ => {}
        }
        let members = scan_pgrp_members(pgid);
        if !members.is_empty() {
            if members.iter().any(|(_, _, uid)| *uid != my_uid) {
                return (false, false, false);
            }
            let has_live = members.iter().any(|(_, st, _)| is_running_state(*st));
            return (true, has_live, true);
        }
    }

    (true, false, false)
}

pub fn read_inflight(state_dir: &Path) -> Value {
    if !state_dir.is_dir() {
        return json!({});
    }
    let Ok(_guard) = FlockGuard::acquire(state_dir, false) else {
        return json!({});
    };
    read_json_map(&state_dir.join(INFLIGHT_FILE))
}

pub fn register(state_dir: &Path, req_id: &str, pid: i32, route: &str) -> io::Result<Value> {
    let req_key = req_id.trim();
    if req_key.is_empty() || pid <= 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "req_id/pid inválido"));
    }
    fs::create_dir_all(state_dir)?;
    // SAFETY: getpgid is safe for any pid.
    let pgid = unsafe {
        let g = libc::getpgid(pid);
        if g > 0 { g } else { 0 }
    };
    let payload = json!({
        "active": true,
        "req_id": req_key,
        "pid": pid,
        "pgid": pgid,
        "route": if route.is_empty() { "agy" } else { route },
        "started_ms": monotonic_ms(),
    });
    let _guard = FlockGuard::acquire(state_dir, true)?;
    write_json_atomic(&state_dir.join(INFLIGHT_FILE), &payload)?;
    let ring = read_cancelled_ring(state_dir);
    if ring.iter().any(|x| x == req_key) {
        let filtered: Vec<String> = ring.into_iter().filter(|x| x != req_key).collect();
        write_cancelled_ring(state_dir, &filtered)?;
    }
    Ok(payload)
}

pub fn clear(state_dir: &Path, req_id: &str) -> bool {
    let req_key = req_id.trim();
    if req_key.is_empty() || !state_dir.is_dir() {
        return false;
    }
    let Ok(_guard) = FlockGuard::acquire(state_dir, true) else {
        return false;
    };
    let path = state_dir.join(INFLIGHT_FILE);
    let current = read_json_map(&path);
    if current.get("active").and_then(Value::as_bool) != Some(true)
        || current.get("req_id").and_then(Value::as_str) != Some(req_key)
    {
        return false;
    }
    let updated = json!({
        "active": false,
        "req_id": req_key,
        "cancelled": false,
        "ended_ms": monotonic_ms(),
    });
    write_json_atomic(&path, &updated).is_ok()
}

pub fn is_cancelled(state_dir: &Path, req_id: &str) -> bool {
    let req_key = req_id.trim();
    if req_key.is_empty() || !state_dir.is_dir() {
        return false;
    }
    let Ok(_guard) = FlockGuard::acquire(state_dir, false) else {
        return false;
    };
    let current = read_json_map(&state_dir.join(INFLIGHT_FILE));
    if current.get("req_id").and_then(Value::as_str) == Some(req_key) {
        return current.get("cancelled").and_then(Value::as_bool) == Some(true);
    }
    read_cancelled_ring(state_dir).iter().any(|x| x == req_key)
}

pub fn dismiss_notice(state_dir: &Path) -> bool {
    let notice_path = state_dir.join(NOTICE_FILE);
    let Ok(raw) = fs::read_to_string(&notice_path) else {
        return false;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if atomic_write_0600(&notice_path, b"").is_err() {
        return false;
    }
    let Ok(nid) = trimmed.parse::<u32>() else {
        return false;
    };
    if nid == 0 {
        return false;
    }
    if std::env::var("CARLOS_SILENT_NOTIFY").ok().as_deref() != Some("1") {
        let _ = Command::new("gdbus")
            .args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.Notifications",
                "--object-path",
                "/org/freedesktop/Notifications",
                "--method",
                "org.freedesktop.Notifications.CloseNotification",
                &nid.to_string(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    true
}

fn stop_hablar() {
    if std::env::var("CARLOS_SKIP_HABLAR_STOP").ok().as_deref() == Some("1") {
        return;
    }
    let bin = std::env::var("CARLOS_HABLAR_BIN").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/usuario".into());
        format!("{home}/.local/bin/hablar")
    });
    let _ = Command::new(bin)
        .arg("stop")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn cancel(state_dir: &Path) -> CancelReport {
    let mut report = CancelReport {
        cancelled: false,
        req_id: String::new(),
        escalated_sigkill: false,
        notice_dismissed: false,
    };
    stop_hablar();

    // SAFETY: POSIX getuid/getpid/getpgid are always safe.
    let my_uid = unsafe { libc::getuid() };
    let my_pid = unsafe { libc::getpid() };
    let my_pgid = unsafe { libc::getpgid(0) };

    let mut kill_target: Option<(i32, i32, bool)> = None;
    if state_dir.is_dir() {
        if let Ok(_guard) = FlockGuard::acquire(state_dir, true) {
            let path = state_dir.join(INFLIGHT_FILE);
            let current = read_json_map(&path);
            if current.get("active").and_then(Value::as_bool) == Some(true) {
                let req_id = current
                    .get("req_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let pid = current.get("pid").and_then(Value::as_i64).unwrap_or(0) as i32;
                let pgid = current.get("pgid").and_then(Value::as_i64).unwrap_or(0) as i32;
                let (allow_mark, should_signal, use_pgid) =
                    inspect_kill_plan(pid, pgid, my_uid, my_pid, my_pgid);
                if allow_mark {
                    let updated = json!({
                        "active": false,
                        "req_id": req_id,
                        "cancelled": true,
                        "ended_ms": monotonic_ms(),
                    });
                    let _ = write_json_atomic(&path, &updated);
                    if !req_id.is_empty() {
                        let mut ring: Vec<String> = read_cancelled_ring(state_dir)
                            .into_iter()
                            .filter(|x| x != &req_id)
                            .collect();
                        ring.push(req_id.clone());
                        let _ = write_cancelled_ring(state_dir, &ring);
                    }
                    report.cancelled = true;
                    report.req_id = req_id;
                    if should_signal {
                        kill_target = Some((pid, pgid, use_pgid));
                    }
                }
            }
        }
    }

    if let Some((pid, pgid, use_pgid)) = kill_target {
        send_signal(pid, pgid, use_pgid, libc::SIGTERM, my_pid);
        let deadline = Instant::now() + Duration::from_millis(250);
        thread::sleep(Duration::from_millis(3));
        while target_is_alive(pid, pgid, use_pgid) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if target_is_alive(pid, pgid, use_pgid) {
            report.escalated_sigkill = true;
            send_signal(pid, pgid, use_pgid, libc::SIGKILL, my_pid);
            let kill_deadline = Instant::now() + Duration::from_millis(50);
            while target_is_alive(pid, pgid, use_pgid) && Instant::now() < kill_deadline {
                thread::sleep(Duration::from_millis(2));
            }
        }
    }

    report.notice_dismissed = dismiss_notice(state_dir);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    fn test_register_clear_and_cancel_ring() {
        let dir = std::env::temp_dir().join(format!("carlos_ctl_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // SAFETY: setting test-only env vars in unit test.
        unsafe {
            std::env::set_var("CARLOS_SKIP_HABLAR_STOP", "1");
            std::env::set_var("CARLOS_SILENT_NOTIFY", "1");
        }
        register(&dir, "req-1", 999_999, "agy").unwrap();
        assert!(!is_cancelled(&dir, "req-1"));
        assert!(clear(&dir, "req-1"));
        assert!(!clear(&dir, "req-1"));

        register(&dir, "req-2", 999_999, "agy").unwrap();
        let rep = cancel(&dir);
        assert!(rep.cancelled);
        assert_eq!(rep.req_id, "req-2");
        assert!(is_cancelled(&dir, "req-2"));
    }

    #[test]
    fn test_cancel_kills_process_group_fast() {
        let dir = std::env::temp_dir().join(format!("carlos_ctl_pgid_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        unsafe {
            std::env::set_var("CARLOS_SKIP_HABLAR_STOP", "1");
            std::env::set_var("CARLOS_SILENT_NOTIFY", "1");
        }
        let mut child = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        register(&dir, "req-pgid", pid, "agy").unwrap();

        let t0 = Instant::now();
        let rep = cancel(&dir);
        let elapsed = t0.elapsed().as_millis();
        let _ = child.wait();
        assert!(rep.cancelled);
        assert!(elapsed < 100, "cancel took {elapsed}ms");
    }
}
