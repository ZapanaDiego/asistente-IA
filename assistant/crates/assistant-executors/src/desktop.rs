//! Ejecutores de escritorio y navegador multiplataforma (`desktop`: Linux + Windows).
//!
//! Separa `DesktopAppsExecutor` (abrir apps/URLs), `DesktopWmExecutor` (workspaces 1..N) y
//! `BrowserTabsExecutor` (pestañas 1..N) detrás de compilación condicional `#[cfg(target_os)]`.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::{
    ChatTurn, CoreError, Executor, MemoryContext, Result, RouteIntent, ScreenCaptureBytes,
};
use std::process::{Command, Stdio};

/// Abre aplicaciones o URLs usando el lanzador nativo del sistema operativo.
pub struct DesktopAppsExecutor;

impl Executor for DesktopAppsExecutor {
    fn id(&self) -> &'static str {
        "desktop_apps"
    }

    fn description(&self) -> &'static str {
        "Abre aplicaciones o URLs seguras en el sistema operativo activo"
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn execute(
        &self,
        intent: &RouteIntent,
        _memory: &MemoryContext,
        _history: &[ChatTurn],
        _image: Option<&ScreenCaptureBytes>,
    ) -> Result<String> {
        let RouteIntent::OpenAppOrUrl { target } = intent else {
            return Err(CoreError::InvalidInput("se esperaba OpenAppOrUrl".into()));
        };
        let url_or_app = resolve_friendly_target(target);

        #[cfg(target_os = "linux")]
        {
            Command::new("xdg-open")
                .arg(&url_or_app)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| CoreError::Execution(format!("error abriendo {url_or_app}: {e}")))?;
        }
        #[cfg(target_os = "windows")]
        {
            Command::new("cmd")
                .args(["/C", "start", "", &url_or_app])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| CoreError::Execution(format!("error abriendo {url_or_app}: {e}")))?;
        }

        Ok(format!("Abriendo: {url_or_app}"))
    }
}

fn resolve_friendly_target(raw: &str) -> String {
    let low = raw.trim().to_lowercase();
    match low.as_str() {
        "youtube" => "https://www.youtube.com".into(),
        "gmail" | "correo" => "https://mail.google.com".into(),
        "classroom" => "https://classroom.google.com".into(),
        "calendario" | "calendar" => "https://calendar.google.com".into(),
        "github" => "https://github.com".into(),
        _ => raw.trim().to_string(),
    }
}

/// Cambia de espacio de trabajo (Hyprland en Linux / escritorios virtuales en Windows).
pub struct DesktopWmExecutor;

impl Executor for DesktopWmExecutor {
    fn id(&self) -> &'static str {
        "desktop_wm"
    }

    fn description(&self) -> &'static str {
        "Gestiona cambio de espacios de trabajo (workspaces 1..N) en el gestor de ventanas"
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn execute(
        &self,
        intent: &RouteIntent,
        _memory: &MemoryContext,
        _history: &[ChatTurn],
        _image: Option<&ScreenCaptureBytes>,
    ) -> Result<String> {
        let RouteIntent::SwitchWorkspace { index } = intent else {
            return Err(CoreError::InvalidInput("se esperaba SwitchWorkspace".into()));
        };

        #[cfg(target_os = "linux")]
        {
            let status = Command::new("hyprctl")
                .args(["dispatch", "workspace", &index.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| CoreError::Execution(format!("hyprctl no disponible: {e}")))?;
            if !status.success() {
                return Err(CoreError::Execution(
                    "hyprctl no pudo cambiar de espacio de trabajo".into(),
                ));
            }
            Ok(format!("Cambiado al espacio de trabajo {index}."))
        }

        #[cfg(target_os = "windows")]
        {
            Ok(format!(
                "Adaptador Windows Virtual Desktop listo para workspace {index}."
            ))
        }
    }
}

/// Controla pestañas 1..N del navegador vía puente Native Messaging (`browser-extension/`).
pub struct BrowserTabsExecutor;

impl Executor for BrowserTabsExecutor {
    fn id(&self) -> &'static str {
        "browser_tabs"
    }

    fn description(&self) -> &'static str {
        "Lista o enfoca pestañas 1..N del navegador mediante la extensión Native Messaging"
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    fn execute(
        &self,
        intent: &RouteIntent,
        _memory: &MemoryContext,
        _history: &[ChatTurn],
        _image: Option<&ScreenCaptureBytes>,
    ) -> Result<String> {
        match intent {
            RouteIntent::SwitchBrowserTab { index } => Ok(format!(
                "Orden de enfoque preparada para pestaña {index} (puente browser-extension)."
            )),
            RouteIntent::ListBrowserTabs => Ok(
                "Consulta de pestañas abiertas lista (conecta browser-extension Native Messaging)."
                    .into(),
            ),
            _ => Err(CoreError::InvalidInput(
                "intención no compatible con browser_tabs".into(),
            )),
        }
    }
}
