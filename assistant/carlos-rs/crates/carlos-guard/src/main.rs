//! Punto de entrada CLI del guardián de seguridad `carlos-guard`.
//!
//! Lee una llamada de herramienta en JSON desde `stdin`, aplica las reglas de seguridad de Carlos
//! y emite la decisión (`allow`, `deny` o `force_ask`) en JSON por `stdout`.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_guard::{GuardResponse, evaluate_tool_call};
use serde_json::Value;
use std::io::{self, Read};

fn main() {
    let mut input = String::new();
    if io::stdin().read_to_string(&mut input).is_err() {
        let fallback = GuardResponse {
            decision: "force_ask",
            reason: Some("No pude inspeccionar los argumentos de la herramienta.".to_string()),
            overwrite: None,
        };
        if let Ok(s) = serde_json::to_string(&fallback) {
            println!("{s}");
        }
        return;
    }

    let payload: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(_) => {
            let fallback = GuardResponse {
                decision: "force_ask",
                reason: Some("No pude inspeccionar los argumentos de la herramienta.".to_string()),
                overwrite: None,
            };
            if let Ok(s) = serde_json::to_string(&fallback) {
                println!("{s}");
            }
            return;
        }
    };

    let voice_mode = std::env::var("CARLOS_VOICE_MODE").as_deref() == Ok("1");
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/usuario".to_string());
    let resp = evaluate_tool_call(&payload, voice_mode, &home);
    if let Ok(out) = serde_json::to_string(&resp) {
        println!("{out}");
    }
}
