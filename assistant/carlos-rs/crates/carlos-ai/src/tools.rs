//! Herramientas seguras con escritura idempotente.
//!
//! Implementa escritura atómica con verificación SHA-256, validación de rutas y controles de confirmación antes de ejecutar acciones sensibles.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_types::atomic_write_0600;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub const PENDING_CLICK_TTL_SECS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveOutcome {
    pub status: String,
    pub path: String,
    pub sha256: String,
    pub written: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingVisualClick {
    pub active: bool,
    pub label: String,
    pub x: i32,
    pub y: i32,
    pub window_address: String,
    pub window_class: String,
    pub expires_at: u64,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn save_idempotent(path: &Path, data: &str, overwrite: bool) -> Result<SaveOutcome, String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err("El destino no puede ser un enlace simbólico.".into());
        }
    }
    let bytes = data.as_bytes();
    let digest = sha256_hex(bytes);

    if path.exists() {
        let existing = fs::read(path).map_err(|e| format!("No pude leer destino: {e}"))?;
        if sha256_hex(&existing) == digest {
            return Ok(SaveOutcome {
                status: "idempotent".into(),
                path: path.display().to_string(),
                sha256: digest,
                written: false,
            });
        }
        if !overwrite {
            return Err("El destino ya contiene otro archivo.".into());
        }
    }

    atomic_write_0600(path, bytes).map_err(|e| format!("Error escribiendo archivo: {e}"))?;
    let verified = fs::read(path).map_err(|e| format!("No pude verificar lo escrito: {e}"))?;
    if sha256_hex(&verified) != digest {
        return Err("No pude verificar el SHA-256 escrito.".into());
    }
    Ok(SaveOutcome {
        status: "written".into(),
        path: path.display().to_string(),
        sha256: digest,
        written: true,
    })
}

pub fn prepare_visual_click(
    state_dir: &Path,
    label: &str,
    x: i32,
    y: i32,
    window_address: &str,
    window_class: &str,
) -> Result<PendingVisualClick, String> {
    if !(0..=10_000).contains(&x) || !(0..=10_000).contains(&y) {
        return Err("Coordenadas fuera de rango permitido (0..10000).".into());
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let pending = PendingVisualClick {
        active: true,
        label: label.trim().to_string(),
        x,
        y,
        window_address: window_address.to_string(),
        window_class: window_class.to_string(),
        expires_at: now + PENDING_CLICK_TTL_SECS,
    };
    let json = serde_json::to_string_pretty(&pending).map_err(|e| e.to_string())?;
    atomic_write_0600(&state_dir.join("pending_click.json"), format!("{json}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(pending)
}

pub fn plan_package_install(package: &str) -> Result<String, String> {
    static PKG_RE: OnceLock<Regex> = OnceLock::new();
    let re = PKG_RE.get_or_init(|| Regex::new(r"^[a-z0-9@._+-]+$").unwrap());
    let pkg = package.trim();
    if !re.is_match(pkg) {
        return Err(format!("Nombre de paquete inválido: {package}"));
    }
    let out = Command::new("pacman")
        .args(["-Si", pkg])
        .output()
        .map_err(|e| format!("Error consultando pacman: {e}"))?;
    if !out.status.success() {
        return Err(format!("Paquete no encontrado en pacman: {pkg}"));
    }
    Ok(format!("sudo pacman -S {pkg}"))
}
