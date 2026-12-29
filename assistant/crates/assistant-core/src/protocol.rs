//! Protocolo IPC, contratos de ejecutores y estructuras de dominio compartidas.
//!
//! Define el lenguaje común entre `assistant-daemon`, `assistant-io` (CLI y ventana `egui`),
//! `assistant-memory` y `assistant-executors` para mantener desacoplamiento total.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Nivel del orquestador que resolvió la petición.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteLevel {
    /// Nivel 1: reglas deterministas locales (< 0.5 ms, 0 tokens).
    Rules,
    /// Nivel 2: clasificador semántico local opcional.
    Onnx,
    /// Nivel 3: modelo LLM en la nube (Gemini Hydrogen / OpenRouter).
    Llm,
}

/// Intención clasificada por el router local.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RouteIntent {
    /// Cambiar a la pestaña N (1-indexed) del navegador.
    SwitchBrowserTab { index: u32 },
    /// Listar pestañas abiertas del navegador.
    ListBrowserTabs,
    /// Cambiar al espacio de trabajo (workspace) N (1-indexed).
    SwitchWorkspace { index: u32 },
    /// Abrir una aplicación o URL local.
    OpenAppOrUrl { target: String },
    /// Capturar pantalla bajo pedido y analizarla con visión multimodal.
    AnalyzeScreen { question: String },
    /// Buscar archivos por nombre dentro de carpetas permitidas.
    SearchFiles { query: String },
    /// Leer y resumir un archivo local (PDF/DOCX/PPTX/MD/TXT).
    ReadFile { path: String },
    /// Consultar tareas pendientes de `tareas.md`.
    ListTasks,
    /// Añadir una tarea nueva a `tareas.md`.
    AddTask { text: String },
    /// Consultar o recordar datos de memoria/proyectos.
    QueryMemory { query: String },
    /// Estado del demonio y del presupuesto/modelo activo.
    SystemStatus,
    /// Orden abierta o compleja que requiere el ejecutor LLM.
    AskLlm { prompt: String },
}

/// Turno de conversación corto mantenido en ventana flotante o sesión.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

/// Fragmento compacto recuperado de la memoria plana (`index.json` + BM25).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySnippet {
    pub source: String,
    pub summary: String,
    pub excerpt: String,
}

/// Contexto compacto de memoria enviado al LLM para ahorrar tokens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryContext {
    pub profile_summary: String,
    pub style_hint: String,
    pub snippets: Vec<MemorySnippet>,
}

/// Bytes comprimidos de una captura de pantalla (WebP/JPEG) devueltos al orquestador.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenCaptureBytes {
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Evento en vivo emitido para mostrar en la ventana flotante qué está haciendo el asistente.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveEvent {
    pub stage: String,
    pub detail: String,
}

/// Resultado unificado de ejecutar una orden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionOutcome {
    pub ok: bool,
    pub level: RouteLevel,
    pub executor: String,
    pub message: String,
    pub needs_confirmation: bool,
    pub events: Vec<LiveEvent>,
    pub latency_ms: u64,
}

/// Petición enviada por `assistant-cli` o `assistant-ui` al demonio por IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Status,
    ReloadMemory,
    RunCommand {
        text: String,
        #[serde(default)]
        voice_mode: bool,
        #[serde(default)]
        fast_only: bool,
        #[serde(default)]
        history: Vec<ChatTurn>,
    },
}

/// Respuesta devuelta por `assistant-daemon` a los clientes IPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong { version: String },
    StatusInfo {
        version: String,
        indexed_docs: usize,
        llm_provider: String,
        llm_model: String,
    },
    Reloaded { indexed_docs: usize },
    Outcome(ExecutionOutcome),
    Error { message: String },
}

/// Contrato único para cualquier ejecutor de una sola responsabilidad.
pub trait Executor: Send + Sync {
    /// Identificador único del ejecutor (ej. `"browser_tabs"`, `"desktop_wm"`, `"llm"`).
    fn id(&self) -> &'static str;

    /// Descripción fija (usada por `safety_guard` para pinning TOFU).
    fn description(&self) -> &'static str;

    /// Indica si el ejecutor produce efectos secundarios en el sistema.
    fn has_side_effects(&self) -> bool;

    /// Ejecuta una orden con el payload de entrada y contexto opcional.
    fn execute(
        &self,
        intent: &RouteIntent,
        memory: &MemoryContext,
        history: &[ChatTurn],
        image: Option<&ScreenCaptureBytes>,
    ) -> Result<String>;
}

/// Contrato opcional para capturar la pantalla y devolver solo los bytes comprimidos al orquestador.
pub trait ScreenCapturer: Send + Sync {
    fn capture_compressed(&self) -> Result<ScreenCaptureBytes>;
}

/// Contrato de consulta de memoria plana (implementado por `assistant-memory`).
pub trait MemoryLookup: Send + Sync {
    fn lookup(&self, query: &str, max_snippets: usize) -> MemoryContext;
    fn list_pending_tasks(&self) -> Result<Vec<String>>;
    fn append_task(&self, task_text: &str) -> Result<String>;
}

/// Registro de ejecutores disponibles inyectados en el `Orchestrator`.
#[derive(Default)]
pub struct ExecutorRegistry {
    executors: HashMap<&'static str, Arc<dyn Executor>>,
    screen_capturer: Option<Arc<dyn ScreenCapturer>>,
}

impl ExecutorRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, exec: Arc<dyn Executor>) {
        self.executors.insert(exec.id(), exec);
    }

    pub fn set_screen_capturer(&mut self, capturer: Arc<dyn ScreenCapturer>) {
        self.screen_capturer = Some(capturer);
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Arc<dyn Executor>> {
        self.executors.get(id)
    }

    #[must_use]
    pub fn screen_capturer(&self) -> Option<&Arc<dyn ScreenCapturer>> {
        self.screen_capturer.as_ref()
    }

    #[must_use]
    pub fn registered_ids(&self) -> Vec<&'static str> {
        let mut ids: Vec<&'static str> = self.executors.keys().copied().collect();
        ids.sort_unstable();
        ids
    }
}
