//! Cliente IPC ultraligero para `assistant-io` (`assistant-cli` y `assistant-ui`).
//!
//! Envía peticiones JSON al demonio local en < 1 ms sobre socket Unix abstracto en Linux
//! o TCP loopback en Windows/macOS.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::{IpcRequest, IpcResponse};
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;
use thiserror::Error;

#[cfg(target_os = "linux")]
use std::os::linux::net::SocketAddrExt;
#[cfg(target_os = "linux")]
use std::os::unix::net::{SocketAddr, UnixStream};

#[derive(Debug, Error)]
pub enum IoClientError {
    #[error("el demonio assistant-daemon no está activo o no responde: {0}")]
    Connect(String),
    #[error("error de comunicación IPC: {0}")]
    Protocol(String),
}

/// Envía una petición `IpcRequest` al demonio local y devuelve su `IpcResponse`.
pub fn send_ipc(req: &IpcRequest) -> Result<IpcResponse, IoClientError> {
    let mut payload = serde_json::to_string(req)
        .map_err(|e| IoClientError::Protocol(e.to_string()))?;
    payload.push('\n');

    #[cfg(target_os = "linux")]
    {
        let sock_name = std::env::var("ASSISTANT_IPC_NAME")
            .unwrap_or_else(|_| "asistente-ia-local".to_string());
        let addr = SocketAddr::from_abstract_name(sock_name.as_bytes())
            .map_err(|e| IoClientError::Connect(e.to_string()))?;
        let mut stream = UnixStream::connect_addr(&addr)
            .map_err(|e| IoClientError::Connect(format!("@{sock_name}: {e}")))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        roundtrip(&mut stream, &payload)
    }

    #[cfg(not(target_os = "linux"))]
    {
        let bind_addr = std::env::var("ASSISTANT_IPC_TCP")
            .unwrap_or_else(|_| "127.0.0.1:47821".to_string());
        let mut stream = std::net::TcpStream::connect(&bind_addr)
            .map_err(|e| IoClientError::Connect(format!("{bind_addr}: {e}")))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        roundtrip(&mut stream, &payload)
    }
}

fn roundtrip<S>(stream: &mut S, payload: &str) -> Result<IpcResponse, IoClientError>
where
    S: std::io::Read + Write,
{
    stream
        .write_all(payload.as_bytes())
        .map_err(|e| IoClientError::Protocol(e.to_string()))?;
    stream
        .flush()
        .map_err(|e| IoClientError::Protocol(e.to_string()))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| IoClientError::Protocol(e.to_string()))?;
    serde_json::from_str::<IpcResponse>(line.trim())
        .map_err(|e| IoClientError::Protocol(format!("respuesta JSON inválida: {e}")))
}
