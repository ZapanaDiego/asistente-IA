//! Núcleo mínimo de decisión y seguridad del asistente local (`assistant-core`).
//!
//! Agrupa tipos de error, protocolo IPC, normalizador de dictado, router determinista Nivel 1,
//! guardián de seguridad (`safety_guard`) y el orquestador único sin dependencias circulares.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

pub mod error;
pub mod orchestrator;
pub mod protocol;
pub mod router_rules;
pub mod safety_guard;
pub mod text_normalizer;

pub use error::{CoreError, Result};
pub use orchestrator::Orchestrator;
pub use protocol::{
    ChatTurn, ExecutionOutcome, Executor, ExecutorRegistry, IpcRequest, IpcResponse, LiveEvent,
    MemoryContext, MemoryLookup, MemorySnippet, RouteIntent, RouteLevel, ScreenCaptureBytes,
    ScreenCapturer,
};
pub use router_rules::RuleRouter;
pub use safety_guard::{GuardDecision, SafetyGuard};
pub use text_normalizer::TextNormalizer;
