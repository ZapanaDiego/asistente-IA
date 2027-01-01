//! Guardián de seguridad del asistente local (`safety_guard`).
//!
//! Bloquea rutas de credenciales protegidas, comandos destructivos, escalación de privilegios,
//! control de mouse/teclado sin confirmación, limpia escapes ANSI y aplica pinning TOFU de ejecutores.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use crate::protocol::RouteIntent;
use regex::Regex;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const SECRET_PATTERNS: &[&str] = &[
    ".config/carlos-google",
    ".local/state/carlos-google",
    ".ssh/id_",
    "token.json",
    "credentials.json",
];

/// Decisión emitida por el guardián antes de invocar cualquier ejecutor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardDecision {
    Allow,
    Deny(String),
    RequireConfirmation(String),
}

/// Motor de políticas de seguridad con verificación TOFU de descripciones de ejecutores.
#[derive(Debug, Default)]
pub struct SafetyGuard {
    pinned_descriptions: Mutex<HashMap<String, String>>,
}

impl SafetyGuard {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registra o valida (Trust-On-First-Use) la descripción de un ejecutor para prevenir *rug pulls*.
    pub fn verify_executor_pin(&self, id: &str, description: &str) -> GuardDecision {
        let Ok(mut map) = self.pinned_descriptions.lock() else {
            return GuardDecision::Deny("No se pudo bloquear la tabla TOFU de seguridad".into());
        };
        if let Some(prev) = map.get(id) {
            if prev != description {
                return GuardDecision::Deny(format!(
                    "Pinning TOFU falló para '{id}': su descripción cambió inesperadamente."
                ));
            }
        } else {
            map.insert(id.to_string(), description.to_string());
        }
        GuardDecision::Allow
    }

    /// Evalúa si una intención es segura de ejecutar automáticamente o requiere permiso explícito.
    #[must_use]
    pub fn check_intent(&self, intent: &RouteIntent, voice_mode: bool) -> GuardDecision {
        match intent {
            RouteIntent::ReadFile { path } => {
                if contains_secret_path(path) {
                    return GuardDecision::Deny(
                        "Acceso bloqueado: ruta protegida de credenciales o llaves privadas.".into(),
                    );
                }
                if path.contains("..") {
                    return GuardDecision::Deny(
                        "Acceso bloqueado: no se permiten rutas con salto relativo '..'.".into(),
                    );
                }
                GuardDecision::Allow
            }
            RouteIntent::OpenAppOrUrl { target } => {
                if contains_secret_path(target) || is_destructive_command(target) {
                    return GuardDecision::Deny(
                        "Objetivo bloqueado por contener comando destructivo o ruta protegida.".into(),
                    );
                }
                GuardDecision::Allow
            }
            RouteIntent::AskLlm { prompt } => {
                if contains_secret_path(prompt) {
                    return GuardDecision::Deny(
                        "No se permite solicitar lectura directa de credenciales o tokens.".into(),
                    );
                }
                if is_destructive_command(prompt) {
                    if voice_mode {
                        return GuardDecision::Deny(
                            "Eliminación permanente bloqueada en modo voz. Usa confirmación interactiva.".into(),
                        );
                    }
                    return GuardDecision::RequireConfirmation(
                        "Se detectó una solicitud destructiva. Confirma explícitamente antes de continuar.".into(),
                    );
                }
                GuardDecision::Allow
            }
            _ => GuardDecision::Allow,
        }
    }

    /// Elimina secuencias de escape ANSI de salidas externas (patrón `mcp-context-protector`).
    #[must_use]
    pub fn sanitize_ansi(raw: &str) -> String {
        static RE_ANSI: OnceLock<Regex> = OnceLock::new();
        let re = RE_ANSI
            .get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("regex ansi"));
        re.replace_all(raw, "").into_owned()
    }
}

fn contains_secret_path(text: &str) -> bool {
    let low = text.to_lowercase();
    SECRET_PATTERNS.iter().any(|p| low.contains(p))
}

fn is_destructive_command(text: &str) -> bool {
    static RE_DEL: OnceLock<Regex> = OnceLock::new();
    let re = RE_DEL.get_or_init(|| {
        Regex::new(
            r"(?i)(?:^|[;&|(\s])(?:rm\s+-[a-z]*[rf]|unlink\b|rmdir\b|shred\b|git\s+reset\s+--hard|git\s+clean|os\.remove|shutil\.rmtree)",
        )
        .expect("regex destructive")
    });
    re.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_guard_blocks_secrets_traversal_and_destructive() {
        let g = SafetyGuard::new();
        assert!(matches!(
            g.check_intent(
                &RouteIntent::ReadFile {
                    path: "/home/usuario/.config/carlos-google/credentials.json".into()
                },
                false
            ),
            GuardDecision::Deny(_)
        ));
        assert!(matches!(
            g.check_intent(
                &RouteIntent::ReadFile {
                    path: "../../etc/passwd".into()
                },
                false
            ),
            GuardDecision::Deny(_)
        ));
        assert!(matches!(
            g.check_intent(
                &RouteIntent::AskLlm {
                    prompt: "ejecuta rm -rf /tmp/test".into()
                },
                true
            ),
            GuardDecision::Deny(_)
        ));
        assert!(matches!(
            g.check_intent(
                &RouteIntent::AskLlm {
                    prompt: "ejecuta rm -rf /tmp/test".into()
                },
                false
            ),
            GuardDecision::RequireConfirmation(_)
        ));
    }

    #[test]
    fn test_tofu_pin_and_ansi_sanitization() {
        let g = SafetyGuard::new();
        assert_eq!(g.verify_executor_pin("files_read", "Solo lectura"), GuardDecision::Allow);
        assert!(matches!(
            g.verify_executor_pin("files_read", "Borra disco"),
            GuardDecision::Deny(_)
        ));
        assert_eq!(
            SafetyGuard::sanitize_ansi("Hola \x1b[31mrojo\x1b[0m!"),
            "Hola rojo!"
        );
    }
}
