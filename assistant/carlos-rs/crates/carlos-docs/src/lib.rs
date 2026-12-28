//! Extractor nativo de documentos locales.
//!
//! Lee y extrae texto limpio de archivos TXT, Markdown, código, PDF, DOCX, ODT y PPTX con protección anti-zip-bomb para resúmenes y búsquedas.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_types::ExtractionResult;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{Map, Value};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;
use zip::ZipArchive;

pub const MAX_XML_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB anti-zip-bomb limit
pub const MAX_TEXT_BYTES: u64 = 20 * 1024 * 1024;

fn local_name(raw: &[u8]) -> &[u8] {
    match raw.iter().rposition(|&b| b == b':') {
        Some(idx) => &raw[idx + 1..],
        None => raw,
    }
}

fn read_zip_entry_capped(archive: &mut ZipArchive<File>, name: &str) -> Result<Vec<u8>, String> {
    let entry = archive
        .by_name(name)
        .map_err(|e| format!("No pude leer {name} del archivo ZIP: {e}"))?;
    if entry.size() > MAX_XML_BYTES {
        return Err(format!("Entrada XML excede límite seguro ({MAX_XML_BYTES} bytes): {name}"));
    }
    let mut buf = Vec::new();
    entry
        .take(MAX_XML_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Error leyendo {name}: {e}"))?;
    if buf.len() as u64 > MAX_XML_BYTES {
        return Err(format!("Entrada XML excede límite seguro ({MAX_XML_BYTES} bytes): {name}"));
    }
    Ok(buf)
}

fn extract_xml_paragraphs(xml: &[u8], para_tags: &[&[u8]], text_tag: Option<&[u8]>) -> Result<Vec<String>, String> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut in_para = false;
    let mut in_text = text_tag.is_none();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if para_tags.iter().any(|t| *t == name) {
                    in_para = true;
                    current.clear();
                } else if let Some(tt) = text_tag {
                    if name == tt {
                        in_text = true;
                    }
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if para_tags.iter().any(|t| *t == name) {
                    let trimmed = current.trim();
                    if !trimmed.is_empty() {
                        paragraphs.push(trimmed.to_string());
                    }
                    current.clear();
                    in_para = false;
                } else if let Some(tt) = text_tag {
                    if name == tt {
                        in_text = false;
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if in_para && in_text {
                    let unescaped = e.unescape().map_err(|err| format!("XML inválido: {err}"))?;
                    current.push_str(&unescaped);
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => return Err(format!("Error parseando XML: {err}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(paragraphs)
}

fn parse_slide_number(name: &str) -> Option<usize> {
    let rest = name.strip_prefix("ppt/slides/slide")?;
    let num_str = rest.strip_suffix(".xml")?;
    if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
        num_str.parse::<usize>().ok()
    } else {
        None
    }
}

pub fn extract_pptx(path: &Path) -> Result<ExtractionResult, String> {
    let file = File::open(path).map_err(|e| format!("No pude abrir PPTX: {e}"))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|_| "El archivo PPTX está corrupto o no es un ZIP válido.".to_string())?;

    let mut slide_entries: Vec<(usize, String)> = Vec::new();
    let mut all_names = std::collections::HashSet::new();
    for i in 0..archive.len() {
        let name = archive
            .by_index(i)
            .map_err(|e| format!("Entrada ZIP inválida: {e}"))?
            .name()
            .to_string();
        if let Some(num) = parse_slide_number(&name) {
            slide_entries.push((num, name.clone()));
        }
        all_names.insert(name);
    }

    if slide_entries.is_empty() {
        return Err("El archivo PPTX no contiene diapositivas.".to_string());
    }
    // Numeric sort: 1 < 2 < 10
    slide_entries.sort_by_key(|(num, _)| *num);

    let mut sections = Vec::with_capacity(slide_entries.len());
    let mut notes_count = 0usize;
    for (slide_num, slide_name) in &slide_entries {
        let xml = read_zip_entry_capped(&mut archive, slide_name)?;
        let lines = extract_xml_paragraphs(&xml, &[b"p"], Some(b"t"))?;
        let mut block = Vec::new();
        block.push(format!("--- Diapositiva {slide_num} ---"));
        block.extend(lines);

        let notes_name = format!("ppt/notesSlides/notesSlide{slide_num}.xml");
        if all_names.contains(&notes_name) {
            let nxml = read_zip_entry_capped(&mut archive, &notes_name)?;
            let nlines = extract_xml_paragraphs(&nxml, &[b"p"], Some(b"t"))?;
            if !nlines.is_empty() {
                notes_count += 1;
                block.push(format!("Notas: {}", nlines.join(" ")));
            }
        }
        sections.push(block.join("\n"));
    }

    let mut meta = Map::new();
    meta.insert(
        "slide_numbers".into(),
        Value::from(
            slide_entries
                .iter()
                .map(|(n, _)| Value::from(*n as u64))
                .collect::<Vec<_>>(),
        ),
    );
    meta.insert("notes_slides".into(), Value::from(notes_count as u64));

    Ok(ExtractionResult {
        path: path.display().to_string(),
        format_name: "pptx".into(),
        text: sections.join("\n\n"),
        pages_or_slides: slide_entries.len(),
        metadata: meta,
    })
}

pub fn extract_docx(path: &Path) -> Result<ExtractionResult, String> {
    let file = File::open(path).map_err(|e| format!("No pude abrir DOCX: {e}"))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|_| "El archivo DOCX está corrupto o no es un ZIP válido.".to_string())?;
    let xml = read_zip_entry_capped(&mut archive, "word/document.xml")?;
    let paragraphs = extract_xml_paragraphs(&xml, &[b"p"], Some(b"t"))?;
    let mut meta = Map::new();
    meta.insert("paragraphs".into(), Value::from(paragraphs.len() as u64));
    Ok(ExtractionResult {
        path: path.display().to_string(),
        format_name: "docx".into(),
        text: paragraphs.join("\n"),
        pages_or_slides: 1,
        metadata: meta,
    })
}

pub fn extract_odt(path: &Path) -> Result<ExtractionResult, String> {
    let file = File::open(path).map_err(|e| format!("No pude abrir ODT: {e}"))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|_| "El archivo ODT está corrupto o no es un ZIP válido.".to_string())?;
    let xml = read_zip_entry_capped(&mut archive, "content.xml")?;
    let paragraphs = extract_xml_paragraphs(&xml, &[b"p", b"h"], None)?;
    let mut meta = Map::new();
    meta.insert("paragraphs".into(), Value::from(paragraphs.len() as u64));
    Ok(ExtractionResult {
        path: path.display().to_string(),
        format_name: "odt".into(),
        text: paragraphs.join("\n"),
        pages_or_slides: 1,
        metadata: meta,
    })
}

pub fn extract_pdf(path: &Path) -> Result<ExtractionResult, String> {
    let out = Command::new("pdftotext")
        .args(["-layout", &path.display().to_string(), "-"])
        .output()
        .map_err(|e| format!("Error ejecutando pdftotext: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "pdftotext falló: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let pages = (text.matches('\u{c}').count() + usize::from(!text.trim().is_empty())).max(1);
    Ok(ExtractionResult {
        path: path.display().to_string(),
        format_name: "pdf".into(),
        text,
        pages_or_slides: pages,
        metadata: Map::new(),
    })
}

pub fn extract_plain_text(path: &Path) -> Result<ExtractionResult, String> {
    let meta_fs = fs::metadata(path).map_err(|e| format!("Archivo no encontrado: {e}"))?;
    if meta_fs.len() > MAX_TEXT_BYTES {
        return Err("Archivo demasiado grande.".into());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("No pude leer archivo de texto: {e}"))?;
    Ok(ExtractionResult {
        path: path.display().to_string(),
        format_name: "plain_text".into(),
        text,
        pages_or_slides: 1,
        metadata: Map::new(),
    })
}

pub fn extract_file(path: &Path) -> Result<ExtractionResult, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pptx" => extract_pptx(path),
        "docx" => extract_docx(path),
        "odt" => extract_odt(path),
        "pdf" => extract_pdf(path),
        "txt" | "md" | "markdown" | "csv" | "log" | "json" | "toml" | "yaml" | "yml" | "py" | "rs" | "js" | "ts" | "html" | "css" => {
            extract_plain_text(path)
        }
        other => Err(format!("Formato de documento no soportado: .{other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn test_pptx_numeric_order_and_notes() {
        let dir = std::env::temp_dir().join(format!("carlos_docs_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let pptx = dir.join("test.pptx");
        {
            let f = File::create(&pptx).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = SimpleFileOptions::default();
            z.start_file("ppt/slides/slide10.xml", opts).unwrap();
            z.write_all(b"<p:sld><a:p><a:t>Diez</a:t></a:p></p:sld>").unwrap();
            z.start_file("ppt/slides/slide1.xml", opts).unwrap();
            z.write_all(b"<p:sld><a:p><a:t>Uno</a:t></a:p></p:sld>").unwrap();
            z.start_file("ppt/slides/slide2.xml", opts).unwrap();
            z.write_all(b"<p:sld><a:p><a:t>Dos</a:t></a:p></p:sld>").unwrap();
            z.start_file("ppt/notesSlides/notesSlide2.xml", opts).unwrap();
            z.write_all(b"<p:notes><a:p><a:t>Nota dos</a:t></a:p></p:notes>").unwrap();
            z.finish().unwrap();
        }
        let res = extract_file(&pptx).unwrap();
        assert_eq!(res.pages_or_slides, 3);
        let i1 = res.text.find("--- Diapositiva 1 ---").unwrap();
        let i2 = res.text.find("--- Diapositiva 2 ---").unwrap();
        let i10 = res.text.find("--- Diapositiva 10 ---").unwrap();
        assert!(i1 < i2 && i2 < i10);
        assert!(res.text.contains("Notas: Nota dos"));
    }

    #[test]
    fn test_corrupt_pptx_rejected() {
        let dir = std::env::temp_dir().join(format!("carlos_docs_bad_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("bad.pptx");
        fs::write(&bad, b"not a zip").unwrap();
        assert!(extract_file(&bad).is_err());
    }
}
