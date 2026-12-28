//! Monitor de cambios en disco con *debounce* (`watcher`, patrón Espanso).
//!
//! Vigila la carpeta de memoria plana usando `notify` y dispara recarga del índice BM25
//! agrupando ráfagas de guardado (300 ms) para no re-indexar en cada pulsación del editor.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Lanza un hilo ligero en segundo plano que vigila `dir` e invoca `on_reload` con debounce de 300 ms.
pub fn spawn_debounced_watcher<F>(dir: PathBuf, on_reload: F) -> notify::Result<RecommendedWatcher>
where
    F: Fn() + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = RecommendedWatcher::new(
        move |res| {
            let _ = tx.send(res);
        },
        Config::default(),
    )?;
    watcher.watch(&dir, RecursiveMode::Recursive)?;

    thread::spawn(move || {
        let debounce = Duration::from_millis(300);
        let mut pending_since: Option<Instant> = None;
        loop {
            match rx.recv_timeout(Duration::from_millis(120)) {
                Ok(Ok(ev)) => {
                    // Ignorar cambios en index.json y archivos temporales .tmp / .lock para evitar bucles
                    let relevant = ev.paths.iter().any(|p| {
                        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        !name.ends_with(".tmp")
                            && !name.ends_with(".lock")
                            && name != "index.json"
                    });
                    if relevant {
                        pending_since = Some(Instant::now());
                    }
                }
                Ok(Err(_)) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(t0) = pending_since
                        && t0.elapsed() >= debounce
                    {
                        pending_since = None;
                        on_reload();
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    Ok(watcher)
}
