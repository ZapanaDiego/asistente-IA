//! Demonio headless local con IPC ultrarrápido y recarga automática (`assistant-daemon`).
//!
//! Mantiene en RAM el `Orchestrator`, la memoria plana (`MemoryStore`) vigilada con `notify`
//! (debounce 300 ms) y los ejecutores modulares, escuchando en socket Unix abstracto en Linux
//! (sin dejar archivos huérfanos) o loopback TCP local en otros sistemas.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::{IpcRequest, IpcResponse, Orchestrator, TextNormalizer};
use assistant_executors::build_default_registry;
use assistant_executors::llm::LlmConfig;
use assistant_memory::{MemoryStore, watcher};
use directories::UserDirs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;
#[cfg(target_os = "linux")]
use std::os::unix::net::{SocketAddr, UnixListener};

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct DaemonState {
    orchestrator: Orchestrator,
    memory: Arc<MemoryStore>,
    llm_provider: String,
    llm_model: String,
}

impl DaemonState {
    fn dispatch(&self, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::Ping => IpcResponse::Pong {
                version: VERSION.to_string(),
            },
            IpcRequest::Status => IpcResponse::StatusInfo {
                version: VERSION.to_string(),
                indexed_docs: self.memory.indexed_count(),
                llm_provider: self.llm_provider.clone(),
                llm_model: self.llm_model.clone(),
            },
            IpcRequest::ReloadMemory => IpcResponse::Reloaded {
                indexed_docs: self.memory.reload_index(),
            },
            IpcRequest::RunCommand {
                text,
                voice_mode,
                fast_only,
                history,
            } => {
                let outcome = self
                    .orchestrator
                    .handle_with_mode(&text, voice_mode, fast_only, &history);
                IpcResponse::Outcome(outcome)
            }
        }
    }
}

fn handle_stream<S>(mut stream: S, state: Arc<DaemonState>)
where
    S: std::io::Read + Write,
{
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }
    let resp = match serde_json::from_str::<IpcRequest>(line.trim()) {
        Ok(req) => state.dispatch(req),
        Err(err) => IpcResponse::Error {
            message: format!("petición IPC inválida: {err}"),
        },
    };
    if let Ok(mut json) = serde_json::to_string(&resp) {
        json.push('\n');
        let _ = stream.write_all(json.as_bytes());
        let _ = stream.flush();
    }
}

fn default_search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(u) = UserDirs::new() {
        if let Some(d) = u.desktop_dir() {
            roots.push(d.to_path_buf());
        }
        if let Some(d) = u.document_dir() {
            roots.push(d.to_path_buf());
        }
        let proj = u.home_dir().join("Proyectos");
        if proj.is_dir() {
            roots.push(proj);
        }
    }
    roots
}

fn main() {
    let memory = match MemoryStore::open_default() {
        Ok(m) => Arc::new(m),
        Err(e) => {
            eprintln!("[assistant-daemon] Error abriendo memoria plana: {e}");
            std::process::exit(1);
        }
    };

    let mem_for_watch = Arc::clone(&memory);
    let _watcher_guard = watcher::spawn_debounced_watcher(memory.root().to_path_buf(), move || {
        let n = mem_for_watch.reload_index();
        eprintln!("[assistant-daemon] Memoria recargada automáticamente ({n} docs)");
    });

    let cfg_path = std::env::var("ASSISTANT_LLM_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("config/llm.toml"));
    let llm_cfg = LlmConfig::load_or_default(&cfg_path);
    let (llm_provider, llm_model) = llm_cfg.active_summary();

    let normalizer = TextNormalizer::with_custom(memory.load_voice_dictionary());
    let registry = build_default_registry(llm_cfg, default_search_roots());
    let orchestrator = Orchestrator::new(normalizer, registry, Some(Arc::clone(&memory) as _));

    let state = Arc::new(DaemonState {
        orchestrator,
        memory,
        llm_provider,
        llm_model,
    });

    #[cfg(target_os = "linux")]
    {
        let sock_name = std::env::var("ASSISTANT_IPC_NAME")
            .unwrap_or_else(|_| "asistente-ia-local".to_string());
        let Ok(addr) = SocketAddr::from_abstract_name(sock_name.as_bytes()) else {
            eprintln!("[assistant-daemon] Nombre de socket abstracto inválido");
            std::process::exit(1);
        };
        let listener = match UnixListener::bind_addr(&addr) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[assistant-daemon] Error escuchando en socket abstracto @{sock_name}: {e}");
                std::process::exit(1);
            }
        };
        eprintln!(
            "[assistant-daemon] v{VERSION} activo en @{sock_name} (modelo: {}/{})",
            state.llm_provider, state.llm_model
        );
        for incoming in listener.incoming().flatten() {
            let st = Arc::clone(&state);
            thread::spawn(move || handle_stream(incoming, st));
        }
    }

    #[cfg(not(target_os = "linux"))]
    {
        let bind_addr = std::env::var("ASSISTANT_IPC_TCP")
            .unwrap_or_else(|_| "127.0.0.1:47821".to_string());
        let listener = match std::net::TcpListener::bind(&bind_addr) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[assistant-daemon] Error escuchando en {bind_addr}: {e}");
                std::process::exit(1);
            }
        };
        eprintln!(
            "[assistant-daemon] v{VERSION} activo en {bind_addr} (modelo: {}/{})",
            state.llm_provider, state.llm_model
        );
        for incoming in listener.incoming().flatten() {
            let st = Arc::clone(&state);
            thread::spawn(move || handle_stream(incoming, st));
        }
    }
}
