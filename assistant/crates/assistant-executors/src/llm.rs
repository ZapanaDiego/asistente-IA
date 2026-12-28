//! Ejecutor LLM intercambiable (`exec-llm`) con soporte para Gemini Hydrogen (Low) y OpenRouter.
//!
//! Lee `config/llm.toml`, resuelve claves API desde `keyring` del SO (o variable de entorno),
//! aplica recorte de historial/memoria para ahorrar tokens y realiza fallback automático ante
//! errores de cuota/saldo (`HTTP 402` / `429`) degradando limpiamente a modo local si no hay saldo.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::{
    ChatTurn, CoreError, Executor, MemoryContext, Result, RouteIntent, ScreenCaptureBytes,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderConfig {
    #[serde(default = "default_kind")]
    pub kind: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default)]
    pub keyring_service: Option<String>,
    #[serde(default)]
    pub keyring_user: Option<String>,
    #[serde(default)]
    pub api_key_env: String,
    #[serde(default)]
    pub extra_referer: Option<String>,
    #[serde(default)]
    pub extra_title: Option<String>,
}

fn default_kind() -> String {
    "openai_compat".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct LlmSection {
    #[serde(default = "default_provider_name")]
    pub default_provider: String,
    #[serde(default)]
    pub fallback_provider: Option<String>,
    #[serde(default = "default_max_history")]
    pub max_history_turns: usize,
    #[serde(default = "default_timeout")]
    pub request_timeout_secs: u64,
    #[serde(default)]
    pub providers: HashMap<String, ProviderConfig>,
}

fn default_provider_name() -> String {
    "gemini_hydrogen".to_string()
}

const fn default_max_history() -> usize {
    8
}

const fn default_timeout() -> u64 {
    25
}

#[derive(Debug, Clone, Deserialize)]
pub struct LlmConfig {
    pub llm: LlmSection,
}

impl Default for LlmConfig {
    fn default() -> Self {
        let mut providers = HashMap::new();
        providers.insert(
            "gemini_hydrogen".to_string(),
            ProviderConfig {
                kind: "openai_compat".into(),
                base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
                model: "gemini-hydrogen-low".into(),
                vision_model: Some("gemini-hydrogen-low".into()),
                keyring_service: Some("asistente-ia".into()),
                keyring_user: Some("gemini_api_key".into()),
                api_key_env: "GEMINI_API_KEY".into(),
                extra_referer: None,
                extra_title: None,
            },
        );
        providers.insert(
            "openrouter".to_string(),
            ProviderConfig {
                kind: "openai_compat".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                model: "google/gemini-2.5-flash-lite".into(),
                vision_model: Some("google/gemini-2.5-flash".into()),
                keyring_service: Some("asistente-ia".into()),
                keyring_user: Some("openrouter_api_key".into()),
                api_key_env: "OPENROUTER_API_KEY".into(),
                extra_referer: Some("https://github.com/ZapanaDiego/asistente-IA".into()),
                extra_title: Some("Asistente IA Local".into()),
            },
        );
        Self {
            llm: LlmSection {
                default_provider: "gemini_hydrogen".into(),
                fallback_provider: Some("openrouter".into()),
                max_history_turns: 8,
                request_timeout_secs: 25,
                providers,
            },
        }
    }
}

impl LlmConfig {
    /// Carga configuración desde `path` o devuelve el perfil por defecto (`Gemini Hydrogen Low`).
    #[must_use]
    pub fn load_or_default(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| toml::from_str(&raw).ok())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn active_summary(&self) -> (String, String) {
        let name = self.llm.default_provider.clone();
        let model = self
            .llm
            .providers
            .get(&name)
            .map(|p| p.model.clone())
            .unwrap_or_else(|| "desconocido".into());
        (name, model)
    }
}

/// Ejecutor de modelos LLM vía API OpenAI-compatible (Gemini Hydrogen, OpenRouter, Ollama).
pub struct LlmExecutor {
    cfg: LlmConfig,
    agent: ureq::Agent,
}

impl LlmExecutor {
    #[must_use]
    pub fn new(cfg: LlmConfig) -> Self {
        let timeout = Duration::from_secs(cfg.llm.request_timeout_secs.max(5));
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(8))
            .timeout_read(timeout)
            .user_agent("asistente-ia-local/0.1")
            .build();
        Self { cfg, agent }
    }

    fn resolve_api_key(provider: &ProviderConfig) -> Option<String> {
        // 1. Variable de entorno explícita (útil en CI/tests o sobreescritura rápida)
        if !provider.api_key_env.is_empty()
            && let Ok(val) = std::env::var(&provider.api_key_env)
            && !val.trim().is_empty()
        {
            return Some(val.trim().to_string());
        }
        // 2. Llavero seguro del sistema operativo (Linux Secret Service / Windows Credential Manager)
        if let (Some(svc), Some(user)) = (&provider.keyring_service, &provider.keyring_user)
            && let Ok(entry) = keyring::Entry::new(svc, user)
            && let Ok(secret) = entry.get_password()
            && !secret.trim().is_empty()
        {
            return Some(secret.trim().to_string());
        }
        None
    }

    fn call_provider(
        &self,
        provider: &ProviderConfig,
        prompt: &str,
        memory: &MemoryContext,
        history: &[ChatTurn],
        image: Option<&ScreenCaptureBytes>,
    ) -> std::result::Result<String, (u16, String)> {
        let endpoint = format!("{}/chat/completions", provider.base_url.trim_end_matches('/'));
        let model = if image.is_some() {
            provider.vision_model.as_deref().unwrap_or(&provider.model)
        } else {
            &provider.model
        };

        let mut messages = Vec::new();
        let mut sys = String::from(
            "Eres Carlos, asistente personal local de Diego en Arequipa (UTC-5). Responde breve y práctico en español latinoamericano.",
        );
        if !memory.style_hint.is_empty() {
            sys.push_str("\nEstilo: ");
            sys.push_str(memory.style_hint.trim());
        }
        if !memory.profile_summary.is_empty() {
            sys.push_str("\nPerfil:\n");
            sys.push_str(memory.profile_summary.trim());
        }
        if !memory.snippets.is_empty() {
            sys.push_str("\nContexto relevante de memoria:\n");
            for s in &memory.snippets {
                sys.push_str(&format!("- [{}] {}: {}\n", s.source, s.summary, s.excerpt));
            }
        }
        messages.push(json!({ "role": "system", "content": sys }));

        let max_turns = self.cfg.llm.max_history_turns;
        let skip = history.len().saturating_sub(max_turns);
        for turn in &history[skip..] {
            messages.push(json!({ "role": turn.role, "content": turn.content }));
        }

        if let Some(img) = image {
            let b64 = base64_encode(&img.bytes);
            let data_url = format!("data:{};base64,{b64}", img.mime_type);
            messages.push(json!({
                "role": "user",
                "content": [
                    { "type": "text", "text": prompt },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]
            }));
        } else {
            messages.push(json!({ "role": "user", "content": prompt }));
        }

        let body = json!({
            "model": model,
            "messages": messages,
            "temperature": 0.3,
        });

        let mut req = self
            .agent
            .post(&endpoint)
            .set("Content-Type", "application/json");
        if let Some(key) = Self::resolve_api_key(provider) {
            req = req.set("Authorization", &format!("Bearer {key}"));
        } else if !provider.api_key_env.is_empty() {
            return Err((
                401,
                format!(
                    "Falta API key para '{}'. Configura {} o guárdala en el llavero del sistema.",
                    provider.model, provider.api_key_env
                ),
            ));
        }
        if let Some(r) = &provider.extra_referer {
            req = req.set("HTTP-Referer", r);
        }
        if let Some(t) = &provider.extra_title {
            req = req.set("X-Title", t);
        }

        match req.send_json(body) {
            Ok(resp) => {
                let parsed: Value = resp
                    .into_json()
                    .map_err(|e| (500, format!("JSON inválido del proveedor LLM: {e}")))?;
                let text = parsed
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if text.is_empty() {
                    Err((500, "El proveedor LLM devolvió una respuesta vacía.".into()))
                } else {
                    Ok(text)
                }
            }
            Err(ureq::Error::Status(code, resp)) => {
                let detail = resp.into_string().unwrap_or_default();
                let preview: String = detail.chars().take(180).collect();
                Err((code, format!("HTTP {code}: {preview}")))
            }
            Err(ureq::Error::Transport(e)) => Err((0, format!("Error de red LLM: {e}"))),
        }
    }
}

impl Executor for LlmExecutor {
    fn id(&self) -> &'static str {
        "llm"
    }

    fn description(&self) -> &'static str {
        "Ejecutor LLM intercambiable (Gemini Hydrogen / OpenRouter / Ollama) sin acceso directo al disco"
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn execute(
        &self,
        intent: &RouteIntent,
        memory: &MemoryContext,
        history: &[ChatTurn],
        image: Option<&ScreenCaptureBytes>,
    ) -> Result<String> {
        let prompt = match intent {
            RouteIntent::AskLlm { prompt } => prompt.as_str(),
            RouteIntent::AnalyzeScreen { question } => question.as_str(),
            _ => return Err(CoreError::InvalidInput("intención no compatible con llm".into())),
        };

        let primary_name = &self.cfg.llm.default_provider;
        let primary = self.cfg.llm.providers.get(primary_name).ok_or_else(|| {
            CoreError::ExecutorUnavailable(format!("proveedor LLM '{primary_name}' no configurado"))
        })?;

        match self.call_provider(primary, prompt, memory, history, image) {
            Ok(text) => Ok(text),
            Err((code, err_msg)) => {
                // Intentar fallback automático ante falta de saldo (402), cuota (429) o error de red/auth
                if let Some(fb_name) = &self.cfg.llm.fallback_provider
                    && fb_name != primary_name
                    && let Some(fb) = self.cfg.llm.providers.get(fb_name)
                    && let Ok(fb_text) = self.call_provider(fb, prompt, memory, history, image)
                {
                    return Ok(fb_text);
                }
                if code == 402 || code == 429 {
                    return Ok(
                        "Sin tokens o límite de cuota alcanzado en el modelo IA. Sigo activo en modo local (pestañas, workspaces, archivos y tareas.md)."
                            .to_string(),
                    );
                }
                Err(CoreError::Execution(err_msg))
            }
        }
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn test_llm_fallback_on_402_to_local_graceful_mode() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = "HTTP/1.1 402 Payment Required\r\nContent-Length: 9\r\nConnection: close\r\n\r\nno credit";
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let mut providers = HashMap::new();
        providers.insert(
            "mock".to_string(),
            ProviderConfig {
                kind: "openai_compat".into(),
                base_url: format!("http://127.0.0.1:{port}/v1"),
                model: "gemini-hydrogen-low".into(),
                vision_model: None,
                keyring_service: None,
                keyring_user: None,
                api_key_env: String::new(),
                extra_referer: None,
                extra_title: None,
            },
        );
        let cfg = LlmConfig {
            llm: LlmSection {
                default_provider: "mock".into(),
                fallback_provider: None,
                max_history_turns: 4,
                request_timeout_secs: 5,
                providers,
            },
        };
        let exec = LlmExecutor::new(cfg);
        let out = exec
            .execute(
                &RouteIntent::AskLlm {
                    prompt: "hola".into(),
                },
                &MemoryContext::default(),
                &[],
                None,
            )
            .unwrap();
        assert!(out.contains("modo local"));
        let _ = handle.join();
    }
}
