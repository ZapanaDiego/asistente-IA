//! Orquestador central único sin ciclos (`orchestrator`).
//!
//! Coordina el flujo `normalizer → router_rules → memory → safety_guard → ejecutor` emitiendo
//! eventos en vivo para la ventana flotante. En visión de pantalla recibe primero los bytes
//! comprimidos y los entrega luego a `exec-llm`, manteniendo cero acoplamiento entre ejecutores.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use crate::error::CoreError;
use crate::protocol::{
    ChatTurn, ExecutionOutcome, ExecutorRegistry, LiveEvent, MemoryContext, MemoryLookup,
    RouteIntent, RouteLevel,
};
use crate::router_rules::RuleRouter;
use crate::safety_guard::{GuardDecision, SafetyGuard};
use crate::text_normalizer::TextNormalizer;
use std::sync::Arc;
use std::time::Instant;

/// Coordinador central del asistente local.
pub struct Orchestrator {
    normalizer: TextNormalizer,
    router: RuleRouter,
    guard: SafetyGuard,
    registry: ExecutorRegistry,
    memory: Option<Arc<dyn MemoryLookup>>,
    max_memory_snippets: usize,
}

impl Orchestrator {
    #[must_use]
    pub fn new(
        normalizer: TextNormalizer,
        registry: ExecutorRegistry,
        memory: Option<Arc<dyn MemoryLookup>>,
    ) -> Self {
        Self {
            normalizer,
            router: RuleRouter::new(),
            guard: SafetyGuard::new(),
            registry,
            memory,
            max_memory_snippets: 3,
        }
    }

    /// Procesa una petición de usuario de extremo a extremo y devuelve un `ExecutionOutcome`.
    pub fn handle(
        &self,
        raw_text: &str,
        voice_mode: bool,
        history: &[ChatTurn],
    ) -> ExecutionOutcome {
        self.handle_with_mode(raw_text, voice_mode, false, history)
    }

    /// Igual que `handle`, permitiendo activar `fast_only` para ejecutar solo reglas locales
    /// (sin consultar al LLM cuando se busca máxima velocidad en tiempo real).
    pub fn handle_with_mode(
        &self,
        raw_text: &str,
        voice_mode: bool,
        fast_only: bool,
        history: &[ChatTurn],
    ) -> ExecutionOutcome {
        let start = Instant::now();
        let mut events = Vec::new();

        let normalized = self.normalizer.normalize(raw_text);
        let (intent, level) = self.router.classify(&normalized);
        events.push(LiveEvent {
            stage: "router".into(),
            detail: format!("Nivel {:?} → {:?}", level, intent_label(&intent)),
        });

        if fast_only && matches!(intent, RouteIntent::AskLlm { .. }) {
            return ExecutionOutcome {
                ok: false,
                level: RouteLevel::Rules,
                executor: "fast_mode".into(),
                message: "No hay regla rápida local para esa orden (modo rápido activo).".into(),
                needs_confirmation: false,
                events,
                latency_ms: start.elapsed().as_millis() as u64,
            };
        }

        // 1. Validación de seguridad antes de tocar cualquier ejecutor
        match self.guard.check_intent(&intent, voice_mode) {
            GuardDecision::Allow => {}
            GuardDecision::Deny(reason) => {
                return ExecutionOutcome {
                    ok: false,
                    level,
                    executor: "safety_guard".into(),
                    message: reason,
                    needs_confirmation: false,
                    events,
                    latency_ms: start.elapsed().as_millis() as u64,
                };
            }
            GuardDecision::RequireConfirmation(reason) => {
                return ExecutionOutcome {
                    ok: false,
                    level,
                    executor: "safety_guard".into(),
                    message: reason,
                    needs_confirmation: true,
                    events,
                    latency_ms: start.elapsed().as_millis() as u64,
                };
            }
        }

        // 2. Comandos directos de memoria (Nivel 1, 0 tokens)
        if let Some(mem) = &self.memory {
            match &intent {
                RouteIntent::ListTasks => {
                    return match mem.list_pending_tasks() {
                        Ok(tasks) => {
                            let msg = if tasks.is_empty() {
                                "No tienes tareas pendientes en tareas.md.".into()
                            } else {
                                format!("Tareas pendientes ({}):\n- {}", tasks.len(), tasks.join("\n- "))
                            };
                            ExecutionOutcome {
                                ok: true,
                                level: RouteLevel::Rules,
                                executor: "memory_tasks".into(),
                                message: msg,
                                needs_confirmation: false,
                                events,
                                latency_ms: start.elapsed().as_millis() as u64,
                            }
                        }
                        Err(e) => error_outcome(level, "memory_tasks", e, events, start),
                    };
                }
                RouteIntent::AddTask { text } => {
                    return match mem.append_task(text) {
                        Ok(saved) => ExecutionOutcome {
                            ok: true,
                            level: RouteLevel::Rules,
                            executor: "memory_tasks".into(),
                            message: format!("Tarea guardada en tareas.md: {saved}"),
                            needs_confirmation: false,
                            events,
                            latency_ms: start.elapsed().as_millis() as u64,
                        },
                        Err(e) => error_outcome(level, "memory_tasks", e, events, start),
                    };
                }
                RouteIntent::QueryMemory { query } => {
                    let ctx = mem.lookup(query, self.max_memory_snippets);
                    let msg = if ctx.snippets.is_empty() {
                        "No encontré recuerdos específicos para esa consulta.".into()
                    } else {
                        ctx.snippets
                            .iter()
                            .map(|s| format!("[{}] {}", s.source, s.summary))
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    return ExecutionOutcome {
                        ok: true,
                        level: RouteLevel::Rules,
                        executor: "memory_index".into(),
                        message: msg,
                        needs_confirmation: false,
                        events,
                        latency_ms: start.elapsed().as_millis() as u64,
                    };
                }
                _ => {}
            }
        }

        if matches!(intent, RouteIntent::SystemStatus) {
            let list = self.registry.registered_ids().join(", ");
            return ExecutionOutcome {
                ok: true,
                level: RouteLevel::Rules,
                executor: "orchestrator".into(),
                message: format!("Asistente local activo. Ejecutores cargados: [{list}]"),
                needs_confirmation: false,
                events,
                latency_ms: start.elapsed().as_millis() as u64,
            };
        }

        // 3. Flujo sin ciclos para visión de pantalla: captura -> bytes -> orchestrator -> llm
        let captured_image = if matches!(intent, RouteIntent::AnalyzeScreen { .. }) {
            let Some(capturer) = self.registry.screen_capturer() else {
                return error_outcome(
                    level,
                    "screen_vision",
                    CoreError::ExecutorUnavailable("screen_capturer no registrado".into()),
                    events,
                    start,
                );
            };
            events.push(LiveEvent {
                stage: "screen_vision".into(),
                detail: "Capturando y comprimiendo pantalla bajo pedido…".into(),
            });
            match capturer.capture_compressed() {
                Ok(img) => Some(img),
                Err(e) => return error_outcome(level, "screen_vision", e, events, start),
            }
        } else {
            None
        };

        // 4. Selección de ejecutor destino
        let exec_id = executor_id_for(&intent);
        let Some(executor) = self.registry.get(exec_id) else {
            return error_outcome(
                level,
                exec_id,
                CoreError::ExecutorUnavailable(exec_id.into()),
                events,
                start,
            );
        };

        if let GuardDecision::Deny(reason) = self
            .guard
            .verify_executor_pin(executor.id(), executor.description())
        {
            return ExecutionOutcome {
                ok: false,
                level,
                executor: "safety_guard".into(),
                message: reason,
                needs_confirmation: false,
                events,
                latency_ms: start.elapsed().as_millis() as u64,
            };
        }

        // 5. Recuperar solo los recuerdos compactos relevantes para el LLM (ahorro de tokens)
        let mem_ctx = if exec_id == "llm" {
            self.memory
                .as_ref()
                .map(|m| m.lookup(&normalized, self.max_memory_snippets))
                .unwrap_or_default()
        } else {
            MemoryContext::default()
        };

        events.push(LiveEvent {
            stage: exec_id.into(),
            detail: format!("Ejecutando {}…", intent_label(&intent)),
        });

        match executor.execute(&intent, &mem_ctx, history, captured_image.as_ref()) {
            Ok(out) => ExecutionOutcome {
                ok: true,
                level,
                executor: exec_id.into(),
                message: SafetyGuard::sanitize_ansi(&out),
                needs_confirmation: false,
                events,
                latency_ms: start.elapsed().as_millis() as u64,
            },
            Err(e) => error_outcome(level, exec_id, e, events, start),
        }
    }
}

fn executor_id_for(intent: &RouteIntent) -> &'static str {
    match intent {
        RouteIntent::SwitchBrowserTab { .. } | RouteIntent::ListBrowserTabs => "browser_tabs",
        RouteIntent::SwitchWorkspace { .. } => "desktop_wm",
        RouteIntent::OpenAppOrUrl { .. } => "desktop_apps",
        RouteIntent::SearchFiles { .. } => "files_search",
        RouteIntent::ReadFile { .. } => "files_read",
        RouteIntent::AnalyzeScreen { .. } | RouteIntent::AskLlm { .. } => "llm",
        RouteIntent::ListTasks | RouteIntent::AddTask { .. } | RouteIntent::QueryMemory { .. } => {
            "memory"
        }
        RouteIntent::SystemStatus => "orchestrator",
    }
}

fn intent_label(intent: &RouteIntent) -> &'static str {
    match intent {
        RouteIntent::SwitchBrowserTab { .. } => "cambiar_pestaña",
        RouteIntent::ListBrowserTabs => "listar_pestañas",
        RouteIntent::SwitchWorkspace { .. } => "cambiar_workspace",
        RouteIntent::OpenAppOrUrl { .. } => "abrir_app_o_url",
        RouteIntent::AnalyzeScreen { .. } => "analizar_pantalla",
        RouteIntent::SearchFiles { .. } => "buscar_archivos",
        RouteIntent::ReadFile { .. } => "leer_archivo",
        RouteIntent::ListTasks => "listar_tareas",
        RouteIntent::AddTask { .. } => "agregar_tarea",
        RouteIntent::QueryMemory { .. } => "consultar_memoria",
        RouteIntent::SystemStatus => "estado_sistema",
        RouteIntent::AskLlm { .. } => "consultar_llm",
    }
}

fn error_outcome(
    level: RouteLevel,
    executor: &str,
    err: CoreError,
    events: Vec<LiveEvent>,
    start: Instant,
) -> ExecutionOutcome {
    ExecutionOutcome {
        ok: false,
        level,
        executor: executor.into(),
        message: err.to_string(),
        needs_confirmation: matches!(err, CoreError::ConfirmationRequired(_)),
        events,
        latency_ms: start.elapsed().as_millis() as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Executor, ScreenCaptureBytes, ScreenCapturer};

    struct MockExec(&'static str);
    impl Executor for MockExec {
        fn id(&self) -> &'static str {
            self.0
        }
        fn description(&self) -> &'static str {
            "Mock executor"
        }
        fn has_side_effects(&self) -> bool {
            false
        }
        fn execute(
            &self,
            _intent: &RouteIntent,
            _memory: &MemoryContext,
            _history: &[ChatTurn],
            image: Option<&ScreenCaptureBytes>,
        ) -> crate::error::Result<String> {
            Ok(if let Some(img) = image {
                format!("ok:{}:img={}x{}", self.0, img.width, img.height)
            } else {
                format!("ok:{}", self.0)
            })
        }
    }

    struct MockCapturer;
    impl ScreenCapturer for MockCapturer {
        fn capture_compressed(&self) -> crate::error::Result<ScreenCaptureBytes> {
            Ok(ScreenCaptureBytes {
                mime_type: "image/jpeg".into(),
                bytes: vec![1, 2, 3],
                width: 1280,
                height: 720,
            })
        }
    }

    #[test]
    fn test_orchestrator_vision_flow_without_cycles() {
        let mut reg = ExecutorRegistry::new();
        reg.register(Arc::new(MockExec("llm")));
        reg.register(Arc::new(MockExec("browser_tabs")));
        reg.set_screen_capturer(Arc::new(MockCapturer));

        let orq = Orchestrator::new(TextNormalizer::default(), reg, None);
        let tab_res = orq.handle("vete a la pestaña 2", false, &[]);
        assert!(tab_res.ok);
        assert_eq!(tab_res.message, "ok:browser_tabs");

        let vis_res = orq.handle("dime qué ves en la pantalla", false, &[]);
        assert!(vis_res.ok);
        assert_eq!(vis_res.message, "ok:llm:img=1280x720");
    }
}
