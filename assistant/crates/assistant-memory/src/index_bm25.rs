//! Índice ligero en texto plano (`index.json`) con búsqueda BM25 + trigramas (`index_bm25`).
//!
//! Indexa archivos `.md` y `.txt` de la carpeta de memoria guardando resumen de 1 línea,
//! etiquetas y sinónimos para recuperar contexto relevante en < 0.2 ms sin motores SQL ni vectoriales.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Neon (Medium)

use crate::atomic::write_atomic_locked;
use assistant_core::text_normalizer::fold_spanish;
use assistant_core::MemorySnippet;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

/// Entrada serializable en `index.json` por cada documento plano de memoria.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexedDoc {
    pub rel_path: String,
    pub title: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub excerpt: String,
    pub size_bytes: u64,
}

/// Índice completo serializado en `memoria/index.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryIndex {
    pub docs: Vec<IndexedDoc>,
}

/// Sinónimos frecuentes de Diego para puente semántico sin modelo vectorial pesado.
fn expand_synonyms(tokens: &[String]) -> Vec<String> {
    let mut out = tokens.to_vec();
    let pairs: &[(&str, &[&str])] = &[
        ("u", &["universidad", "salle", "clase", "examen", "tarea"]),
        ("uni", &["universidad", "salle", "clase", "examen"]),
        ("universidad", &["salle", "classroom", "curso", "examen"]),
        ("pendiente", &["tarea", "entrega", "recordatorio"]),
        ("pendientes", &["tareas", "entregas"]),
        ("chamba", &["trabajo", "san", "pablo"]),
        ("gym", &["entrenamiento", "gimnasio"]),
    ];
    for t in tokens {
        for (k, syns) in pairs {
            if t == k {
                for s in *syns {
                    out.push((*s).to_string());
                }
            }
        }
    }
    out
}

fn tokenize(raw: &str) -> Vec<String> {
    fold_spanish(raw)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn trigrams(word: &str) -> HashSet<String> {
    let padded = format!("  {word} ");
    let chars: Vec<char> = padded.chars().collect();
    let mut set = HashSet::new();
    for w in chars.windows(3) {
        set.insert(w.iter().collect());
    }
    set
}

fn trigram_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    if a.len() < 3 || b.len() < 3 {
        return 0.0;
    }
    let ta = trigrams(a);
    let tb = trigrams(b);
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count() as f64;
    if union == 0.0 { 0.0 } else { inter / union }
}

impl MemoryIndex {
    /// Escanea `base_dir` (`.md` y `.txt`, incluyendo `proyectos/*.md`), construye el índice y guarda `index.json`.
    pub fn rebuild(base_dir: &Path) -> std::io::Result<Self> {
        let mut docs = Vec::new();
        collect_docs(base_dir, base_dir, &mut docs)?;
        docs.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let index = Self { docs };
        let bytes = serde_json::to_vec_pretty(&index)
            .map_err(std::io::Error::other)?;
        write_atomic_locked(&base_dir.join("index.json"), &bytes)?;
        Ok(index)
    }

    /// Carga `index.json` desde disco o devuelve un índice vacío si no existe o está dañado.
    #[must_use]
    pub fn load_or_default(base_dir: &Path) -> Self {
        let path = base_dir.join("index.json");
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Busca los `top_k` documentos más relevantes combinando BM25 ligero + similitud de trigramas.
    #[must_use]
    pub fn search(&self, query: &str, top_k: usize) -> Vec<MemorySnippet> {
        if self.docs.is_empty() || top_k == 0 {
            return Vec::new();
        }
        let q_tokens = expand_synonyms(&tokenize(query));
        if q_tokens.is_empty() {
            return Vec::new();
        }

        let n_docs = self.docs.len() as f64;
        let doc_tokens: Vec<Vec<String>> = self
            .docs
            .iter()
            .map(|d| {
                tokenize(&format!(
                    "{} {} {} {}",
                    d.title,
                    d.summary,
                    d.tags.join(" "),
                    d.excerpt
                ))
            })
            .collect();

        let avg_dl = (doc_tokens.iter().map(Vec::len).sum::<usize>() as f64 / n_docs).max(1.0);
        let mut df: HashMap<&str, usize> = HashMap::new();
        for toks in &doc_tokens {
            let unique: HashSet<&str> = toks.iter().map(String::as_str).collect();
            for u in unique {
                *df.entry(u).or_insert(0) += 1;
            }
        }

        let k1 = 1.5_f64;
        let b = 0.75_f64;
        let mut scored: Vec<(f64, &IndexedDoc)> = Vec::new();

        for (doc, toks) in self.docs.iter().zip(doc_tokens.iter()) {
            let dl = toks.len() as f64;
            let mut tf_map: HashMap<&str, usize> = HashMap::new();
            for t in toks {
                *tf_map.entry(t.as_str()).or_insert(0) += 1;
            }

            let mut score = 0.0_f64;
            for qt in &q_tokens {
                if let Some(&tf_raw) = tf_map.get(qt.as_str()) {
                    let tf = tf_raw as f64;
                    let doc_freq = *df.get(qt.as_str()).unwrap_or(&0) as f64;
                    let idf = ((n_docs - doc_freq + 0.5) / (doc_freq + 0.5) + 1.0).ln();
                    score += idf * ((tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b + b * (dl / avg_dl))));
                } else {
                    // Respaldo difuso por trigramas para errores tipográficos o plurales
                    let best_fuzzy = toks
                        .iter()
                        .map(|dt| trigram_similarity(qt, dt))
                        .fold(0.0_f64, f64::max);
                    if best_fuzzy >= 0.55 {
                        score += best_fuzzy * 0.6;
                    }
                }
            }

            if score > 0.0 {
                scored.push((score, doc));
            }
        }

        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        scored
            .into_iter()
            .take(top_k)
            .map(|(_, d)| MemorySnippet {
                source: d.rel_path.clone(),
                summary: d.summary.clone(),
                excerpt: d.excerpt.clone(),
            })
            .collect()
    }
}

fn collect_docs(root: &Path, current: &Path, out: &mut Vec<IndexedDoc>) -> std::io::Result<()> {
    if !current.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_docs(root, &path, out)?;
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "md" | "txt") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");

        let mut title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("nota")
            .to_string();
        let mut summary = String::new();
        let mut tags = Vec::new();

        for line in raw.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Some(h) = t.strip_prefix("# ") {
                title = h.trim().to_string();
            } else if summary.is_empty() && !t.starts_with("<!--") {
                summary = t.chars().take(140).collect();
            }
            for tok in t.split_whitespace() {
                if tok.starts_with('#') && tok.len() > 1 && !tok.starts_with("##") {
                    let clean_tag = tok[1..]
                        .trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
                        .to_lowercase();
                    if !clean_tag.is_empty() && !tags.contains(&clean_tag) {
                        tags.push(clean_tag);
                    }
                }
            }
        }
        if summary.is_empty() {
            summary = title.clone();
        }
        let excerpt: String = raw.chars().take(420).collect();
        let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

        out.push(IndexedDoc {
            rel_path: rel,
            title,
            summary,
            tags,
            excerpt,
            size_bytes,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bm25_and_synonyms_find_university_exam() {
        let idx = MemoryIndex {
            docs: vec![
                IndexedDoc {
                    rel_path: "tareas.md".into(),
                    title: "Tareas".into(),
                    summary: "Examen parcial La Salle de Compiladores".into(),
                    tags: vec!["universidad".into(), "salle".into()],
                    excerpt: "- [ ] [P1] Examen parcial La Salle".into(),
                    size_bytes: 64,
                },
                IndexedDoc {
                    rel_path: "proyectos/gym.md".into(),
                    title: "Rutina".into(),
                    summary: "Plan de entrenamiento espalda y piernas".into(),
                    tags: vec!["gym".into()],
                    excerpt: "Dominadas 4x8".into(),
                    size_bytes: 32,
                },
            ],
        };

        let hits = idx.search("¿qué tengo pendiente para la U?", 2);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].source, "tareas.md");
    }
}
