//! Read-only Gmail client, 0..100 importance scorer, thread deduplicator, and SQLite FTS5 index.
//!
//! 100% compatible port of `/home/diego/.local/bin/carlos-universidad` (Gmail functions)
//! and `/home/diego/.local/lib/carlos/core/mail_search.py`.

use crate::classroom::classroom;
use crate::oauth::{
    UniConfig, access_token, api_get_with_config, append_index_md, base64url_decode, form_urlencode,
    safe_name, unique_path, url_encode, url_encode_with_safe, verified_token,
};
use carlos_types::{fold_text, lima_tz, now_lima};
use chrono::{DateTime, NaiveDateTime};
use regex::Regex;
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

pub const DEFAULT_NOISE_DOMAINS: &[&str] = &[
    "notifications@github.com",
    "github.com",
    "freelancer.com",
    "notifications.freelancer.com",
    "linkedin.com",
    "workana.com",
    "airbnb.com",
];

pub const DEFAULT_VIP_SENDERS: &[&str] = &[
    "secretaria-academica@ulasalle.edu.pe",
    "bienestar@ulasalle.edu.pe",
    "investigacion@ulasalle.edu.pe",
    "contacto@ejemplo.edu",
    "psicopedagogia@ulasalle.edu.pe",
    "defensoriauniversitaria@ulasalle.edu.pe",
    "extension@ulasalle.edu.pe",
    "prodac@ulasalle.edu.pe",
];

pub const DEFAULT_BULK_SENDERS: &[&str] = &[
    "pastoral@ulasalle.edu.pe",
    "institucional@ulasalle.edu.pe",
    "comunicaciones@ulasalle.edu.pe",
    "no-reply@",
    "noreply@",
];

pub const DEFAULT_PRIORITY_KEYWORDS: &[&str] = &[
    "examen",
    "parcial",
    "final",
    "entrega",
    "entregable",
    "plazo",
    "vencimiento",
    "vence",
    "nota",
    "notas",
    "calificacion",
    "matricula",
    "practicas",
    "beca",
    "proyecto",
    "sustentacion",
    "exposicion",
    "laboratorio",
    "credito extracurricular",
    "creditos extracurriculares",
    "obligatorio",
    "ultimo aviso",
    "urgente",
    "evaluacion",
    "resultados",
    "diploma",
    "constancia",
    "certificado",
];

fn default_profiles() -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert(
        "universidad".to_string(),
        "(label:Universidad OR from:ulasalle.edu.pe OR from:classroom.google.com)".to_string(),
    );
    m.insert("limpio".to_string(), String::new());
    m.insert(
        "trabajo".to_string(),
        "(from:linkedin.com OR from:freelancer.com OR from:workana.com)".to_string(),
    );
    m.insert("foros".to_string(), "category:forums".to_string());
    m.insert("todos".to_string(), String::new());
    m
}

fn time_op_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(?:newer_than|older_than|after|before):").unwrap())
}

fn email_angle_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<([^>]+@[^>]+)>").unwrap())
}

fn email_plain_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})").unwrap())
}

fn meeting_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:meet\.google\.com|zoom\.us|teams\.microsoft\.com)").unwrap()
    })
}

fn doc_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.(?:pdf|pptx?|docx?|xlsx?|odt|csv|zip)$").unwrap())
}

fn url_find_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"https?://[^\s<>"']+"#).unwrap())
}

fn fts_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z0-9ÁÉÍÓÚáéíóúÑñ_.-]+").unwrap())
}

/// Extract normalized lowercase email address from a `From` header.
pub fn extract_email_address(raw_sender: &str) -> String {
    let s = raw_sender.trim();
    if let Some(cap) = email_angle_re().captures(s) {
        if let Some(m) = cap.get(1) {
            return m.as_str().trim().to_lowercase();
        }
    }
    if let Some(cap) = email_plain_re().captures(s) {
        if let Some(m) = cap.get(1) {
            return m.as_str().trim().to_lowercase();
        }
    }
    s.to_lowercase()
}

/// Parse RFC-2822 email `Date` header into `(ISO America/Lima minute precision, unix_ts)`.
pub fn parse_email_date_lima(raw_date: &str) -> (String, i64) {
    let trimmed = raw_date.trim();
    if trimmed.is_empty() {
        return (String::new(), 0);
    }
    // Strip trailing parenthetical comment like ` (UTC)` or ` (PET)` if present
    let cleaned = match trimmed.find(" (") {
        Some(idx) => trimmed[..idx].trim(),
        None => trimmed,
    };

    if let Ok(dt) = DateTime::parse_from_rfc2822(cleaned) {
        let local_dt = dt.with_timezone(&lima_tz());
        return (
            local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
            local_dt.timestamp(),
        );
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        let local_dt = dt.with_timezone(&lima_tz());
        return (
            local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
            local_dt.timestamp(),
        );
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(cleaned) {
        let local_dt = dt.with_timezone(&lima_tz());
        return (
            local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
            local_dt.timestamp(),
        );
    }
    // Common fallback formats without weekday or without timezone
    for fmt in &[
        "%d %b %Y %H:%M:%S %z",
        "%a, %d %b %Y %H:%M %z",
        "%d %b %Y %H:%M %z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(cleaned, fmt) {
            let local_dt = dt.with_timezone(&lima_tz());
            return (
                local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
                local_dt.timestamp(),
            );
        }
    }
    for naive_fmt in &["%a, %d %b %Y %H:%M:%S", "%d %b %Y %H:%M:%S"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(cleaned, naive_fmt) {
            if let Some(local_dt) = ndt.and_local_timezone(lima_tz()).single() {
                return (
                    local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
                    local_dt.timestamp(),
                );
            }
        }
    }
    (String::new(), 0)
}

#[derive(Debug, Clone)]
pub struct MailFilterConfig {
    pub profiles: HashMap<String, String>,
    pub excluded_noise_domains: Vec<String>,
    pub vip_senders: Vec<String>,
    pub bulk_senders: Vec<String>,
    pub priority_keywords: Vec<String>,
}

impl Default for MailFilterConfig {
    fn default() -> Self {
        Self {
            profiles: default_profiles(),
            excluded_noise_domains: DEFAULT_NOISE_DOMAINS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            vip_senders: DEFAULT_VIP_SENDERS.iter().map(|s| s.to_string()).collect(),
            bulk_senders: DEFAULT_BULK_SENDERS.iter().map(|s| s.to_string()).collect(),
            priority_keywords: DEFAULT_PRIORITY_KEYWORDS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

impl MailFilterConfig {
    pub fn load_from_path(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(raw_text) = fs::read_to_string(path) else {
            return cfg;
        };
        let Ok(parsed) = raw_text.parse::<toml::Table>() else {
            return cfg;
        };

        if let Some(profiles) = parsed.get("profiles").and_then(|v| v.as_table()) {
            for (k, v) in profiles {
                if let Some(s) = v.as_str() {
                    cfg.profiles.insert(k.to_lowercase(), s.to_string());
                }
            }
        }
        if let Some(noise) = parsed
            .get("filters")
            .and_then(|v| v.get("excluded_noise_domains"))
            .and_then(|v| v.as_array())
        {
            cfg.excluded_noise_domains = noise
                .iter()
                .filter_map(|x| x.as_str())
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(imp) = parsed.get("importance").and_then(|v| v.as_table()) {
            if let Some(vips) = imp.get("vip_senders").and_then(|v| v.as_array()) {
                cfg.vip_senders = vips
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            if let Some(bulk) = imp.get("bulk_senders").and_then(|v| v.as_array()) {
                cfg.bulk_senders = bulk
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.trim().to_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            if let Some(kws) = imp.get("priority_keywords").and_then(|v| v.as_array()) {
                cfg.priority_keywords = kws
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(fold_text)
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        cfg
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniMailSummary {
    pub id: String,
    pub thread_id: String,
    pub fecha_raw: String,
    pub fecha_arequipa: String,
    pub fecha_ts: i64,
    pub de: String,
    pub remitente_email: String,
    pub asunto: String,
    pub fragmento: String,
    pub etiquetas: Vec<String>,
    pub no_leido: bool,
    pub importante_gmail: bool,
    pub destacado: bool,
    pub tiene_adjuntos: bool,
    pub adjuntos: Vec<String>,
    pub es_lista_masiva: bool,
    pub puntaje: i32,
    pub motivos: Vec<String>,
    pub enlace: String,
}

impl UniMailSummary {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniMailThreadMessage {
    pub id: String,
    pub fecha_arequipa: String,
    pub de: String,
    pub asunto: String,
    pub contenido: String,
    pub enlaces: Vec<String>,
    pub adjuntos: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UniMailThread {
    pub thread_id: String,
    pub asunto: String,
    pub total_mensajes: usize,
    pub mensajes: Vec<UniMailThreadMessage>,
}

pub struct MailQueryBuilder {
    pub config: MailFilterConfig,
}

impl MailQueryBuilder {
    pub fn new(config: MailFilterConfig) -> Self {
        Self { config }
    }

    pub fn build(
        &self,
        raw_query: &str,
        profile: &str,
        days: Option<i64>,
        has_attachment: bool,
        unread_only: bool,
    ) -> String {
        let prof = if profile.trim().is_empty() {
            "limpio".to_string()
        } else {
            profile.trim().to_lowercase()
        };
        let mut parts: Vec<String> = Vec::new();

        if let Some(clause) = self.config.profiles.get(&prof) {
            if !clause.is_empty() {
                parts.push(clause.clone());
            }
        }

        if matches!(prof.as_str(), "limpio" | "universidad" | "foros") {
            let raw_low = raw_query.to_lowercase();
            let exclusions: Vec<String> = self
                .config
                .excluded_noise_domains
                .iter()
                .filter(|dom| !dom.is_empty() && !raw_low.contains(dom.as_str()))
                .map(|dom| format!("-from:{dom}"))
                .collect();
            if !exclusions.is_empty() {
                parts.push(exclusions.join(" "));
            }
        }

        let q = raw_query.trim();
        if !q.is_empty() {
            parts.push(q.to_string());
        }

        let q_low = q.to_lowercase();
        if has_attachment && !q_low.contains("has:attachment") {
            parts.push("has:attachment".to_string());
        }
        if unread_only && !q_low.contains("is:unread") {
            parts.push("is:unread".to_string());
        }

        if let Some(d) = days {
            if d > 0 && !time_op_re().is_match(q) {
                parts.push(format!("newer_than:{d}d"));
            }
        }

        parts
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Deterministic 0..100 importance scorer for university emails.
pub struct ImportanceScorer {
    pub config: MailFilterConfig,
}

impl ImportanceScorer {
    pub fn new(config: MailFilterConfig) -> Self {
        Self { config }
    }

    pub fn score(&self, msg: &UniMailSummary, now_ts: Option<i64>) -> UniMailSummary {
        let now = now_ts.unwrap_or_else(|| now_lima().timestamp());
        let mut pts: i32 = 0;
        let mut reasons: Vec<String> = Vec::new();

        let email = msg.remitente_email.to_lowercase();
        let domain = email
            .rsplit_once('@')
            .map(|(_, d)| d)
            .unwrap_or("");
        let folded_subj = fold_text(&msg.asunto);
        let folded_text = format!("{folded_subj} {}", fold_text(&msg.fragmento));

        let is_noise = self.config.excluded_noise_domains.iter().any(|n| {
            email == *n || domain == *n || domain.ends_with(&format!(".{n}"))
        });
        let is_vip = self.config.vip_senders.iter().any(|v| email == *v);
        let is_bulk_sender = self.config.bulk_senders.iter().any(|b| {
            (b.ends_with('@') && email.starts_with(b.as_str())) || email == *b
        });
        let is_ulasalle = domain == "ulasalle.edu.pe" || domain.ends_with(".ulasalle.edu.pe");
        let is_classroom = domain == "classroom.google.com";
        let is_self = email == "usuario@ejemplo.edu";

        if is_noise {
            pts -= 60;
            reasons.push("remitente externo ruidoso".to_string());
        } else if is_self {
            pts += 5;
            reasons.push("enviado por ti".to_string());
        } else if is_vip {
            pts += 35;
            reasons.push("remitente institucional VIP".to_string());
        } else if is_ulasalle && !is_bulk_sender && !msg.es_lista_masiva {
            pts += 35;
            reasons.push("docente o correo directo ULASALLE".to_string());
        } else if is_classroom {
            pts += 22;
            reasons.push("aviso de Google Classroom".to_string());
        } else if is_ulasalle {
            pts += 25;
            reasons.push("comunicado ULASALLE".to_string());
        }

        if msg.destacado {
            pts += 25;
            reasons.push("destacado en Gmail".to_string());
        } else if msg.importante_gmail && !is_noise {
            pts += 15;
            reasons.push("marcado importante por Gmail".to_string());
        }

        if folded_subj.starts_with("re:") && !is_noise {
            pts += 15;
            reasons.push("hilo con respuesta directa".to_string());
        }

        let matched_kw: Vec<&str> = self
            .config
            .priority_keywords
            .iter()
            .map(|s| s.as_str())
            .filter(|kw| !kw.is_empty() && folded_text.contains(kw))
            .collect();
        if !matched_kw.is_empty() && !is_noise {
            pts += 20;
            let top_two = matched_kw.into_iter().take(2).collect::<Vec<_>>().join(", ");
            reasons.push(format!("clave académica ({top_two})"));
        }

        let has_doc_att = msg.adjuntos.iter().any(|a| doc_ext_re().is_match(a));
        if (msg.tiene_adjuntos || has_doc_att) && !is_noise {
            pts += 15;
            reasons.push("incluye adjuntos".to_string());
        } else if meeting_link_re().is_match(&msg.fragmento) && !is_noise {
            pts += 12;
            reasons.push("enlace de reunión".to_string());
        }

        let age_days = if msg.fecha_ts > 0 {
            (now - msg.fecha_ts) as f64 / 86400.0
        } else {
            999.0
        };
        if msg.no_leido && age_days <= 7.0 && !is_noise {
            pts += 10;
            reasons.push("no leído reciente".to_string());
        }

        if (msg.es_lista_masiva || is_bulk_sender) && !is_vip && !is_classroom {
            pts -= 15;
            reasons.push("lista o boletín masivo".to_string());
        }

        let clamped = pts.clamp(0, 100);
        let mut out = msg.clone();
        out.puntaje = clamped;
        out.motivos = reasons;
        out
    }

    pub fn rank(&self, messages: &[UniMailSummary], now_ts: Option<i64>) -> Vec<UniMailSummary> {
        let mut scored: Vec<UniMailSummary> =
            messages.iter().map(|m| self.score(m, now_ts)).collect();
        scored.sort_by(|a, b| {
            b.puntaje
                .cmp(&a.puntaje)
                .then_with(|| b.fecha_ts.cmp(&a.fecha_ts))
        });
        scored
    }
}

/// Collapse messages sharing a `thread_id`, keeping the highest-ranked representative + thread count.
pub fn dedupe_by_thread(messages: &[UniMailSummary]) -> Vec<(UniMailSummary, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut best: HashMap<String, UniMailSummary> = HashMap::new();
    let mut order: Vec<String> = Vec::new();

    for msg in messages {
        let tid = if msg.thread_id.is_empty() {
            msg.id.clone()
        } else {
            msg.thread_id.clone()
        };
        *counts.entry(tid.clone()).or_insert(0) += 1;
        match best.get(&tid) {
            None => {
                best.insert(tid.clone(), msg.clone());
                order.push(tid);
            }
            Some(prev) => {
                if (msg.puntaje, msg.fecha_ts) > (prev.puntaje, prev.fecha_ts) {
                    best.insert(tid, msg.clone());
                }
            }
        }
    }

    let mut result: Vec<(UniMailSummary, usize)> = order
        .into_iter()
        .filter_map(|tid| {
            let cnt = counts.get(&tid).copied().unwrap_or(1);
            best.remove(&tid).map(|b| (b, cnt))
        })
        .collect();
    result.sort_by(|a, b| {
        b.0.puntaje
            .cmp(&a.0.puntaje)
            .then_with(|| b.0.fecha_ts.cmp(&a.0.fecha_ts))
    });
    result
}

/// Local SQLite FTS5 index (`~/.local/share/carlos/mail_index.db`) with diacritic removal.
pub struct MailFtsIndex {
    pub db_path: PathBuf,
}

impl MailFtsIndex {
    pub fn new(db_path: PathBuf) -> Self {
        Self { db_path }
    }

    fn connect(&self, readonly: bool) -> Result<Connection, rusqlite::Error> {
        if readonly {
            let conn = Connection::open_with_flags(
                &self.db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            let _ = conn.busy_timeout(Duration::from_secs(10));
            Ok(conn)
        } else {
            if let Some(parent) = self.db_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            let conn = Connection::open(&self.db_path)?;
            let _ = conn.busy_timeout(Duration::from_secs(10));
            let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
            Ok(conn)
        }
    }

    pub fn ensure_schema(&self) -> Result<(), String> {
        let conn = self
            .connect(false)
            .map_err(|e| format!("Error abriendo SQLite FTS5: {e}"))?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                fecha_raw TEXT NOT NULL,
                fecha_arequipa TEXT NOT NULL,
                fecha_ts INTEGER NOT NULL,
                de TEXT NOT NULL,
                remitente_email TEXT NOT NULL,
                asunto TEXT NOT NULL,
                fragmento TEXT NOT NULL,
                etiquetas_json TEXT NOT NULL,
                no_leido INTEGER NOT NULL,
                importante_gmail INTEGER NOT NULL,
                destacado INTEGER NOT NULL,
                tiene_adjuntos INTEGER NOT NULL,
                adjuntos_json TEXT NOT NULL,
                es_lista_masiva INTEGER NOT NULL,
                puntaje INTEGER NOT NULL,
                motivos_json TEXT NOT NULL,
                enlace TEXT NOT NULL,
                synced_ts INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_fecha_ts ON messages(fecha_ts DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_puntaje ON messages(puntaje DESC, fecha_ts DESC);
            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                id UNINDEXED,
                de,
                asunto,
                fragmento,
                adjuntos,
                tokenize='unicode61 remove_diacritics 2'
            );
            ",
        )
        .map_err(|e| format!("Error creando esquema FTS5: {e}"))?;
        Ok(())
    }

    pub fn upsert_many(&self, summaries: &[UniMailSummary]) -> Result<usize, String> {
        if summaries.is_empty() {
            return Ok(0);
        }
        self.ensure_schema()?;
        let now_ts = now_lima().timestamp();
        let mut conn = self
            .connect(false)
            .map_err(|e| format!("Error conectando SQLite FTS5: {e}"))?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("Error iniciando transacción FTS5: {e}"))?;

        for m in summaries {
            let etiquetas_json = serde_json::to_string(&m.etiquetas).unwrap_or_else(|_| "[]".into());
            let adjuntos_json = serde_json::to_string(&m.adjuntos).unwrap_or_else(|_| "[]".into());
            let motivos_json = serde_json::to_string(&m.motivos).unwrap_or_else(|_| "[]".into());
            let adj_space = m.adjuntos.join(" ");

            tx.execute(
                "INSERT OR REPLACE INTO messages (
                    id, thread_id, fecha_raw, fecha_arequipa, fecha_ts,
                    de, remitente_email, asunto, fragmento, etiquetas_json,
                    no_leido, importante_gmail, destacado, tiene_adjuntos,
                    adjuntos_json, es_lista_masiva, puntaje, motivos_json,
                    enlace, synced_ts
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
                params![
                    m.id,
                    m.thread_id,
                    m.fecha_raw,
                    m.fecha_arequipa,
                    m.fecha_ts,
                    m.de,
                    m.remitente_email,
                    m.asunto,
                    m.fragmento,
                    etiquetas_json,
                    m.no_leido as i32,
                    m.importante_gmail as i32,
                    m.destacado as i32,
                    m.tiene_adjuntos as i32,
                    adjuntos_json,
                    m.es_lista_masiva as i32,
                    m.puntaje,
                    motivos_json,
                    m.enlace,
                    now_ts,
                ],
            )
            .map_err(|e| format!("Error insertando mensaje en SQLite: {e}"))?;

            tx.execute("DELETE FROM messages_fts WHERE id = ?1", params![m.id])
                .map_err(|e| format!("Error actualizando FTS5: {e}"))?;
            tx.execute(
                "INSERT INTO messages_fts (id, de, asunto, fragmento, adjuntos) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![m.id, m.de, m.asunto, m.fragmento, adj_space],
            )
            .map_err(|e| format!("Error indexando FTS5: {e}"))?;
        }

        tx.commit()
            .map_err(|e| format!("Error confirmando transacción FTS5: {e}"))?;
        Ok(summaries.len())
    }

    pub fn sanitize_fts_query(raw_query: &str) -> String {
        let mut clean = Vec::new();
        for m in fts_token_re().find_iter(raw_query) {
            let tok = m.as_str();
            if tok.contains(':') || tok.chars().count() < 2 {
                continue;
            }
            let safe = tok.replace('"', "");
            if !safe.is_empty() {
                clean.push(format!("\"{safe}\"*"));
            }
        }
        clean.join(" AND ")
    }

    fn row_to_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<UniMailSummary> {
        let etiquetas_str: String = row.get("etiquetas_json")?;
        let adjuntos_str: String = row.get("adjuntos_json")?;
        let motivos_str: String = row.get("motivos_json")?;
        Ok(UniMailSummary {
            id: row.get("id")?,
            thread_id: row.get("thread_id")?,
            fecha_raw: row.get("fecha_raw")?,
            fecha_arequipa: row.get("fecha_arequipa")?,
            fecha_ts: row.get("fecha_ts")?,
            de: row.get("de")?,
            remitente_email: row.get("remitente_email")?,
            asunto: row.get("asunto")?,
            fragmento: row.get("fragmento")?,
            etiquetas: serde_json::from_str(&etiquetas_str).unwrap_or_default(),
            no_leido: row.get::<_, i32>("no_leido")? != 0,
            importante_gmail: row.get::<_, i32>("importante_gmail")? != 0,
            destacado: row.get::<_, i32>("destacado")? != 0,
            tiene_adjuntos: row.get::<_, i32>("tiene_adjuntos")? != 0,
            adjuntos: serde_json::from_str(&adjuntos_str).unwrap_or_default(),
            es_lista_masiva: row.get::<_, i32>("es_lista_masiva")? != 0,
            puntaje: row.get("puntaje")?,
            motivos: serde_json::from_str(&motivos_str).unwrap_or_default(),
            enlace: row.get("enlace")?,
        })
    }

    pub fn search(&self, query: &str, days: Option<i64>, limit: usize) -> Vec<UniMailSummary> {
        if !self.db_path.is_file() {
            return Vec::new();
        }
        let fts_q = Self::sanitize_fts_query(query);
        let cutoff_ts = match days {
            Some(d) if d > 0 => now_lima().timestamp() - d * 86400,
            _ => 0,
        };
        let capped_limit = limit.clamp(1, 200) as i64;
        let Ok(conn) = self.connect(true) else {
            return Vec::new();
        };

        if !fts_q.is_empty() {
            let Ok(mut stmt) = conn.prepare(
                "SELECT m.*
                 FROM messages_fts f
                 JOIN messages m ON m.id = f.id
                 WHERE messages_fts MATCH ?1 AND m.fecha_ts >= ?2
                 ORDER BY m.puntaje DESC, m.fecha_ts DESC
                 LIMIT ?3",
            ) else {
                return Vec::new();
            };
            stmt.query_map(params![fts_q, cutoff_ts, capped_limit], Self::row_to_summary)
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        } else {
            let Ok(mut stmt) = conn.prepare(
                "SELECT * FROM messages
                 WHERE fecha_ts >= ?1
                 ORDER BY puntaje DESC, fecha_ts DESC
                 LIMIT ?2",
            ) else {
                return Vec::new();
            };
            stmt.query_map(params![cutoff_ts, capped_limit], Self::row_to_summary)
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        }
    }

    pub fn existing_ids(&self) -> HashSet<String> {
        if !self.db_path.is_file() {
            return HashSet::new();
        }
        let Ok(conn) = self.connect(true) else {
            return HashSet::new();
        };
        let Ok(mut stmt) = conn.prepare("SELECT id FROM messages") else {
            return HashSet::new();
        };
        stmt.query_map([], |row| row.get::<_, String>(0))
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    pub fn stats(&self) -> Value {
        if !self.db_path.is_file() {
            return json!({
                "existe": false,
                "total": 0,
                "no_leidos": 0,
                "ultimo_correo": "",
                "ultima_sync_ts": 0
            });
        }
        let Ok(conn) = self.connect(true) else {
            return json!({
                "existe": false,
                "total": 0,
                "no_leidos": 0,
                "ultimo_correo": "",
                "ultima_sync_ts": 0
            });
        };
        let res = conn.query_row(
            "SELECT COUNT(*) AS total, COALESCE(SUM(no_leido), 0) AS unread, COALESCE(MAX(fecha_arequipa), '') AS latest, COALESCE(MAX(synced_ts), 0) AS synced FROM messages",
            [],
            |row| {
                Ok(json!({
                    "existe": true,
                    "db_path": self.db_path.to_string_lossy(),
                    "total": row.get::<_, i64>(0)?,
                    "no_leidos": row.get::<_, i64>(1)?,
                    "ultimo_correo": row.get::<_, String>(2)?,
                    "ultima_sync_ts": row.get::<_, i64>(3)?,
                }))
            },
        );
        res.unwrap_or_else(|_| {
            json!({
                "existe": false,
                "total": 0,
                "no_leidos": 0,
                "ultimo_correo": "",
                "ultima_sync_ts": 0
            })
        })
    }
}

// ---------------------------------------------------------------------------
// HTML & MIME extraction (PlainText + Meet/Zoom/Teams link filtering)
// ---------------------------------------------------------------------------

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            if semi <= 12 {
                let ent = &after[..semi];
                let decoded = match ent {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" | "#39" => Some("'".to_string()),
                    "nbsp" => Some(" ".to_string()),
                    "aacute" => Some("á".to_string()),
                    "eacute" => Some("é".to_string()),
                    "iacute" => Some("í".to_string()),
                    "oacute" => Some("ó".to_string()),
                    "uacute" => Some("ú".to_string()),
                    "Aacute" => Some("Á".to_string()),
                    "Eacute" => Some("É".to_string()),
                    "Iacute" => Some("Í".to_string()),
                    "Oacute" => Some("Ó".to_string()),
                    "Uacute" => Some("Ú".to_string()),
                    "ntilde" => Some("ñ".to_string()),
                    "Ntilde" => Some("Ñ".to_string()),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .map(|c| c.to_string())
                    }
                    s if s.starts_with('#') => s[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string()),
                    _ => None,
                };
                if let Some(rep) = decoded {
                    out.push_str(&rep);
                    rest = &after[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Extract visible text and `<a href="...">` HTTP(S) links from HTML, skipping `<script>` and `<style>`.
pub fn parse_html_plain_and_links(html: &str) -> (String, Vec<String>) {
    let mut text_parts: Vec<String> = Vec::new();
    let mut links: Vec<String> = Vec::new();

    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut skip_tag: Option<&'static str> = None;

    while i < len {
        if bytes[i] == b'<' {
            // Find closing '>'
            let Some(rel_end) = html[i..].find('>') else {
                break;
            };
            let tag_content = &html[i + 1..i + rel_end];
            i += rel_end + 1;

            let trimmed = tag_content.trim();
            if trimmed.starts_with("!--") {
                continue;
            }
            let is_end = trimmed.starts_with('/');
            let name_slice = if is_end {
                trimmed[1..].trim_start()
            } else {
                trimmed
            };
            let tag_name: String = name_slice
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect::<String>()
                .to_ascii_lowercase();

            if let Some(active_skip) = skip_tag {
                if is_end && tag_name == active_skip {
                    skip_tag = None;
                }
                continue;
            }

            if !is_end && (tag_name == "script" || tag_name == "style") && !trimmed.ends_with('/') {
                skip_tag = Some(if tag_name == "script" {
                    "script"
                } else {
                    "style"
                });
                continue;
            }

            if !is_end && tag_name == "a" {
                if let Some(href) = extract_href_attr(trimmed) {
                    let decoded_href = decode_html_entities(&href);
                    if decoded_href.starts_with("https://") || decoded_href.starts_with("http://") {
                        links.push(decoded_href);
                    }
                }
            }
        } else {
            let next_lt = html[i..].find('<').map(|off| i + off).unwrap_or(len);
            if skip_tag.is_none() {
                let chunk = decode_html_entities(&html[i..next_lt]);
                if !chunk.is_empty() {
                    text_parts.push(chunk);
                }
            }
            i = next_lt;
        }
    }

    (text_parts.join(" "), links)
}

fn extract_href_attr(tag_inner: &str) -> Option<String> {
    let lower = tag_inner.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(pos) = lower[search_from..].find("href") {
        let abs = search_from + pos;
        let before_ok = abs == 0
            || tag_inner[..abs]
                .chars()
                .next_back()
                .map(|c| c.is_ascii_whitespace())
                .unwrap_or(true);
        let after = tag_inner[abs + 4..].trim_start();
        if before_ok && after.starts_with('=') {
            let val_part = after[1..].trim_start();
            if let Some(quote) = val_part.chars().next() {
                if quote == '"' || quote == '\'' {
                    let rest = &val_part[1..];
                    if let Some(end_q) = rest.find(quote) {
                        return Some(rest[..end_q].trim().to_string());
                    }
                } else {
                    let unquoted: String = val_part
                        .chars()
                        .take_while(|c| !c.is_ascii_whitespace() && *c != '>')
                        .collect();
                    return Some(unquoted);
                }
            }
        }
        search_from = abs + 4;
    }
    None
}

pub fn extract_url_host(url: &str) -> Option<String> {
    let after_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = after_scheme
        .split(&['/', '?', '#'][..])
        .next()
        .unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    let host = host_port
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port)
        .trim()
        .to_ascii_lowercase();
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

pub fn is_allowed_meeting_host(host: &str) -> bool {
    host == "meet.google.com"
        || host == "teams.microsoft.com"
        || host == "zoom.us"
        || host.ends_with(".zoom.us")
}

pub fn filter_meeting_join_links(raw_links: &[String]) -> Vec<String> {
    let mut join_links: Vec<String> = Vec::new();
    for raw in raw_links {
        let cleaned = raw
            .trim_end_matches(&['.', ',', ';', ')', '>', ']'][..])
            .to_string();
        if let Some(host) = extract_url_host(&cleaned) {
            if is_allowed_meeting_host(&host) && !join_links.contains(&cleaned) {
                join_links.push(cleaned);
                if join_links.len() >= 12 {
                    break;
                }
            }
        }
    }
    join_links
}

/// Extract body text (capped to 6000 chars, preferring `text/plain` over `text/html`)
/// and up to 12 deduplicated meeting join links (`meet.google.com`, `zoom.us`, `*.zoom.us`, `teams.microsoft.com`).
pub fn message_details(payload: &Value) -> (String, Vec<String>) {
    let mut found: Vec<(String, String)> = Vec::new();
    let mut links: Vec<String> = Vec::new();

    fn visit(part: &Value, found: &mut Vec<(String, String)>, links: &mut Vec<String>) {
        let kind = part.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
        let encoded = part
            .get("body")
            .and_then(|b| b.get("data"))
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if !encoded.is_empty() && matches!(kind, "text/plain" | "text/html") {
            if let Ok(decoded_bytes) = base64url_decode(encoded) {
                let mut raw = String::from_utf8_lossy(&decoded_bytes).into_owned();
                if kind == "text/html" {
                    let (plain, hrefs) = parse_html_plain_and_links(&raw);
                    links.extend(hrefs);
                    raw = plain;
                }
                for m in url_find_re().find_iter(&raw) {
                    links.push(m.as_str().to_string());
                }
                let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                found.push((kind.to_string(), collapsed));
            }
        }

        if let Some(parts) = part.get("parts").and_then(|v| v.as_array()) {
            for child in parts {
                visit(child, found, links);
            }
        }
    }

    visit(payload, &mut found, &mut links);

    let chosen = found
        .iter()
        .find(|(kind, _)| kind == "text/plain")
        .or_else(|| found.first())
        .map(|(_, text)| text.as_str())
        .unwrap_or("");

    let truncated_text: String = chosen.chars().take(6000).collect();
    let join_links = filter_meeting_join_links(&links);
    (truncated_text, join_links)
}

pub fn message_headers(msg: &Value) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(headers) = msg
        .get("payload")
        .and_then(|p| p.get("headers"))
        .and_then(|h| h.as_array())
    {
        for h in headers {
            let name = h
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            let val = h.get("value").and_then(|v| v.as_str()).unwrap_or("");
            if !name.is_empty() {
                map.insert(name, val.to_string());
            }
        }
    }
    map
}

pub fn collect_attachment_names(payload: &Value) -> Vec<String> {
    let mut names = Vec::new();
    fn visit(part: &Value, names: &mut Vec<String>) {
        let fn_str = part
            .get("filename")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !fn_str.is_empty() && !names.iter().any(|existing| existing == fn_str) {
            names.push(fn_str.to_string());
        }
        if let Some(parts) = part.get("parts").and_then(|v| v.as_array()) {
            for child in parts {
                visit(child, names);
            }
        }
    }
    visit(payload, &mut names);
    names
}

#[derive(Debug, Clone)]
pub struct AttachmentPart {
    pub filename: String,
    pub attachment_id: Option<String>,
    pub inline_data: Option<String>,
    pub size: u64,
    pub mime_type: String,
}

pub fn extract_attachments(payload: &Value) -> Vec<AttachmentPart> {
    let mut items = Vec::new();
    fn visit(part: &Value, items: &mut Vec<AttachmentPart>) {
        let filename = part
            .get("filename")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let body = part.get("body");
        let att_id = body
            .and_then(|b| b.get("attachmentId"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let inline_data = body
            .and_then(|b| b.get("data"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        if !filename.is_empty() && (att_id.is_some() || inline_data.is_some()) {
            items.push(AttachmentPart {
                filename: filename.to_string(),
                attachment_id: att_id,
                inline_data,
                size: body
                    .and_then(|b| b.get("size"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
                mime_type: part
                    .get("mimeType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            });
        }
        if let Some(parts) = part.get("parts").and_then(|v| v.as_array()) {
            for child in parts {
                visit(child, items);
            }
        }
    }
    visit(payload, &mut items);
    items
}

// ---------------------------------------------------------------------------
// Read-only Gmail API operations
// ---------------------------------------------------------------------------

pub fn message_ids(
    cfg: &UniConfig,
    token: &str,
    query: &str,
    limit: Option<usize>,
) -> Result<(Vec<String>, bool), String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_pages: HashSet<String> = HashSet::new();
    let mut next_page: Option<String> = None;
    let base = format!("{}/messages", cfg.gmail_base_url.trim_end_matches('/'));

    while limit.map(|l| ids.len() < l).unwrap_or(true) {
        let max_results = match limit {
            None => 500,
            Some(l) => 100.min(l.saturating_sub(ids.len())).max(1),
        };
        let max_str = max_results.to_string();
        let mut params: Vec<(&str, &str)> = vec![
            ("maxResults", &max_str),
            ("fields", "messages/id,nextPageToken"),
        ];
        if !query.is_empty() {
            params.push(("q", query));
        }
        if let Some(ref np) = next_page {
            params.push(("pageToken", np));
        }

        let url = format!("{base}?{}", form_urlencode(&params));
        let page = api_get_with_config(cfg, &url, token).map_err(|e| e.to_string())?;

        if let Some(arr) = page.get("messages").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(mid) = item.get("id").and_then(|v| v.as_str()) {
                    if seen_ids.insert(mid.to_string()) {
                        ids.push(mid.to_string());
                    }
                }
            }
        }

        next_page = page
            .get("nextPageToken")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        if let Some(l) = limit {
            if ids.len() >= l {
                ids.truncate(l);
                return Ok((ids, next_page.is_some()));
            }
        }

        let Some(ref np_tok) = next_page else {
            return Ok((ids, false));
        };
        if !seen_pages.insert(np_tok.clone()) {
            return Err(
                "Google repitió el token de correo; el listado quedaría incompleto".to_string(),
            );
        }
    }

    Ok((ids, false))
}

pub fn fetch_mail_summary(
    cfg: &UniConfig,
    mid: &str,
    token: &str,
) -> Result<UniMailSummary, String> {
    let base = format!("{}/messages", cfg.gmail_base_url.trim_end_matches('/'));
    let fields = "id,threadId,labelIds,snippet,payload/headers,payload/filename,payload/parts/filename,payload/parts/parts/filename";
    let url = format!(
        "{base}/{}?format=full&fields={}",
        url_encode(mid),
        url_encode_with_safe(fields, b",/")
    );
    let msg = api_get_with_config(cfg, &url, token).map_err(|e| e.to_string())?;
    let headers = message_headers(&msg);
    let labels: Vec<String> = msg
        .get("labelIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    let raw_date = headers.get("date").cloned().unwrap_or_default();
    let (date_lima, date_ts) = parse_email_date_lima(&raw_date);
    let sender = headers.get("from").cloned().unwrap_or_default();
    let payload = msg.get("payload").cloned().unwrap_or(Value::Null);
    let attachments = collect_attachment_names(&payload);
    let is_bulk = headers
        .get("list-unsubscribe")
        .map(|s| !s.is_empty())
        .unwrap_or(false)
        || headers
            .get("list-id")
            .map(|s| !s.is_empty())
            .unwrap_or(false);

    let no_leido = labels.iter().any(|l| l == "UNREAD");
    let importante_gmail = labels.iter().any(|l| l == "IMPORTANT");
    let destacado = labels.iter().any(|l| l == "STARRED");
    let tiene_adjuntos = !attachments.is_empty();

    Ok(UniMailSummary {
        id: mid.to_string(),
        thread_id: msg
            .get("threadId")
            .and_then(|v| v.as_str())
            .unwrap_or(mid)
            .to_string(),
        fecha_raw: raw_date,
        fecha_arequipa: date_lima,
        fecha_ts: date_ts,
        remitente_email: extract_email_address(&sender),
        de: sender,
        asunto: headers
            .get("subject")
            .cloned()
            .unwrap_or_else(|| "(sin asunto)".to_string()),
        fragmento: msg
            .get("snippet")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        etiquetas: labels,
        no_leido,
        importante_gmail,
        destacado,
        tiene_adjuntos,
        adjuntos: attachments,
        es_lista_masiva: is_bulk,
        puntaje: 0,
        motivos: Vec::new(),
        enlace: format!("https://mail.google.com/mail/u/2/#all/{mid}"),
    })
}

fn fetch_summaries_parallel(
    cfg: &UniConfig,
    ids: &[String],
    token: &str,
    workers: usize,
) -> Result<Vec<UniMailSummary>, String> {
    let mut out = Vec::with_capacity(ids.len());
    let chunk_size = workers.max(1);
    for chunk in ids.chunks(chunk_size) {
        let batch: Vec<Result<UniMailSummary, String>> = thread::scope(|s| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|mid| s.spawn(move || fetch_mail_summary(cfg, mid, token)))
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err("Error interno consultando Gmail".to_string()))
                })
                .collect()
        });
        for res in batch {
            out.push(res?);
        }
    }
    Ok(out)
}

pub fn gmail(
    cfg: &UniConfig,
    query: &str,
    limit: usize,
    token_opt: Option<&str>,
    profile: Option<&str>,
    rank_by_importance: bool,
) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let filter_cfg = MailFilterConfig::load_from_path(&cfg.mail_filters_path);
    let effective_query = match profile.filter(|p| !p.trim().is_empty()) {
        Some(prof) => {
            MailQueryBuilder::new(filter_cfg.clone()).build(query, prof, None, false, false)
        }
        None => query.to_string(),
    };

    let capped_limit = limit.clamp(1, 150);
    let (ids, more) = message_ids(cfg, token, &effective_query, Some(capped_limit))?;
    let summaries = fetch_summaries_parallel(cfg, &ids, token, 4)?;

    let scorer = ImportanceScorer::new(filter_cfg);
    let scored = if rank_by_importance {
        scorer.rank(&summaries, None)
    } else {
        summaries.iter().map(|s| scorer.score(s, None)).collect()
    };

    let _ = MailFtsIndex::new(cfg.mail_index_db_path.clone()).upsert_many(&scored);

    let mut correos_out = Vec::with_capacity(scored.len());
    for s in &scored {
        let mut item = s.to_value();
        if let Some(obj) = item.as_object_mut() {
            obj.insert("fecha".to_string(), Value::String(s.fecha_raw.clone()));
        }
        correos_out.push(item);
    }

    Ok(json!({
        "busqueda": effective_query,
        "hay_mas": more,
        "total": correos_out.len(),
        "correos": correos_out,
    }))
}

pub fn gmail_important(
    cfg: &UniConfig,
    days: i64,
    limit: usize,
    top: usize,
    profile: &str,
    token_opt: Option<&str>,
) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let filter_cfg = MailFilterConfig::load_from_path(&cfg.mail_filters_path);
    let query =
        MailQueryBuilder::new(filter_cfg.clone()).build("", profile, Some(days), false, false);
    let capped_limit = limit.clamp(1, 150);
    let (ids, more) = message_ids(cfg, token, &query, Some(capped_limit))?;
    let summaries = fetch_summaries_parallel(cfg, &ids, token, 4)?;

    let ranked = ImportanceScorer::new(filter_cfg).rank(&summaries, None);
    let _ = MailFtsIndex::new(cfg.mail_index_db_path.clone()).upsert_many(&ranked);

    let deduped = dedupe_by_thread(&ranked);
    let take_n = top.max(1).min(deduped.len().max(1));
    let mut correos_out = Vec::new();
    for (summary, thread_count) in deduped.iter().take(take_n) {
        let mut item = summary.to_value();
        if let Some(obj) = item.as_object_mut() {
            obj.insert("mensajes_en_hilo".to_string(), Value::from(*thread_count));
        }
        correos_out.push(item);
    }

    Ok(json!({
        "perfil": profile,
        "dias": days,
        "busqueda": query,
        "analizados": ranked.len(),
        "hilos_unicos": deduped.len(),
        "hay_mas": more,
        "correos": correos_out,
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn gmail_deep_search(
    cfg: &UniConfig,
    raw_query: &str,
    profile: &str,
    days: Option<i64>,
    limit: usize,
    has_attachment: bool,
    unread_only: bool,
    local_only: bool,
    with_body: bool,
    token_opt: Option<&str>,
) -> Result<Value, String> {
    if local_only {
        let idx = MailFtsIndex::new(cfg.mail_index_db_path.clone());
        let matches = idx.search(raw_query, days, limit);
        let correos: Vec<Value> = matches.iter().map(UniMailSummary::to_value).collect();
        return Ok(json!({
            "origen": "indice_local_fts5",
            "consulta": raw_query,
            "total": correos.len(),
            "estadisticas_indice": idx.stats(),
            "correos": correos,
        }));
    }

    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let filter_cfg = MailFilterConfig::load_from_path(&cfg.mail_filters_path);
    let query = MailQueryBuilder::new(filter_cfg.clone()).build(
        raw_query,
        profile,
        days,
        has_attachment,
        unread_only,
    );
    let capped_limit = limit.clamp(1, 150);
    let (ids, more) = message_ids(cfg, token, &query, Some(capped_limit))?;
    let summaries = fetch_summaries_parallel(cfg, &ids, token, 4)?;
    let ranked = ImportanceScorer::new(filter_cfg).rank(&summaries, None);
    let _ = MailFtsIndex::new(cfg.mail_index_db_path.clone()).upsert_many(&ranked);

    let mut results: Vec<Value> = ranked.iter().map(UniMailSummary::to_value).collect();
    if with_body && !results.is_empty() {
        let base = format!("{}/messages", cfg.gmail_base_url.trim_end_matches('/'));
        for item in results.iter_mut().take(5) {
            let mid = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !mid.is_empty() {
                let url = format!("{base}/{}?format=full", url_encode(&mid));
                let msg = api_get_with_config(cfg, &url, token).map_err(|e| e.to_string())?;
                let payload = msg.get("payload").cloned().unwrap_or(Value::Null);
                let (body_text, links) = message_details(&payload);
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("contenido".to_string(), Value::String(body_text));
                    obj.insert("enlaces_reunion".to_string(), json!(links));
                }
            }
        }
    }

    Ok(json!({
        "origen": "gmail_api",
        "perfil": profile,
        "busqueda": query,
        "total": results.len(),
        "hay_mas": more,
        "correos": results,
    }))
}

pub fn gmail_thread(
    cfg: &UniConfig,
    target_id: &str,
    token_opt: Option<&str>,
) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let tid = target_id.trim();
    if tid.is_empty() {
        return Err("Falta el ID de mensaje o hilo de Gmail.".to_string());
    }

    let threads_base = format!("{}/threads", cfg.gmail_base_url.trim_end_matches('/'));
    let messages_base = format!("{}/messages", cfg.gmail_base_url.trim_end_matches('/'));

    let thread_url = format!("{threads_base}/{}?format=full", url_encode(tid));
    let thread_data = match api_get_with_config(cfg, &thread_url, token) {
        Ok(td) => td,
        Err(first_err) => {
            let meta_url = format!(
                "{messages_base}/{}?format=minimal&fields=threadId",
                url_encode(tid)
            );
            let meta = api_get_with_config(cfg, &meta_url, token).map_err(|e| e.to_string())?;
            let real_tid = meta
                .get("threadId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| first_err.to_string())?;
            let fallback_url = format!("{threads_base}/{}?format=full", url_encode(real_tid));
            api_get_with_config(cfg, &fallback_url, token).map_err(|e| e.to_string())?
        }
    };

    let mut messages_out = Vec::new();
    let mut thread_subject = "(sin asunto)".to_string();

    if let Some(arr) = thread_data.get("messages").and_then(|v| v.as_array()) {
        for msg in arr {
            let headers = message_headers(msg);
            let subj = headers
                .get("subject")
                .cloned()
                .unwrap_or_else(|| "(sin asunto)".to_string());
            if thread_subject == "(sin asunto)" && !subj.is_empty() {
                thread_subject = subj.clone();
            }
            let (date_lima, _) =
                parse_email_date_lima(headers.get("date").map(|s| s.as_str()).unwrap_or(""));
            let payload = msg.get("payload").cloned().unwrap_or(Value::Null);
            let (body_text, links) = message_details(&payload);
            let atts = collect_attachment_names(&payload);
            let contenido = if body_text.is_empty() {
                msg.get("snippet")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                body_text
            };
            messages_out.push(UniMailThreadMessage {
                id: msg
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                fecha_arequipa: date_lima,
                de: headers.get("from").cloned().unwrap_or_default(),
                asunto: subj,
                contenido,
                enlaces: links,
                adjuntos: atts,
            });
        }
    }

    let thread = UniMailThread {
        thread_id: thread_data
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or(tid)
            .to_string(),
        asunto: thread_subject,
        total_mensajes: messages_out.len(),
        mensajes: messages_out,
    };

    serde_json::to_value(thread).map_err(|e| format!("Error serializando hilo: {e}"))
}

pub fn sync_mail_index(
    cfg: &UniConfig,
    days: i64,
    limit: usize,
    profile: &str,
    token_opt: Option<&str>,
) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let filter_cfg = MailFilterConfig::load_from_path(&cfg.mail_filters_path);
    let query =
        MailQueryBuilder::new(filter_cfg.clone()).build("", profile, Some(days), false, false);
    let capped_limit = limit.clamp(1, 200);
    let (ids, more) = message_ids(cfg, token, &query, Some(capped_limit))?;

    let idx = MailFtsIndex::new(cfg.mail_index_db_path.clone());
    let known = idx.existing_ids();
    let new_ids: Vec<String> = ids.iter().filter(|id| !known.contains(*id)).cloned().collect();

    let indexed = if !new_ids.is_empty() {
        let summaries = fetch_summaries_parallel(cfg, &new_ids, token, 3)?;
        let scored = ImportanceScorer::new(filter_cfg).rank(&summaries, None);
        idx.upsert_many(&scored)?
    } else {
        0
    };

    Ok(json!({
        "perfil": profile,
        "dias": days,
        "busqueda": query,
        "encontrados": ids.len(),
        "nuevos_indexados": indexed,
        "ya_existentes": ids.len().saturating_sub(new_ids.len()),
        "hay_mas": more,
        "estadisticas": idx.stats(),
    }))
}

pub fn unread_count(cfg: &UniConfig, token_opt: Option<&str>) -> Result<usize, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let url = format!(
        "{}/labels/UNREAD?fields=messagesUnread,messagesTotal",
        cfg.gmail_base_url.trim_end_matches('/')
    );
    if let Ok(label) = api_get_with_config(cfg, &url, token) {
        let unread = label.get("messagesUnread").and_then(|v| v.as_i64());
        let total = label.get("messagesTotal").and_then(|v| v.as_i64());
        if let (Some(u), Some(t)) = (unread, total) {
            if u >= 0 && u == t {
                return Ok(u as usize);
            }
        }
    }

    let (ids, _) = message_ids(cfg, token, "is:unread", None)?;
    Ok(ids.len())
}

pub fn meetings(cfg: &UniConfig, modality: &str, token_opt: Option<&str>) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let primary = "{\"créditos extracurriculares\" \"creditos extracurriculares\" \"crédito extracurricular\" \"credito extracurricular\"} newer_than:180d".to_string();
    let mut events = "seminario conferencia charla taller".to_string();
    if modality == "presencial" {
        events.push_str(" presencial \"campus\" \"auditorio\"");
    } else {
        events.push_str(" webinar \"reunión virtual\"");
    }
    let secondary = format!("{{{events}}} newer_than:60d");

    let (res_primary, res_secondary) = thread::scope(|s| {
        let p = s.spawn(|| message_ids(cfg, token, &primary, Some(12)));
        let sec = s.spawn(|| message_ids(cfg, token, &secondary, Some(12)));
        (
            p.join().unwrap_or_else(|_| Err("Error en búsqueda primaria".into())),
            sec.join()
                .unwrap_or_else(|_| Err("Error en búsqueda secundaria".into())),
        )
    });

    let (ids_p, _) = res_primary?;
    let (ids_s, _) = res_secondary?;

    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for mid in ids_p.into_iter().chain(ids_s.into_iter()) {
        if seen.insert(mid.clone()) {
            ids.push(mid);
            if ids.len() >= 18 {
                break;
            }
        }
    }

    let messages_base = format!("{}/messages", cfg.gmail_base_url.trim_end_matches('/'));
    let mut correos = Vec::with_capacity(ids.len());

    for chunk in ids.chunks(4) {
        let batch: Vec<Result<Value, String>> = thread::scope(|s| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|mid| {
                    let base_ref = &messages_base;
                    s.spawn(move || {
                        let url = format!("{base_ref}/{}?format=full", url_encode(mid));
                        let msg =
                            api_get_with_config(cfg, &url, token).map_err(|e| e.to_string())?;
                        let headers = message_headers(&msg);
                        let payload = msg.get("payload").cloned().unwrap_or(Value::Null);
                        let (content, links) = message_details(&payload);
                        Ok(json!({
                            "id": mid,
                            "fecha_correo": headers.get("date").cloned().unwrap_or_default(),
                            "de": headers.get("from").cloned().unwrap_or_default(),
                            "asunto": headers.get("subject").cloned().unwrap_or_else(|| "(sin asunto)".to_string()),
                            "fragmento": msg.get("snippet").and_then(|v| v.as_str()).unwrap_or(""),
                            "contenido": content,
                            "enlaces_para_unirse": links,
                            "enlace_correo": format!("https://mail.google.com/mail/u/0/#all/{mid}"),
                        }))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err("Error leyendo correo".into())))
                .collect()
        });
        for item in batch {
            correos.push(item?);
        }
    }

    Ok(json!({
        "busquedas": [primary, secondary],
        "limite": 18,
        "correos": correos,
    }))
}

pub fn both_services(cfg: &UniConfig, query: &str) -> Result<Value, String> {
    let token = verified_token(cfg)?;
    let (gmail_res, classroom_res) = thread::scope(|s| {
        let g = s.spawn(|| gmail(cfg, query, 12, Some(&token), None, false));
        let c = s.spawn(|| classroom(cfg, Some(&token)));
        (
            g.join().unwrap_or_else(|_| Err("Error interno en Gmail".into())),
            c.join()
                .unwrap_or_else(|_| Err("Error interno en Classroom".into())),
        )
    });

    let mut data = Map::new();
    let mut errores = Map::new();

    match gmail_res {
        Ok(val) => {
            data.insert("gmail".to_string(), val);
        }
        Err(err) => {
            errores.insert("gmail".to_string(), Value::String(err));
        }
    }
    match classroom_res {
        Ok(val) => {
            data.insert("classroom".to_string(), val);
        }
        Err(err) => {
            errores.insert("classroom".to_string(), Value::String(err));
        }
    }
    data.insert("errores".to_string(), Value::Object(errores));
    Ok(Value::Object(data))
}

pub fn download_gmail_message(
    cfg: &UniConfig,
    mid: &str,
    token: &str,
    dest_root: &Path,
) -> Result<Value, String> {
    let base = format!("{}/messages", cfg.gmail_base_url.trim_end_matches('/'));
    let url = format!("{base}/{}?format=full", url_encode(mid));
    let msg = api_get_with_config(cfg, &url, token).map_err(|e| e.to_string())?;
    let headers = message_headers(&msg);
    let subject = headers
        .get("subject")
        .cloned()
        .unwrap_or_else(|| "(sin asunto)".to_string());
    let sender = headers.get("from").cloned().unwrap_or_default();
    let date_hdr = headers.get("date").cloned().unwrap_or_default();
    let payload = msg.get("payload").cloned().unwrap_or(Value::Null);
    let (text, links) = message_details(&payload);
    let attachments = extract_attachments(&payload);

    let stamp = now_lima().format("%Y-%m-%d").to_string();
    let folder = dest_root
        .join("Gmail")
        .join(format!("{stamp}_{}", safe_name(&subject, mid, 60)));
    fs::create_dir_all(&folder)
        .map_err(|e| format!("No pude crear carpeta {}: {e}", folder.display()))?;

    let mut saved: Vec<String> = Vec::new();
    for att in attachments {
        let raw_b64 = if let Some(att_id) = att.attachment_id {
            let att_url = format!(
                "{base}/{}/attachments/{}",
                url_encode(mid),
                url_encode(&att_id)
            );
            api_get_with_config(cfg, &att_url, token)
                .map_err(|e| e.to_string())?
                .get("data")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            att.inline_data.unwrap_or_default()
        };
        if raw_b64.is_empty() {
            continue;
        }
        let blob = base64url_decode(&raw_b64)?;
        let target = unique_path(&folder, &att.filename)?;
        fs::write(&target, &blob)
            .map_err(|e| format!("No pude escribir adjunto {}: {e}", target.display()))?;
        saved.push(target.to_string_lossy().into_owned());
    }

    let mut md_lines = vec![
        format!("# {subject}"),
        String::new(),
        format!("- **De:** {sender}"),
        format!("- **Fecha:** {date_hdr}"),
        format!("- **ID Gmail:** `{mid}`"),
        format!("- **Enlace:** https://mail.google.com/mail/u/0/#all/{mid}"),
        String::new(),
        "## Adjuntos descargados".to_string(),
    ];
    if !saved.is_empty() {
        for p in &saved {
            md_lines.push(format!("- `{p}`"));
        }
    } else {
        md_lines.push("- *(Sin adjuntos en este correo)*".to_string());
    }
    if !links.is_empty() {
        md_lines.push(String::new());
        md_lines.push("## Enlaces de reunión detectados".to_string());
        for u in &links {
            md_lines.push(format!("- {u}"));
        }
    }
    let body_or_snippet = if !text.is_empty() {
        text
    } else {
        msg.get("snippet")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("(vacío)")
            .to_string()
    };
    md_lines.extend([
        String::new(),
        "## Contenido extraído".to_string(),
        String::new(),
        body_or_snippet,
        String::new(),
    ]);

    let summary_file = folder.join("resumen.md");
    fs::write(&summary_file, md_lines.join("\n").as_bytes())
        .map_err(|e| format!("No pude escribir {}: {e}", summary_file.display()))?;
    let summary_str = summary_file.to_string_lossy().into_owned();

    Ok(json!({
        "id": mid,
        "asunto": subject,
        "de": sender,
        "carpeta": folder.to_string_lossy(),
        "resumen_md": summary_str,
        "archivos": saved,
    }))
}

pub fn download_gmail(
    cfg: &UniConfig,
    query: &str,
    limit: usize,
    dest_root: &Path,
    token_opt: Option<&str>,
) -> Result<Value, String> {
    let owned_token;
    let token = match token_opt {
        Some(t) => t,
        None => {
            owned_token = verified_token(cfg)?;
            &owned_token
        }
    };

    let capped = limit.clamp(1, 30);
    let (ids, more) = message_ids(cfg, token, query, Some(capped))?;
    let mut results = Vec::with_capacity(ids.len());
    for mid in &ids {
        results.push(download_gmail_message(cfg, mid, token, dest_root)?);
    }

    let mut index_lines = vec![format!(
        "- **Búsqueda Gmail:** `{query}` ({} correos procesados)",
        results.len()
    )];
    for item in &results {
        let asunto = item.get("asunto").and_then(|v| v.as_str()).unwrap_or("");
        let n_files = item
            .get("archivos")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        let resumen_md = item
            .get("resumen_md")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        index_lines.push(format!(
            "  - **{asunto}** — {n_files} adjunto(s) → `{resumen_md}`"
        ));
    }
    let index_md = append_index_md(dest_root, &format!("Gmail ({query})"), &index_lines)?;

    Ok(json!({
        "servicio": "gmail",
        "busqueda": query,
        "hay_mas": more,
        "destino": dest_root.to_string_lossy(),
        "indice_md": index_md,
        "resultados": results,
    }))
}

/// Health check of OAuth + Gmail + Classroom without exposing any token value.
pub fn estado(cfg: &UniConfig) -> Value {
    let mut result = Map::new();
    result.insert("cuenta".to_string(), Value::String(cfg.email.clone()));
    result.insert(
        "credenciales".to_string(),
        Value::Bool(cfg.credentials_path.is_file()),
    );
    let token_exists = cfg.token_path.is_file();
    result.insert("token".to_string(), Value::Bool(token_exists));

    if token_exists {
        let drive_ok = fs::read_to_string(&cfg.token_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| {
                v.get("scopes").and_then(|sc| sc.as_array()).map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str())
                        .any(|s| s == "https://www.googleapis.com/auth/drive.readonly")
                })
            })
            .unwrap_or(false);
        result.insert("drive_readonly".to_string(), Value::Bool(drive_ok));
    }

    let token = match access_token(cfg) {
        Ok(tok) => {
            result.insert("token".to_string(), Value::String("ok".to_string()));
            tok
        }
        Err(err) => {
            result.insert("token".to_string(), Value::String("error".to_string()));
            result.insert("error".to_string(), Value::String(err));
            return Value::Object(result);
        }
    };

    let profile_url = format!("{}/profile", cfg.gmail_base_url.trim_end_matches('/'));
    match api_get_with_config(cfg, &profile_url, &token) {
        Ok(profile) => {
            result.insert("gmail".to_string(), Value::String("ok".to_string()));
            let account = profile
                .get("emailAddress")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !account.eq_ignore_ascii_case(&cfg.email) {
                result.insert("cuenta_incorrecta".to_string(), Value::Bool(true));
            }
            result.insert("cuenta_autorizada".to_string(), Value::String(account));
        }
        Err(err) => {
            result.insert("gmail".to_string(), Value::String("error".to_string()));
            result.insert("gmail_error".to_string(), Value::String(err.to_string()));
        }
    }

    let courses_url = format!(
        "{}/courses?courseStates=ACTIVE&studentId=me&pageSize=100",
        cfg.classroom_base_url.trim_end_matches('/')
    );
    match api_get_with_config(cfg, &courses_url, &token) {
        Ok(courses_val) => {
            result.insert("classroom".to_string(), Value::String("ok".to_string()));
            let count = courses_val
                .get("courses")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            result.insert("cursos".to_string(), Value::from(count));
        }
        Err(err) => {
            result.insert("classroom".to_string(), Value::String("error".to_string()));
            result.insert(
                "classroom_error".to_string(),
                Value::String(err.to_string()),
            );
        }
    }

    Value::Object(result)
}

pub fn spoken_status(cfg: &UniConfig, kind: &str) -> Result<String, String> {
    let data = estado(cfg);
    if data
        .get("cuenta_incorrecta")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Ok("Está conectada una cuenta distinta de la universitaria.".to_string());
    }
    if data.get("token").and_then(|v| v.as_str()) != Some("ok") {
        let err = data
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("Error de autorización OAuth");
        return Err(err.to_string());
    }
    let services: &[&str] = match kind {
        "cursos" => &["classroom"],
        "correos" => &["gmail"],
        "ambos" => &["gmail", "classroom"],
        _ => &["gmail", "classroom"],
    };

    let mut results = Vec::new();
    for &service in services {
        let label = if service == "gmail" {
            "Gmail"
        } else {
            "Classroom"
        };
        if data.get(service).and_then(|v| v.as_str()) == Some("ok") {
            results.push(format!("{label} está conectado"));
        } else {
            let err_key = format!("{service}_error");
            let detail = data.get(&err_key).and_then(|v| v.as_str()).unwrap_or("");
            results.push(format!("No pude verificar {label}. {detail}"));
        }
    }
    let joined = results.join(". ");
    Ok(format!("{}.", joined.trim_end_matches('.')))
}
