//! Escritura atómica portable con bloqueo exclusivo `fs2` (`atomic`).
//!
//! Garantiza actualizaciones seguras de `.md`, `.txt` y `.json` en Linux y Windows sin borrar ni
//! truncar archivos directamente, cumpliendo la política estricta de `clippy.toml`.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use fs2::FileExt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;

/// Escribe `content` de forma atómica usando bloqueo exclusivo en `.lock`, archivo `.tmp.<pid>` y `rename`.
pub fn write_atomic_locked(path: &Path, content: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let lock_path = path.with_extension("lock");
    let lock_file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)?;
    lock_file.lock_exclusive()?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        let mut tmp = File::create(&tmp_path)?;
        tmp.write_all(content)?;
        tmp.sync_all()?;
        drop(tmp);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();

    let _ = lock_file.unlock();
    write_res
}
