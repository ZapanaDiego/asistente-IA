//! Ventana flotante 100 % Rust (`egui` / `eframe`) para conversación en tiempo real (`assistant-ui`).
//!
//! Cliente ligero opcional: solo se abre cuando Diego quiere conversar en vivo con transcripción,
//! trazas de qué ejecutor está actuando, control explícito de micrófono y botón para limpiar turnos
//! y ahorrar tokens. Funciona de forma nativa en Linux y Windows sin WebView.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::{ChatTurn, IpcRequest, IpcResponse};
use assistant_io::send_ipc;
use eframe::egui;
use std::sync::mpsc::{self, Receiver};
use std::thread;

struct ChatMessage {
    sender: String,
    text: String,
    meta: String,
}

struct AssistantWindow {
    listening: bool,
    input_text: String,
    status_line: String,
    messages: Vec<ChatMessage>,
    history: Vec<ChatTurn>,
    pending_rx: Option<Receiver<Result<IpcResponse, String>>>,
}

impl Default for AssistantWindow {
    fn default() -> Self {
        Self {
            listening: true,
            input_text: String::new(),
            status_line: "● Escucha activa lista · conectado por IPC".to_string(),
            messages: vec![ChatMessage {
                sender: "Carlos".to_string(),
                text: "Hola Diego, soy Carlos. Dime qué necesitas o escribe aquí abajo.".to_string(),
                meta: "local".to_string(),
            }],
            history: Vec::new(),
            pending_rx: None,
        }
    }
}

impl AssistantWindow {
    fn submit_message(&mut self) {
        let text = self.input_text.trim().to_string();
        if text.is_empty() || self.pending_rx.is_some() {
            return;
        }
        self.input_text.clear();
        self.messages.push(ChatMessage {
            sender: "Tú".to_string(),
            text: text.clone(),
            meta: if self.listening { "voz/chat" } else { "chat" }.to_string(),
        });
        self.status_line = "⏳ Procesando en orquestador…".to_string();

        let history_snapshot = self.history.clone();
        let voice_mode = self.listening;
        let (tx, rx) = mpsc::channel();
        self.pending_rx = Some(rx);

        let user_turn = ChatTurn {
            role: "user".to_string(),
            content: text.clone(),
        };
        self.history.push(user_turn);
        if self.history.len() > 8 {
            let drain_n = self.history.len() - 8;
            self.history.drain(0..drain_n);
        }

        thread::spawn(move || {
            let res = send_ipc(&IpcRequest::RunCommand {
                text,
                voice_mode,
                history: history_snapshot,
            })
            .map_err(|e| e.to_string());
            let _ = tx.send(res);
        });
    }

    fn poll_pending(&mut self) {
        let finished = match &self.pending_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        if let Some(res) = finished {
            self.pending_rx = None;
            match res {
                Ok(IpcResponse::Outcome(out)) => {
                    let meta = format!("{:?} · {} · {} ms", out.level, out.executor, out.latency_ms);
                    self.messages.push(ChatMessage {
                        sender: "Carlos".to_string(),
                        text: out.message.clone(),
                        meta,
                    });
                    self.history.push(ChatTurn {
                        role: "assistant".to_string(),
                        content: out.message,
                    });
                    if self.history.len() > 8 {
                        let drain_n = self.history.len() - 8;
                        self.history.drain(0..drain_n);
                    }
                    self.status_line = if self.listening {
                        "● Escuchando".to_string()
                    } else {
                        "○ Micrófono silenciado".to_string()
                    };
                }
                Ok(IpcResponse::Error { message }) => {
                    self.messages.push(ChatMessage {
                        sender: "Sistema".to_string(),
                        text: message,
                        meta: "error".to_string(),
                    });
                    self.status_line = "⚠ Error IPC".to_string();
                }
                Ok(_) => {}
                Err(err) => {
                    self.messages.push(ChatMessage {
                        sender: "Sistema".to_string(),
                        text: format!("No pude conectar con assistant-daemon: {err}"),
                        meta: "offline".to_string(),
                    });
                    self.status_line = "⚠ Demonio apagado".to_string();
                }
            }
        }
    }
}

impl eframe::App for AssistantWindow {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_pending();
        if self.pending_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }

        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Carlos · Chat en vivo");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(if self.listening { "🎙 Activo" } else { "🔇 Silencio" })
                        .clicked()
                    {
                        self.listening = !self.listening;
                        self.status_line = if self.listening {
                            "● Escuchando".to_string()
                        } else {
                            "○ Micrófono silenciado".to_string()
                        };
                    }
                    if ui.button("Limpiar turnos").clicked() {
                        self.history.clear();
                        self.status_line = "✓ Historial de turnos limpiado (ahorro de tokens)".into();
                    }
                });
            });
            ui.small(&self.status_line);
        });

        egui::TopBottomPanel::bottom("composer").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let resp = ui.add_sized(
                    [ui.available_width() - 78.0, 28.0],
                    egui::TextEdit::singleline(&mut self.input_text)
                        .hint_text("Escribe o dicta una orden…"),
                );
                let enter_pressed = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Enviar").clicked() || enter_pressed {
                    self.submit_message();
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for msg in &self.messages {
                        ui.group(|ui| {
                            ui.horizontal(|ui| {
                                ui.strong(&msg.sender);
                                ui.weak(format!("({})", msg.meta));
                            });
                            ui.label(&msg.text);
                        });
                        ui.add_space(4.0);
                    }
                });
        });
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([380.0, 500.0])
            .with_always_on_top()
            .with_title("Carlos — Asistente Local"),
        ..Default::default()
    };
    eframe::run_native(
        "Carlos — Asistente Local",
        options,
        Box::new(|_cc| Ok(Box::new(AssistantWindow::default()))),
    )
}
