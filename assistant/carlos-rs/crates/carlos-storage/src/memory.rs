//! Bounded local conversation memory window (10 turns, 2000 chars per side)
//! in `$ASISTENTE_STATE/memoria.json` under `flock` (`memoria.lock`) + `atomic_write_0600`.
//!
//! Port of `/home/diego/.local/bin/carlos-memoria` with zero destructive filesystem calls.

use crate::agenda::{expand_tilde, home_dir};
use carlos_types::atomic_write_0600;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const LIMIT_TURNS: usize = 10;
pub const LIMIT_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryTurn {
    pub q: String,
    pub a: String,
}

pub fn default_asistente_state_dir() -> PathBuf {
    std::env::var("ASISTENTE_STATE")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| expand_tilde(&s))
        .unwrap_or_else(|| home_dir().join(".local/state/asistente-voz"))
}

struct MemoryLockGuard {
    file: File,
}

impl MemoryLockGuard {
    fn acquire(state_dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(state_dir)?;
        let _ = fs::set_permissions(state_dir, fs::Permissions::from_mode(0o700));
        let lock_path = state_dir.join("memoria.lock");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
        // SAFETY: valid open file descriptor.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { file })
    }
}

impl Drop for MemoryLockGuard {
    fn drop(&mut self) {
        // SAFETY: valid open file descriptor.
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn sanitize_turn_text(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(LIMIT_CHARS).collect()
}

#[derive(Debug, Clone)]
pub struct ConversationMemory {
    pub state_dir: PathBuf,
}

impl Default for ConversationMemory {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ConversationMemory {
    pub fn new(state_dir: Option<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.unwrap_or_else(default_asistente_state_dir),
        }
    }

    pub fn memory_file(&self) -> PathBuf {
        self.state_dir.join("memoria.json")
    }

    pub fn read(&self) -> Vec<MemoryTurn> {
        let Ok(raw) = fs::read_to_string(self.memory_file()) else {
            return Vec::new();
        };
        let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) else {
            return Vec::new();
        };
        let mut valid: Vec<MemoryTurn> = Vec::new();
        for item in arr {
            if let Some(obj) = item.as_object() {
                if let (Some(q), Some(a)) = (
                    obj.get("q").and_then(Value::as_str),
                    obj.get("a").and_then(Value::as_str),
                ) {
                    valid.push(MemoryTurn {
                        q: q.to_string(),
                        a: a.to_string(),
                    });
                }
            }
        }
        let start = valid.len().saturating_sub(LIMIT_TURNS);
        valid[start..].to_vec()
    }

    fn save_unlocked(&self, items: &[MemoryTurn]) -> io::Result<()> {
        fs::create_dir_all(&self.state_dir)?;
        let _ = fs::set_permissions(&self.state_dir, fs::Permissions::from_mode(0o700));
        let start = items.len().saturating_sub(LIMIT_TURNS);
        let slice = &items[start..];
        let mut payload = serde_json::to_string(slice)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        payload.push('\n');
        atomic_write_0600(&self.memory_file(), payload.as_bytes())?;
        Ok(())
    }

    pub fn add(&self, question: &str, answer: &str) -> io::Result<()> {
        let _guard = MemoryLockGuard::acquire(&self.state_dir)?;
        let mut items = self.read();
        items.push(MemoryTurn {
            q: sanitize_turn_text(question),
            a: sanitize_turn_text(answer),
        });
        self.save_unlocked(&items)
    }

    pub fn clear(&self) -> io::Result<()> {
        let _guard = MemoryLockGuard::acquire(&self.state_dir)?;
        self.save_unlocked(&[])
    }

    pub fn count(&self) -> usize {
        self.read().len()
    }

    pub fn prompt(&self) -> String {
        let items = self.read();
        if items.is_empty() {
            return String::new();
        }
        let mut lines = Vec::with_capacity(items.len() + 1);
        lines.push(
            "Interacciones recientes, solo como contexto. No repitas las acciones anteriores:"
                .to_string(),
        );
        for (idx, item) in items.iter().enumerate() {
            lines.push(format!(
                "{}. Usuario: {}\n   Carlos: {}",
                idx + 1,
                item.q,
                item.a
            ));
        }
        lines.join("\n")
    }

    pub fn show(&self) -> String {
        let items = self.read();
        serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".to_string())
    }

    /// CLI compatibility entrypoint for `carlos-memoria {add Q A|prompt|clear|count|show}`.
    pub fn run_cli(&self, args: &[String]) -> Result<String, (i32, String)> {
        let action = args.first().map(String::as_str).unwrap_or("");
        match action {
            "add" if args.len() == 3 => {
                self.add(&args[1], &args[2])
                    .map(|_| String::new())
                    .map_err(|e| (1, e.to_string()))
            }
            "prompt" if args.len() == 1 => Ok(self.prompt()),
            "clear" if args.len() == 1 => self
                .clear()
                .map(|_| String::new())
                .map_err(|e| (1, e.to_string())),
            "count" if args.len() == 1 => Ok(self.count().to_string()),
            "show" if args.len() == 1 => Ok(self.show()),
            _ => Err((
                2,
                "uso: carlos-memoria {add PREGUNTA RESPUESTA|prompt|clear|count|show}".to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_bounded_window_truncation_prompt_and_clear() {
        let dir = std::env::temp_dir().join(format!("carlos_mem_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mem = ConversationMemory::new(Some(dir.clone()));
        mem.clear().unwrap();
        assert_eq!(mem.count(), 0);
        assert_eq!(mem.prompt(), "");

        // Add 12 turns -> window retains last 10 (turns 3..=12)
        for i in 1..=12 {
            let long_q = if i == 12 {
                format!("Pregunta   {i}   {}", "x".repeat(2500))
            } else {
                format!("Pregunta   {i}")
            };
            mem.add(&long_q, &format!("Respuesta   {i}")).unwrap();
        }

        assert_eq!(mem.count(), 10);
        let turns = mem.read();
        assert_eq!(turns[0].q, "Pregunta 3");
        assert_eq!(turns[0].a, "Respuesta 3");
        assert_eq!(turns[9].q.chars().count(), LIMIT_CHARS);
        assert!(turns[9].q.starts_with("Pregunta 12 xx"));

        let prompt = mem.prompt();
        assert!(prompt.starts_with(
            "Interacciones recientes, solo como contexto. No repitas las acciones anteriores:"
        ));
        assert!(prompt.contains("1. Usuario: Pregunta 3\n   Carlos: Respuesta 3"));

        let shown = mem.show();
        let parsed: Vec<MemoryTurn> = serde_json::from_str(&shown).unwrap();
        assert_eq!(parsed.len(), 10);

        // CLI runner parity
        assert_eq!(
            mem.run_cli(&["count".to_string()]).unwrap(),
            "10"
        );
        mem.run_cli(&["clear".to_string()]).unwrap();
        assert_eq!(mem.count(), 0);

        // Verify 0600 file permissions
        let mode = fs::metadata(mem.memory_file())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}
