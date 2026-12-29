//! Cliente CLI ligero `assistant-cli` para atajos rápidos y terminal (< 1 ms IPC).
//!
//! Permite enviar órdenes directas al demonio headless sin abrir la ventana flotante
//! (`ping`, `status`, `reload` o cualquier comando en español).
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::{IpcRequest, IpcResponse};
use assistant_io::send_ipc;
use std::env;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        println!(
            "Uso: assistant-cli <ping | status | reload | \"orden en español\">"
        );
        return ExitCode::SUCCESS;
    }

    let req = match args[0].as_str() {
        "ping" => IpcRequest::Ping,
        "status" => IpcRequest::Status,
        "reload" => IpcRequest::ReloadMemory,
        "--fast" => IpcRequest::RunCommand {
            text: args[1..].join(" "),
            voice_mode: false,
            fast_only: true,
            history: Vec::new(),
        },
        _ => IpcRequest::RunCommand {
            text: args.join(" "),
            voice_mode: false,
            fast_only: false,
            history: Vec::new(),
        },
    };

    match send_ipc(&req) {
        Ok(IpcResponse::Pong { version }) => println!("pong (assistant-daemon v{version})"),
        Ok(IpcResponse::StatusInfo {
            version,
            indexed_docs,
            llm_provider,
            llm_model,
        }) => {
            println!(
                "assistant-daemon v{version} | memoria: {indexed_docs} docs | IA: {llm_provider} ({llm_model})"
            );
        }
        Ok(IpcResponse::Reloaded { indexed_docs }) => {
            println!("Memoria recargada ({indexed_docs} documentos indexados).");
        }
        Ok(IpcResponse::Outcome(out)) => {
            println!(
                "[{:?} · {} · {} ms] {}",
                out.level, out.executor, out.latency_ms, out.message
            );
            if !out.ok {
                return ExitCode::from(1);
            }
        }
        Ok(IpcResponse::Error { message }) => {
            eprintln!("Error: {message}");
            return ExitCode::from(1);
        }
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::from(1);
        }
    }

    ExitCode::SUCCESS
}
