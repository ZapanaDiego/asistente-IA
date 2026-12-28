//! Ejecutores de búsqueda (`ignore`) y lectura pura en Rust de archivos (`files`).
//!
//! `FileSearchExecutor` recorre carpetas permitidas respetando `.gitignore` (< 10 ms).
//! `FileReadExecutor` extrae texto de TXT, MD, DOCX, PPTX y ODT en Rust puro (`zip` + `quick-xml`)
//! sin LibreOffice ni Python, y usa `pdftotext` como respaldo para PDF si está disponible.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use assistant_core::text_normalizer::fold_spanish;
use assistant_core::{
    ChatTurn, CoreError, Executor, MemoryContext, Result, RouteIntent, ScreenCaptureBytes,
};
use ignore::WalkBuilder;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use zip::ZipArchive;

const MAX_UNCOMPRESSED_BYTES: usize = 8 * 1024 * 1024;
const MAX_OUTPUT_CHARS: usize = 4000;

/// Buscador ultrarrápido de archivos dentro de raíces autorizadas (`ignore` / motor ripgrep).
pub struct FileSearchExecutor {
    allowed_roots: Vec<PathBuf>,
}

impl FileSearchExecutor {
    #[must_use]
    pub fn new(allowed_roots: Vec<PathBuf>) -> Self {
        Self { allowed_roots }
    }
}

impl Executor for FileSearchExecutor {
    fn id(&self) -> &'static str {
        "files_search"
    }

    fn description(&self) -> &'static str {
        "Busca archivos de solo lectura dentro de carpetas permitidas respetando .gitignore"
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn execute(
        &self,
        intent: &RouteIntent,
        _memory: &MemoryContext,
        _history: &[ChatTurn],
        _image: Option<&ScreenCaptureBytes>,
    ) -> Result<String> {
        let RouteIntent::SearchFiles { query } = intent else {
            return Err(CoreError::InvalidInput("se esperaba SearchFiles".into()));
        };
        let needle = fold_spanish(query);
        let mut matches = Vec::new();

        for root in &self.allowed_roots {
            if !root.is_dir() {
                continue;
            }
            let walker = WalkBuilder::new(root)
                .max_depth(Some(5))
                .hidden(true)
                .build();
            for entry in walker.flatten() {
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy();
                if fold_spanish(&name).contains(&needle) {
                    matches.push(entry.path().display().to_string());
                    if matches.len() >= 15 {
                        break;
                    }
                }
            }
        }

        if matches.is_empty() {
            Ok(format!("No encontré archivos que coincidan con '{query}'."))
        } else {
            Ok(format!("Archivos encontrados ({}):\n- {}", matches.len(), matches.join("\n- ")))
        }
    }
}

/// Extractor de texto de solo lectura para documentos locales (TXT/MD/DOCX/PPTX/ODT/PDF).
pub struct FileReadExecutor;

impl Executor for FileReadExecutor {
    fn id(&self) -> &'static str {
        "files_read"
    }

    fn description(&self) -> &'static str {
        "Extrae texto de documentos locales (TXT, MD, DOCX, PPTX, ODT, PDF) en modo solo lectura"
    }

    fn has_side_effects(&self) -> bool {
        false
    }

    fn execute(
        &self,
        intent: &RouteIntent,
        _memory: &MemoryContext,
        _history: &[ChatTurn],
        _image: Option<&ScreenCaptureBytes>,
    ) -> Result<String> {
        let RouteIntent::ReadFile { path } = intent else {
            return Err(CoreError::InvalidInput("se esperaba ReadFile".into()));
        };
        let text = extract_text_from_path(Path::new(path))?;
        let truncated: String = text.chars().take(MAX_OUTPUT_CHARS).collect();
        Ok(truncated)
    }
}

/// Extrae texto limpio de un archivo soportado (con límite anti-zip-bomb en OOXML/ODF).
pub fn extract_text_from_path(path: &Path) -> Result<String> {
    if !path.is_file() {
        return Err(CoreError::Execution(format!(
            "Archivo no encontrado: {}",
            path.display()
        )));
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "txt" | "md" | "rs" | "toml" | "json" | "yaml" | "yml" | "csv" => fs::read_to_string(path)
            .map_err(|e| CoreError::Execution(format!("error leyendo archivo de texto: {e}"))),
        "docx" => extract_zip_xml(path, |name| name == "word/document.xml"),
        "odt" => extract_zip_xml(path, |name| name == "content.xml"),
        "pptx" => extract_zip_xml(path, |name| {
            name.starts_with("ppt/slides/slide") && name.ends_with(".xml")
        }),
        "pdf" => {
            let out = Command::new("pdftotext")
                .arg(path)
                .arg("-")
                .output()
                .map_err(|e| {
                    CoreError::Execution(format!(
                        "No se pudo invocar pdftotext para leer PDF ({e})"
                    ))
                })?;
            if !out.status.success() {
                return Err(CoreError::Execution("pdftotext devolvió error".into()));
            }
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        _ => Err(CoreError::InvalidInput(format!(
            "Formato no soportado todavía: .{ext}"
        ))),
    }
}

fn extract_zip_xml<F>(path: &Path, matcher: F) -> Result<String>
where
    F: Fn(&str) -> bool,
{
    let file = File::open(path)
        .map_err(|e| CoreError::Execution(format!("error abriendo archivo zip: {e}")))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| CoreError::Execution(format!("archivo comprimido inválido: {e}")))?;

    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
        .filter(|n| matcher(n))
        .collect();
    names.sort();

    let mut total_bytes = 0usize;
    let mut parts = Vec::new();

    for name in names {
        let entry = archive
            .by_name(&name)
            .map_err(|e| CoreError::Execution(format!("error leyendo {name}: {e}")))?;
        let mut limited = entry.take((MAX_UNCOMPRESSED_BYTES.saturating_sub(total_bytes)) as u64);
        let mut xml_buf = String::new();
        let read_n = limited
            .read_to_string(&mut xml_buf)
            .map_err(|e| CoreError::Execution(format!("error leyendo XML interno: {e}")))?;
        total_bytes += read_n;
        if total_bytes >= MAX_UNCOMPRESSED_BYTES {
            return Err(CoreError::SecurityDenied(
                "Archivo excede el límite seguro anti-zip-bomb (8 MB).".into(),
            ));
        }

        let mut reader = Reader::from_str(&xml_buf);
        let mut buf = Vec::new();
        let mut slide_text = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Text(e)) => {
                    if let Ok(t) = e.unescape() {
                        let clean = t.trim();
                        if !clean.is_empty() {
                            slide_text.push(clean.to_string());
                        }
                    }
                }
                Ok(Event::Eof) => break,
                Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
        if !slide_text.is_empty() {
            parts.push(slide_text.join(" "));
        }
    }

    Ok(parts.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn test_read_pptx_pure_rust() {
        let path = std::env::temp_dir().join(format!("assistant_test_{}.pptx", std::process::id()));
        let f = File::create(&path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        zw.start_file("ppt/slides/slide1.xml", SimpleFileOptions::default())
            .unwrap();
        zw.write_all(b"<p:sld><a:t>Sistemas Operativos</a:t><a:t>Planificacion CPU</a:t></p:sld>")
            .unwrap();
        zw.finish().unwrap();

        let text = extract_text_from_path(&path).unwrap();
        assert!(text.contains("Sistemas Operativos"));
        assert!(text.contains("Planificacion CPU"));
    }
}
