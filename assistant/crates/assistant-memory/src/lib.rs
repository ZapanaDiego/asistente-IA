//! Almacén de memoria plana sin SQL (`assistant-memory`).
//!
//! Administra `perfil.md`, `estilo.txt`, `diccionario_voz.json`, `tareas.md` (única fuente de verdad),
//! `proyectos/*.md` e `index.json` (BM25 + trigramas) con caché `(mtime, size)` en RAM.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

pub mod atomic;
pub mod index_bm25;
pub mod tasks_md;
pub mod watcher;

use assistant_core::{CoreError, MemoryContext, MemoryLookup};
use directories::ProjectDirs;
use index_bm25::MemoryIndex;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

#[derive(Debug, Default)]
struct CachedText {
    mtime: Option<SystemTime>,
    len: u64,
    content: String,
}

/// Repositorio local de memoria plana respaldado por archivos `.md`, `.txt` y `.json`.
pub struct MemoryStore {
    root: PathBuf,
    index: RwLock<MemoryIndex>,
    profile_cache: RwLock<CachedText>,
    style_cache: RwLock<CachedText>,
}

impl MemoryStore {
    /// Abre o inicializa la carpeta de memoria por defecto del sistema operativo (`~/.local/share` o `%LOCALAPPDATA%`).
    pub fn open_default() -> std::io::Result<Self> {
        let root = default_memory_dir();
        Self::open(&root)
    }

    /// Abre o inicializa una carpeta de memoria en `root` creando plantillas mínimas si faltan.
    pub fn open(root: &Path) -> std::io::Result<Self> {
        fs::create_dir_all(root.join("proyectos"))?;

        let perfil = root.join("perfil.md");
        if !perfil.is_file() {
            atomic::write_atomic_locked(
                &perfil,
                b"# Perfil\n\n- Usuario: Diego\n- Ubicacion: Arequipa, Peru (America/Lima, UTC-5)\n",
            )?;
        }
        let estilo = root.join("estilo.txt");
        if !estilo.is_file() {
            atomic::write_atomic_locked(
                &estilo,
                b"Espanol latinoamericano, tono cercano, tranquilo, respetuoso y practico.\n",
            )?;
        }
        let dict = root.join("diccionario_voz.json");
        if !dict.is_file() {
            atomic::write_atomic_locked(&dict, b"{\n  \"clasrum\": \"classroom\"\n}\n")?;
        }
        let tareas = root.join("tareas.md");
        if !tareas.is_file() {
            atomic::write_atomic_locked(&tareas, b"# Tareas Pendientes\n\n")?;
        }

        let index = MemoryIndex::rebuild(root).unwrap_or_else(|_| MemoryIndex::load_or_default(root));
        Ok(Self {
            root: root.to_path_buf(),
            index: RwLock::new(index),
            profile_cache: RwLock::new(CachedText::default()),
            style_cache: RwLock::new(CachedText::default()),
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Reconstruye `index.json` desde disco conservando el estado anterior si ocurre algún error.
    pub fn reload_index(&self) -> usize {
        if let Ok(fresh) = MemoryIndex::rebuild(&self.root) {
            let count = fresh.docs.len();
            if let Ok(mut guard) = self.index.write() {
                *guard = fresh;
            }
            return count;
        }
        self.indexed_count()
    }

    #[must_use]
    pub fn indexed_count(&self) -> usize {
        self.index.read().map(|i| i.docs.len()).unwrap_or(0)
    }

    /// Carga `diccionario_voz.json` para alimentar `TextNormalizer`.
    #[must_use]
    pub fn load_voice_dictionary(&self) -> HashMap<String, String> {
        fs::read_to_string(self.root.join("diccionario_voz.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn read_cached(path: &Path, cache: &RwLock<CachedText>) -> String {
        let Ok(meta) = fs::metadata(path) else {
            return String::new();
        };
        let mtime = meta.modified().ok();
        let len = meta.len();
        if let Ok(guard) = cache.read()
            && guard.len == len
            && guard.mtime == mtime
        {
            return guard.content.clone();
        }
        let text = fs::read_to_string(path).unwrap_or_default();
        if let Ok(mut guard) = cache.write() {
            guard.mtime = mtime;
            guard.len = len;
            guard.content = text.clone();
        }
        text
    }
}

impl MemoryLookup for MemoryStore {
    fn lookup(&self, query: &str, max_snippets: usize) -> MemoryContext {
        let profile_summary = Self::read_cached(&self.root.join("perfil.md"), &self.profile_cache)
            .chars()
            .take(300)
            .collect();
        let style_hint = Self::read_cached(&self.root.join("estilo.txt"), &self.style_cache)
            .chars()
            .take(200)
            .collect();
        let snippets = self
            .index
            .read()
            .map(|idx| idx.search(query, max_snippets))
            .unwrap_or_default();
        MemoryContext {
            profile_summary,
            style_hint,
            snippets,
        }
    }

    fn list_pending_tasks(&self) -> assistant_core::Result<Vec<String>> {
        tasks_md::read_pending_tasks(&self.root.join("tareas.md"))
            .map_err(|e| CoreError::Execution(format!("error leyendo tareas.md: {e}")))
    }

    fn append_task(&self, task_text: &str) -> assistant_core::Result<String> {
        let saved = tasks_md::append_task_md(&self.root.join("tareas.md"), task_text)
            .map_err(|e| CoreError::Execution(format!("error guardando tareas.md: {e}")))?;
        let _ = self.reload_index();
        Ok(saved)
    }
}

/// Directorio portable de memoria (`~/.local/share/asistente-ia/memoria` o `%LOCALAPPDATA%`).
#[must_use]
pub fn default_memory_dir() -> PathBuf {
    if let Some(proj) = ProjectDirs::from("pe", "diego", "asistente-ia") {
        return proj.data_local_dir().join("memoria");
    }
    PathBuf::from("memoria")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memory_store_end_to_end_without_sql() {
        let dir = std::env::temp_dir().join(format!("assistant_mem_test_{}", std::process::id()));
        let store = MemoryStore::open(&dir).unwrap();
        let added = store
            .append_task("[P1] @2026-12-30 Examen parcial La Salle #universidad")
            .unwrap();
        assert!(added.contains("Examen parcial La Salle"));

        let pending = store.list_pending_tasks().unwrap();
        assert!(pending.iter().any(|t| t.contains("Examen parcial La Salle")));

        let ctx = store.lookup("pendiente de la U", 3);
        assert!(!ctx.snippets.is_empty());
        assert!(ctx.profile_summary.contains("Diego"));
    }
}
