//! Ejecutor no bloqueante de trabajos en segundo plano.
//!
//! Registra y supervisa tareas largas (como descargas o resúmenes) en `jobs.json` con escritura atómica protegida por `flock`.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_types::{atomic_write_0600, monotonic_ms, JobRecord};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

const JOBS_FILE: &str = "jobs.json";
const JOBS_LOCK: &str = "jobs.lock";
const JOBS_RING_LIMIT: usize = 20;
const DEFAULT_JOB_MODEL: &str = "gemini-4-hydrogen-high";

struct FlockGuard {
    file: File,
}

impl FlockGuard {
    fn acquire(state_dir: &Path, exclusive: bool) -> io::Result<Self> {
        fs::create_dir_all(state_dir)?;
        let lock_path = state_dir.join(JOBS_LOCK);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
        let op = if exclusive { libc::LOCK_EX } else { libc::LOCK_SH };
        // SAFETY: valid fd and flock op.
        if unsafe { libc::flock(file.as_raw_fd(), op) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { file })
    }
}

impl Drop for FlockGuard {
    fn drop(&mut self) {
        // SAFETY: valid fd.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn read_jobs_unlocked(state_dir: &Path) -> Vec<JobRecord> {
    fs::read_to_string(state_dir.join(JOBS_FILE))
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<JobRecord>>(&raw).ok())
        .unwrap_or_default()
}

fn write_jobs_unlocked(state_dir: &Path, jobs: &[JobRecord]) -> io::Result<()> {
    let start = jobs.len().saturating_sub(JOBS_RING_LIMIT);
    let mut s = serde_json::to_string_pretty(&jobs[start..])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    s.push('\n');
    atomic_write_0600(&state_dir.join(JOBS_FILE), s.as_bytes())?;
    Ok(())
}

fn notify(title: &str, body: &str) {
    if std::env::var("CARLOS_SILENT_NOTIFY").ok().as_deref() == Some("1") {
        return;
    }
    let _ = Command::new("notify-send")
        .args(["-a", "Carlos", title, body])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub struct BackgroundJobRunner {
    drive_checker: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl Default for BackgroundJobRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl BackgroundJobRunner {
    pub fn new() -> Self {
        Self { drive_checker: None }
    }

    pub fn with_drive_checker<F>(f: F) -> Self
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        Self {
            drive_checker: Some(Box::new(f)),
        }
    }

    pub fn check_drive_readonly(&self) -> bool {
        if let Some(ref f) = self.drive_checker {
            return f();
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/home/usuario".into());
        let out = Command::new(format!("{home}/.local/bin/carlos-universidad"))
            .arg("estado")
            .output();
        let Ok(o) = out else { return false };
        if !o.status.success() {
            return false;
        }
        serde_json::from_slice::<Value>(&o.stdout)
            .ok()
            .and_then(|v| v.get("drive_readonly").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    pub fn start_job(
        &self,
        state_dir: &Path,
        prompt: &str,
        course: &str,
        needs_drive: bool,
        dry_run: bool,
    ) -> io::Result<JobRecord> {
        let now = monotonic_ms();
        let job_id = format!("job-{:x}", now & 0xffff_ffff);

        if needs_drive && !self.check_drive_readonly() {
            let rec = JobRecord {
                job_id,
                status: "failed".into(),
                prompt: prompt.to_string(),
                created_ms: now,
                updated_ms: now,
                pid: 0,
                pgid: 0,
                output_path: String::new(),
                summary: String::new(),
                error: "Falta permiso de lectura en Google Drive para descargar materiales de Classroom. Ejecuta una vez: carlos-universidad autorizar.".into(),
            };
            let _g = FlockGuard::acquire(state_dir, true)?;
            let mut jobs = read_jobs_unlocked(state_dir);
            jobs.push(rec.clone());
            write_jobs_unlocked(state_dir, &jobs)?;
            return Ok(rec);
        }

        let rec = JobRecord {
            job_id: job_id.clone(),
            status: if dry_run { "queued" } else { "running" }.into(),
            prompt: prompt.to_string(),
            created_ms: now,
            updated_ms: now,
            pid: 0,
            pgid: 0,
            output_path: String::new(),
            summary: if course.is_empty() {
                String::new()
            } else {
                format!("Curso: {course}")
            },
            error: String::new(),
        };
        {
            let _g = FlockGuard::acquire(state_dir, true)?;
            let mut jobs = read_jobs_unlocked(state_dir);
            jobs.push(rec.clone());
            write_jobs_unlocked(state_dir, &jobs)?;
        }
        Ok(rec)
    }

    /// Execute the worker synchronously (called inside detached setsid worker process).
    pub fn run_worker(&self, state_dir: &Path, job_id: &str) -> io::Result<JobRecord> {
        let mut rec = self
            .list_jobs(state_dir, JOBS_RING_LIMIT)
            .into_iter()
            .find(|j| j.job_id == job_id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("Job no encontrado: {job_id}")))?;

        let agy_bin = std::env::var("CARLOS_AGY_BIN").unwrap_or_else(|_| "agy".into());
        let model = std::env::var("CARLOS_JOB_MODEL").unwrap_or_else(|_| DEFAULT_JOB_MODEL.into());
        let full_prompt = format!(
            "[MODO VOZ · TAREA EN SEGUNDO PLANO] Usa las herramientas locales disponibles.\n\nPedido de Diego:\n{}",
            rec.prompt
        );

        let mut cmd = Command::new(&agy_bin);
        cmd.args([
            "--output-format",
            "json",
            "--model",
            &model,
            "--disable-slash-commands",
            "--print-timeout",
            "600s",
            &format!("--print={full_prompt}"),
        ])
        .env("CARLOS_VOICE_MODE", "1")
        .process_group(0);

        match cmd.output() {
            Ok(out) if out.status.success() => {
                let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let resp = serde_json::from_str::<Value>(&raw)
                    .ok()
                    .and_then(|v| {
                        v.get("response")
                            .and_then(Value::as_str)
                            .or_else(|| v.get("result").and_then(|r| r.get("response")).and_then(Value::as_str))
                            .map(str::to_string)
                    })
                    .unwrap_or(raw);
                let _ = atomic_write_0600(&state_dir.join("ultima-respuesta.txt"), format!("{resp}\n").as_bytes());
                rec.status = "completed".into();
                rec.updated_ms = monotonic_ms();
                rec.summary = resp.chars().take(300).collect();
                notify("Carlos · Tarea completada", &rec.summary);
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                rec.status = "failed".into();
                rec.updated_ms = monotonic_ms();
                rec.error = if err.is_empty() {
                    format!("agy rc={:?}", out.status.code())
                } else {
                    err.chars().take(500).collect()
                };
                notify("Carlos · Tarea fallida", &rec.error);
            }
            Err(e) => {
                rec.status = "failed".into();
                rec.updated_ms = monotonic_ms();
                rec.error = e.to_string();
                notify("Carlos · Tarea fallida", &rec.error);
            }
        }

        let _g = FlockGuard::acquire(state_dir, true)?;
        let mut jobs = read_jobs_unlocked(state_dir);
        if let Some(slot) = jobs.iter_mut().find(|j| j.job_id == rec.job_id) {
            *slot = rec.clone();
        } else {
            jobs.push(rec.clone());
        }
        write_jobs_unlocked(state_dir, &jobs)?;
        Ok(rec)
    }

    pub fn list_jobs(&self, state_dir: &Path, limit: usize) -> Vec<JobRecord> {
        let Ok(_g) = FlockGuard::acquire(state_dir, false) else {
            return Vec::new();
        };
        let jobs = read_jobs_unlocked(state_dir);
        let start = jobs.len().saturating_sub(limit.max(1));
        jobs[start..].to_vec()
    }

    pub fn format_status(&self, state_dir: &Path) -> String {
        let jobs = self.list_jobs(state_dir, 3);
        let Some(latest) = jobs.last() else {
            return "No tienes tareas en segundo plano registradas.".into();
        };
        match latest.status.as_str() {
            "running" => format!("Tu última tarea ({}) sigue ejecutándose en segundo plano.", latest.job_id),
            "completed" => format!("Tu última tarea ({}) terminó: {}", latest.job_id, latest.summary),
            "failed" => format!("Tu última tarea ({}) falló: {}", latest.job_id, latest.error),
            other => format!("Tu última tarea ({}) está en estado {other}.", latest.job_id),
        }
    }
}
