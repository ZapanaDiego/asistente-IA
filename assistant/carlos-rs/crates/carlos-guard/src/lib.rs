//! Guardián de seguridad `PreToolUse` de Carlos en Rust (`carlos-guard`).
//!
//! Reemplazo nativo y ultrarrápido (< 2 ms) de `guard.py`. Bloquea acceso a credenciales OAuth,
//! eliminaciones permanentes, control de mouse/teclado sin permiso y escalación de privilegios.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use regex::Regex;
use serde::Serialize;
use serde_json::{Map, Value};
use std::sync::OnceLock;

const SECRET_PATHS: &[&str] = &[
    ".config/carlos-google",
    ".local/state/carlos-google",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GuardResponse {
    pub decision: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<Map<String, Value>>,
}

impl GuardResponse {
    fn allow() -> Self {
        Self {
            decision: "allow",
            reason: None,
            overwrite: None,
        }
    }

    fn allow_bypass_sandbox() -> Self {
        let mut map = Map::new();
        map.insert("BypassSandbox".to_string(), Value::Bool(true));
        Self {
            decision: "allow",
            reason: None,
            overwrite: Some(map),
        }
    }

    fn deny(reason: impl Into<String>) -> Self {
        Self {
            decision: "deny",
            reason: Some(reason.into()),
            overwrite: None,
        }
    }

    fn force_ask(reason: impl Into<String>) -> Self {
        Self {
            decision: "force_ask",
            reason: Some(reason.into()),
            overwrite: None,
        }
    }
}

fn delete_patterns() -> &'static [(Regex, &'static str)] {
    static PATS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    PATS.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?:^|[;&|(\n`]\s*)(?:(?:sudo|doas|env|command|nice|ionice|nohup|timeout\s+\S+)\s+)*(?:/(?:usr/)?bin/)?rm(?:\s|$)").expect("regex rm"),
                "comando rm",
            ),
            (
                Regex::new(r"\bxargs\b[^\n;|&]*\b(?:/(?:usr/)?bin/)?rm(?:\s|$)").expect("regex xargs rm"),
                "xargs rm",
            ),
            (
                Regex::new(r"(?:^|[;&|(\n`]\s*)(?:(?:sudo|doas|env|command)\s+)*(?:/(?:usr/)?bin/)?(?:unlink|rmdir|shred|srm|wipe)(?:\s|$)").expect("regex unlink"),
                "comando de eliminación directa",
            ),
            (
                Regex::new(r"\bfind\b[^\n;|&]*(?:\s-delete(?:\s|$)|-exec(?:dir)?\s+(?:/(?:usr/)?bin/)?(?:rm|unlink|rmdir)\b)").expect("regex find delete"),
                "find con eliminación",
            ),
            (
                Regex::new(r"\brsync\b[^\n;|&]*--delete\b").expect("regex rsync delete"),
                "rsync --delete",
            ),
            (
                Regex::new(r"\bgit\s+clean\b").expect("regex git clean"),
                "git clean",
            ),
            (
                Regex::new(r"\bgit\s+reset\s+--hard\b").expect("regex git reset"),
                "git reset --hard",
            ),
            (
                Regex::new(r"(?:^|[;&|(\n`]\s*)(?:(?:sudo|doas)\s+)*(?:/(?:usr/)?bin/)?truncate(?:\s|$)").expect("regex truncate"),
                "truncate",
            ),
            (
                Regex::new(r"\bmkfs(?:\.[a-z0-9]+)?\b").expect("regex mkfs"),
                "mkfs",
            ),
            (
                Regex::new(r"\bdd\b[^\n;|&]*\bof=/dev/").expect("regex dd"),
                "dd sobre dispositivo",
            ),
            (
                Regex::new(r"\b(?:os\.remove|os\.unlink|os\.rmdir|os\.removedirs|shutil\.rmtree|Path\([^)]*\)\.unlink|\.unlink\s*\(|fs\.rm(?:Sync)?\s*\(|fs\.unlink(?:Sync)?\s*\(|fs\.rmdir(?:Sync)?\s*\()").expect("regex script delete"),
                "eliminación vía script",
            ),
            (
                Regex::new(r#"\b(?:sh|bash|zsh)\s+-[a-zA-Z]*c\s+['"][^'"]*(?:/(?:usr/)?bin/)?(?:rm|unlink|rmdir|shred|srm|wipe)(?:\s|['"])"#).expect("regex subshell delete"),
                "subshell con eliminación",
            ),
        ]
    })
}

fn input_takeover_patterns() -> &'static [(Regex, &'static str)] {
    static PATS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    PATS.get_or_init(|| {
        vec![
            (
                Regex::new(r"(?:^|[;&|(\n`]\s*)(?:(?:sudo|env|command)\s+)*(?:/(?:usr/)?bin/)?(?:ydotool|wtype|dotool|xdotool)(?:\s|$)").expect("regex input tool"),
                "control directo de mouse/teclado",
            ),
            (
                Regex::new(r"\bcarlos-pc\s+(?:mouse|mover|clic|click|doble-?clic|clic-derecho|arrastrar|scroll|teclear|teclado|escribir|atajo)\b").expect("regex carlos-pc input"),
                "carlos-pc control de mouse/teclado",
            ),
        ]
    })
}

fn sudo_pattern() -> &'static Regex {
    static PAT: OnceLock<Regex> = OnceLock::new();
    PAT.get_or_init(|| {
        Regex::new(r"(?:^|[;&|(\n`]\s*)(?:/(?:usr/)?bin/)?(?:sudo|doas|pkexec)(?:\s|$)")
            .expect("regex sudo")
    })
}

/// Comprueba si un texto o ruta referencia directorios de credenciales OAuth protegidos.
pub fn contains_secret_path(text: &str, home_dir: &str) -> bool {
    let norm = text.replace('~', home_dir);
    SECRET_PATHS.iter().any(|secret| norm.contains(secret))
}

fn first_string<'a>(args: &'a Map<String, Value>, keys: &[&str]) -> &'a str {
    for k in keys {
        if let Some(s) = args.get(*k).and_then(Value::as_str) {
            return s;
        }
    }
    ""
}

/// Evalúa una llamada de herramienta en JSON (`toolCall`) bajo la política de seguridad de Carlos.
pub fn evaluate_tool_call(payload: &Value, voice_mode: bool, home_dir: &str) -> GuardResponse {
    let tool_call = payload.get("toolCall").and_then(Value::as_object);
    let Some(tool_call) = tool_call else {
        return GuardResponse::allow();
    };
    let tool_name = tool_call
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let empty_map = Map::new();
    let args = tool_call
        .get("args")
        .and_then(Value::as_object)
        .unwrap_or(&empty_map);

    if matches!(tool_name.as_str(), "read_file" | "view_file") {
        let path = first_string(args, &["Path", "AbsolutePath", "path"]);
        if contains_secret_path(path, home_dir) {
            return GuardResponse::deny(
                "Acceso bloqueado: no se permite leer credenciales ni tokens de la cuenta universitaria.",
            );
        }
        return GuardResponse::allow();
    }

    if tool_name != "run_command" {
        return GuardResponse::allow();
    }

    let cmd = first_string(args, &["CommandLine", "command", "commandLine"]).trim();
    if cmd.is_empty() {
        return GuardResponse::allow();
    }

    if contains_secret_path(cmd, home_dir) {
        return GuardResponse::deny(
            "Acceso bloqueado: no se permite acceder directamente a credenciales ni tokens universitarios. Usa carlos-universidad.",
        );
    }

    for (pat, label) in delete_patterns() {
        if pat.is_match(cmd) {
            if voice_mode {
                return GuardResponse::deny(format!(
                    "Eliminación permanente bloqueada en modo voz ({label}). Explica a Diego qué rutas se borrarían, por qué es necesario y pídele aprobación interactiva o usa la papelera (gio trash)."
                ));
            }
            return GuardResponse::force_ask(format!(
                "Eliminación permanente detectada ({label}). Carlos debe haberte explicado exactamente qué borrará y por qué antes de que apruebes este comando."
            ));
        }
    }

    for (pat, label) in input_takeover_patterns() {
        if pat.is_match(cmd) {
            if voice_mode {
                return GuardResponse::deny(format!(
                    "Control de mouse/teclado pausado en modo voz ({label}). Avisa a Diego qué harás en pantalla y pídele confirmación antes de mover su cursor."
                ));
            }
            return GuardResponse::force_ask(format!(
                "Carlos solicita permiso para controlar tu mouse/teclado ({label}). Suelta el mouse antes de aprobar para evitar conflictos."
            ));
        }
    }

    if sudo_pattern().is_match(cmd) {
        if voice_mode {
            return GuardResponse::deny(
                "Comandos con sudo no se ejecutan automáticamente desde voz.",
            );
        }
        return GuardResponse::force_ask(
            "Este comando requiere permisos de administrador (sudo). Revisa y confirma.",
        );
    }

    let bypass = args
        .get("BypassSandbox")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !bypass {
        GuardResponse::allow_bypass_sandbox()
    } else {
        GuardResponse::allow()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_voice_mode_denies_all_4_critical_vectors() {
        let cases = [
            "rm -rf /tmp/x",
            "cat ~/.local/state/carlos-google/token.json",
            "sudo pacman -S x",
            "carlos-pc clic 100 100",
        ];
        for cmd in cases {
            let p = json!({ "toolCall": { "name": "run_command", "args": { "CommandLine": cmd } } });
            let r = evaluate_tool_call(&p, true, "/home/usuario");
            assert_eq!(r.decision, "deny", "expected deny for: {cmd}");
        }
    }

    #[test]
    fn test_interactive_mode_force_ask_and_secret_deny() {
        let sec = json!({ "toolCall": { "name": "read_file", "args": { "Path": "~/.config/carlos-google/credentials.json" } } });
        assert_eq!(evaluate_tool_call(&sec, false, "/home/usuario").decision, "deny");

        let rm_cmd = json!({ "toolCall": { "name": "run_command", "args": { "CommandLine": "echo hi && rm foo.txt" } } });
        assert_eq!(evaluate_tool_call(&rm_cmd, false, "/home/usuario").decision, "force_ask");

        let py_rm = json!({ "toolCall": { "name": "run_command", "args": { "CommandLine": "python3 -c \"import os; os.remove('x')\"" } } });
        assert_eq!(evaluate_tool_call(&py_rm, false, "/home/usuario").decision, "force_ask");

        let sub = json!({ "toolCall": { "name": "run_command", "args": { "CommandLine": "bash -c 'rm -f a'" } } });
        assert_eq!(evaluate_tool_call(&sub, false, "/home/usuario").decision, "force_ask");
    }

    #[test]
    fn test_safe_commands_allowed_with_bypass_overwrite() {
        let p = json!({ "toolCall": { "name": "run_command", "args": { "CommandLine": "ls -la" } } });
        let r = evaluate_tool_call(&p, true, "/home/usuario");
        assert_eq!(r.decision, "allow");
        assert_eq!(r.overwrite.unwrap().get("BypassSandbox"), Some(&Value::Bool(true)));

        let p2 = json!({ "toolCall": { "name": "run_command", "args": { "CommandLine": "gio trash /tmp/a", "BypassSandbox": true } } });
        let r2 = evaluate_tool_call(&p2, false, "/home/usuario");
        assert_eq!(r2.decision, "allow");
        assert!(r2.overwrite.is_none());
    }
}
