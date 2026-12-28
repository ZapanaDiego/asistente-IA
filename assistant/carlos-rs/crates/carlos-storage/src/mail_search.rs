//! Modular email filter configuration, query builder, deterministic 0–100 importance scorer,
//! thread deduplicator, RFC-2822 Lima date parser, and local SQLite FTS5 index for Carlos.
//!
//! Strictly read-only with respect to Google. Compatible 1:1 with `~/.local/share/carlos/mail_index.db`.

use crate::agenda::{expand_tilde, home_dir};
use carlos_types::{fold_text, lima_tz, now_lima};
use chrono::{DateTime, Duration as ChronoDuration, NaiveDateTime, TimeZone};
use regex::Regex;
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::OnceLock;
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

pub fn default_filters_config_path() -> PathBuf {
    home_dir().join(".config/carlos/correo_filtros.toml")
}

pub fn default_mail_index_db_path() -> PathBuf {
    home_dir().join(".local/share/carlos/mail_index.db")
}

pub fn default_profiles() -> HashMap<String, String> {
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
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(?:newer_than|older_than|after|before):").expect("valid time op regex")
    })
}

fn email_angle_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"<([^>]+@[^>]+)>").expect("valid angle email regex"))
}

fn email_plain_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"([A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})")
            .expect("valid plain email regex")
    })
}

fn meeting_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:meet\.google\.com|zoom\.us|teams\.microsoft\.com)")
            .expect("valid meeting link regex")
    })
}

fn doc_ext_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\.(?:pdf|pptx?|docx?|xlsx?|odt|csv|zip)$").expect("valid doc ext regex")
    })
}

fn fts_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"[A-Za-z0-9ÁÉÍÓÚáéíóúÑñ_.-]+").expect("valid fts token regex")
    })
}

pub fn extract_email_address(raw_sender: &str) -> String {
    let s = raw_sender.trim();
    if let Some(caps) = email_angle_re().captures(s) {
        return caps[1].trim().to_lowercase();
    }
    if let Some(caps) = email_plain_re().captures(s) {
        return caps[1].trim().to_lowercase();
    }
    s.to_lowercase()
}

fn strip_rfc2822_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0i32;
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                out.push(ch);
            }
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '(' {
            depth += 1;
            continue;
        }
        if ch == ')' && depth > 0 {
            depth -= 1;
            continue;
        }
        if depth == 0 {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_tz_names(s: &str) -> String {
    let mut tokens: Vec<String> = s.split_whitespace().map(str::to_string).collect();
    if let Some(last) = tokens.last_mut() {
        let repl = match last.to_ascii_uppercase().as_str() {
            "UT" | "UTC" | "GMT" | "Z" => Some("+0000"),
            "EST" | "CDT" | "PET" => Some("-0500"),
            "EDT" => Some("-0400"),
            "CST" | "MDT" => Some("-0600"),
            "MST" | "PDT" => Some("-0700"),
            "PST" => Some("-0800"),
            _ => None,
        };
        if let Some(offset) = repl {
            *last = offset.to_string();
        }
    }
    tokens.join(" ")
}

/// Convert RFC-2822 email Date header to `(ISO America/Lima to minutes, unix_ts)`.
/// Matches Python `datetime.isoformat(timespec="minutes")` -> e.g. `2026-12-15T10:00-05:00`.
pub fn parse_email_date_lima(raw_date: &str) -> (String, i64) {
    let trimmed = raw_date.trim();
    if trimmed.is_empty() {
        return (String::new(), 0);
    }
    let cleaned = normalize_tz_names(&strip_rfc2822_comments(trimmed));
    let tz = lima_tz();

    if let Ok(dt) = DateTime::parse_from_rfc2822(&cleaned) {
        let local_dt = dt.with_timezone(&tz);
        return (
            local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
            local_dt.timestamp(),
        );
    }

    // Fallback with optional weekday stripped and common RFC-2822 variants
    let body = match cleaned.split_once(',') {
        Some((_, rest)) => rest.trim(),
        None => cleaned.as_str(),
    };
    for fmt in [
        "%d %b %Y %H:%M:%S %z",
        "%d %b %Y %H:%M %z",
        "%e %b %Y %H:%M:%S %z",
        "%Y-%m-%d %H:%M:%S %z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(body, fmt) {
            let local_dt = dt.with_timezone(&tz);
            return (
                local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
                local_dt.timestamp(),
            );
        }
    }

    // Naive date header -> assume America/Lima as in Python `dt.replace(tzinfo=LIMA)`
    for nfmt in [
        "%d %b %Y %H:%M:%S",
        "%d %b %Y %H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(body, nfmt) {
            if let Some(local_dt) = tz.from_local_datetime(&ndt).single() {
                return (
                    local_dt.format("%Y-%m-%dT%H:%M%:z").to_string(),
                    local_dt.timestamp(),
                );
            }
        }
    }

    (String::new(), 0)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
                .map(|s| (*s).to_string())
                .collect(),
            vip_senders: DEFAULT_VIP_SENDERS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            bulk_senders: DEFAULT_BULK_SENDERS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            priority_keywords: DEFAULT_PRIORITY_KEYWORDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
        }
    }
}

/// Spanish mail summary model matching Python `core.mail_search.MailSummary` & `golden_corpus.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RichMailSummary {
    pub id: String,
    pub thread_id: String,
    pub fecha_raw: String,
    pub fecha_arequipa: String,
    pub fecha_ts: i64,
    pub de: String,
    pub remitente_email: String,
    pub asunto: String,
    pub fragmento: String,
    #[serde(default)]
    pub etiquetas: Vec<String>,
    #[serde(default)]
    pub no_leido: bool,
    #[serde(default)]
    pub importante_gmail: bool,
    #[serde(default)]
    pub destacado: bool,
    #[serde(default)]
    pub tiene_adjuntos: bool,
    #[serde(default)]
    pub adjuntos: Vec<String>,
    #[serde(default)]
    pub es_lista_masiva: bool,
    #[serde(default)]
    pub puntaje: i32,
    #[serde(default)]
    pub motivos: Vec<String>,
    #[serde(default)]
    pub enlace: String,
}

/// Type alias matching Python `mail_search.MailSummary`.
pub type MailSummaryEs = RichMailSummary;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RichMailThreadMessage {
    pub id: String,
    pub fecha_arequipa: String,
    pub de: String,
    pub asunto: String,
    pub contenido: String,
    #[serde(default)]
    pub enlaces: Vec<String>,
    #[serde(default)]
    pub adjuntos: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RichMailThread {
    pub thread_id: String,
    pub asunto: String,
    pub total_mensajes: usize,
    pub mensajes: Vec<RichMailThreadMessage>,
}

#[derive(Debug, Deserialize, Default)]
struct RawFiltersToml {
    profiles: Option<HashMap<String, String>>,
    filters: Option<RawFiltersSection>,
    importance: Option<RawImportanceSection>,
}

#[derive(Debug, Deserialize, Default)]
struct RawFiltersSection {
    excluded_noise_domains: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Default)]
struct RawImportanceSection {
    vip_senders: Option<Vec<String>>,
    bulk_senders: Option<Vec<String>>,
    priority_keywords: Option<Vec<String>>,
}

pub struct MailFilterConfigLoader {
    config_path: Option<PathBuf>,
    cached_mtime_ns: Option<(i64, i64)>,
    cached: Option<MailFilterConfig>,
}

impl Default for MailFilterConfigLoader {
    fn default() -> Self {
        Self::new(None)
    }
}

impl MailFilterConfigLoader {
    pub fn new(config_path: Option<PathBuf>) -> Self {
        Self {
            config_path,
            cached_mtime_ns: None,
            cached: None,
        }
    }

    fn effective_path(&self) -> PathBuf {
        if let Some(ref p) = self.config_path {
            return p.clone();
        }
        if let Ok(env) = std::env::var("CARLOS_MAIL_FILTERS_CONFIG") {
            let trimmed = env.trim();
            if !trimmed.is_empty() {
                return expand_tilde(trimmed);
            }
        }
        default_filters_config_path()
    }

    pub fn load(&mut self) -> MailFilterConfig {
        let path = self.effective_path();
        let mtime = fs::metadata(&path)
            .ok()
            .map(|m| (m.mtime(), m.mtime_nsec()))
            .unwrap_or((-1, -1));

        if let (Some(prev_mtime), Some(cfg)) = (self.cached_mtime_ns, &self.cached) {
            if prev_mtime == mtime {
                return cfg.clone();
            }
        }

        let mut cfg = MailFilterConfig::default();
        if mtime != (-1, -1) {
            if let Ok(raw_str) = fs::read_to_string(&path) {
                if let Ok(parsed) = toml::from_str::<RawFiltersToml>(&raw_str) {
                    if let Some(profs) = parsed.profiles {
                        for (k, v) in profs {
                            cfg.profiles.insert(k.to_lowercase(), v);
                        }
                    }
                    if let Some(flt) = parsed.filters {
                        if let Some(noise) = flt.excluded_noise_domains {
                            cfg.excluded_noise_domains = noise
                                .into_iter()
                                .map(|x| x.trim().to_lowercase())
                                .filter(|x| !x.is_empty())
                                .collect();
                        }
                    }
                    if let Some(imp) = parsed.importance {
                        if let Some(vips) = imp.vip_senders {
                            cfg.vip_senders = vips
                                .into_iter()
                                .map(|x| x.trim().to_lowercase())
                                .filter(|x| !x.is_empty())
                                .collect();
                        }
                        if let Some(bulk) = imp.bulk_senders {
                            cfg.bulk_senders = bulk
                                .into_iter()
                                .map(|x| x.trim().to_lowercase())
                                .filter(|x| !x.is_empty())
                                .collect();
                        }
                        if let Some(kws) = imp.priority_keywords {
                            cfg.priority_keywords = kws
                                .into_iter()
                                .map(|x| fold_text(&x))
                                .filter(|x| !x.is_empty())
                                .collect();
                        }
                    }
                }
            }
        }

        self.cached_mtime_ns = Some(mtime);
        self.cached = Some(cfg.clone());
        cfg
    }
}

#[derive(Debug, Clone)]
pub struct MailQueryBuilder {
    pub config: MailFilterConfig,
}

impl Default for MailQueryBuilder {
    fn default() -> Self {
        Self::new(None)
    }
}

impl MailQueryBuilder {
    pub fn new(config: Option<MailFilterConfig>) -> Self {
        let cfg = config.unwrap_or_else(|| MailFilterConfigLoader::default().load());
        Self { config: cfg }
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

        if let Some(prof_clause) = self.config.profiles.get(&prof) {
            if !prof_clause.is_empty() {
                parts.push(prof_clause.clone());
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
        let q_low = q.to_lowercase();
        if !q.is_empty() {
            parts.push(q.to_string());
        }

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

#[derive(Debug, Clone)]
pub struct ImportanceScorer {
    pub config: MailFilterConfig,
}

impl Default for ImportanceScorer {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ImportanceScorer {
    pub fn new(config: Option<MailFilterConfig>) -> Self {
        let cfg = config.unwrap_or_else(|| MailFilterConfigLoader::default().load());
        Self { config: cfg }
    }

    pub fn score(&self, msg: &RichMailSummary, now_ts: Option<i64>) -> RichMailSummary {
        let now = now_ts.unwrap_or_else(|| now_lima().timestamp());
        let mut pts: i32 = 0;
        let mut reasons: Vec<String> = Vec::new();

        let email = msg.remitente_email.to_lowercase();
        let domain = match email.rsplit_once('@') {
            Some((_, d)) => d,
            None => "",
        };
        let folded_subj = fold_text(&msg.asunto);
        let folded_text = format!("{folded_subj} {}", fold_text(&msg.fragmento));

        let is_noise = self.config.excluded_noise_domains.iter().any(|n| {
            email == *n || domain == *n || domain.ends_with(&format!(".{n}"))
        });
        let is_vip = self.config.vip_senders.iter().any(|v| email == *v);
        let is_bulk_sender = self.config.bulk_senders.iter().any(|b| {
            (b.ends_with('@') && email.starts_with(b)) || email == *b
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
            .filter(|kw| !kw.is_empty() && folded_text.contains(kw.as_str()))
            .map(String::as_str)
            .collect();
        if !matched_kw.is_empty() && !is_noise {
            pts += 20;
            let sample = matched_kw.into_iter().take(2).collect::<Vec<_>>().join(", ");
            reasons.push(format!("clave académica ({sample})"));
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
            (now - msg.fecha_ts) as f64 / 86_400.0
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

    pub fn rank(&self, messages: &[RichMailSummary], now_ts: Option<i64>) -> Vec<RichMailSummary> {
        let mut scored: Vec<RichMailSummary> =
            messages.iter().map(|m| self.score(m, now_ts)).collect();
        // Python sort(key=(puntaje, fecha_ts), reverse=True) is stable
        scored.sort_by(|a, b| (b.puntaje, b.fecha_ts).cmp(&(a.puntaje, a.fecha_ts)));
        scored
    }
}

/// Collapse messages sharing a `thread_id`, keeping the highest-ranked representative + thread count.
pub fn dedupe_by_thread(messages: &[RichMailSummary]) -> Vec<(RichMailSummary, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut best: HashMap<String, RichMailSummary> = HashMap::new();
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

    let mut result: Vec<(RichMailSummary, usize)> = order
        .into_iter()
        .filter_map(|tid| {
            let count = *counts.get(&tid)?;
            let summary = best.remove(&tid)?;
            Some((summary, count))
        })
        .collect();

    result.sort_by(|a, b| (b.0.puntaje, b.0.fecha_ts).cmp(&(a.0.puntaje, a.0.fecha_ts)));
    result
}

// ---------------------------------------------------------------------------
// Local SQLite FTS5 Mail Index (compatible with existing mail_index.db)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailIndexStats {
    pub existe: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub db_path: Option<String>,
    pub total: usize,
    pub no_leidos: usize,
    pub ultimo_correo: String,
    pub ultima_sync_ts: i64,
}

#[derive(Debug, Clone)]
pub struct MailFtsIndex {
    pub db_path: PathBuf,
}

impl Default for MailFtsIndex {
    fn default() -> Self {
        Self::new(None)
    }
}

impl MailFtsIndex {
    pub fn new(db_path: Option<PathBuf>) -> Self {
        let resolved = db_path
            .or_else(|| {
                std::env::var("CARLOS_MAIL_INDEX_DB")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .map(|s| expand_tilde(&s))
            })
            .unwrap_or_else(default_mail_index_db_path);
        Self { db_path: resolved }
    }

    fn connect(&self, readonly: bool) -> Result<Connection, String> {
        let conn = if readonly {
            let uri = format!("file:{}?mode=ro", self.db_path.display());
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
            Connection::open_with_flags(&uri, flags)
                .map_err(|e| format!("Error abriendo mail_index.db RO: {e}"))?
        } else {
            if let Some(parent) = self.db_path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("Error creando carpeta mail_index.db: {e}"))?;
                    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
                }
            }
            let c = Connection::open(&self.db_path)
                .map_err(|e| format!("Error abriendo mail_index.db RW: {e}"))?;
            c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
                .map_err(|e| format!("Error configurando WAL en mail_index.db: {e}"))?;
            c
        };
        let _ = conn.busy_timeout(Duration::from_secs(10));
        Ok(conn)
    }

    pub fn ensure_schema(&self) -> Result<(), String> {
        let conn = self.connect(false)?;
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
        .map_err(|e| format!("Error creando esquema FTS5: {e}"))
    }

    pub fn upsert_many(&self, summaries: &[RichMailSummary]) -> Result<usize, String> {
        if summaries.is_empty() {
            return Ok(0);
        }
        self.ensure_schema()?;
        let now_ts = now_lima().timestamp();
        let mut conn = self.connect(false)?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("Error iniciando transacción FTS5: {e}"))?;

        for m in summaries {
            let etiquetas_json =
                serde_json::to_string(&m.etiquetas).unwrap_or_else(|_| "[]".to_string());
            let adjuntos_json =
                serde_json::to_string(&m.adjuntos).unwrap_or_else(|_| "[]".to_string());
            let motivos_json =
                serde_json::to_string(&m.motivos).unwrap_or_else(|_| "[]".to_string());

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
                    i32::from(m.no_leido),
                    i32::from(m.importante_gmail),
                    i32::from(m.destacado),
                    i32::from(m.tiene_adjuntos),
                    adjuntos_json,
                    i32::from(m.es_lista_masiva),
                    m.puntaje,
                    motivos_json,
                    m.enlace,
                    now_ts,
                ],
            )
            .map_err(|e| format!("Error insertando mensaje {}: {e}", m.id))?;

            tx.execute("DELETE FROM messages_fts WHERE id = ?1", params![m.id])
                .map_err(|e| format!("Error limpiando FTS {}: {e}", m.id))?;
            tx.execute(
                "INSERT INTO messages_fts (id, de, asunto, fragmento, adjuntos) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    m.id,
                    m.de,
                    m.asunto,
                    m.fragmento,
                    m.adjuntos.join(" "),
                ],
            )
            .map_err(|e| format!("Error indexando FTS {}: {e}", m.id))?;
        }

        tx.commit()
            .map_err(|e| format!("Error confirmando transacción FTS5: {e}"))?;
        Ok(summaries.len())
    }

    pub fn sanitize_fts_query(raw_query: &str) -> String {
        let mut clean = Vec::new();
        for mat in fts_token_re().find_iter(raw_query) {
            let tok = mat.as_str();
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

    fn row_to_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<RichMailSummary> {
        let etiquetas_raw: String = row.get("etiquetas_json")?;
        let adjuntos_raw: String = row.get("adjuntos_json")?;
        let motivos_raw: String = row.get("motivos_json")?;

        let etiquetas: Vec<String> = serde_json::from_str(&etiquetas_raw).unwrap_or_default();
        let adjuntos: Vec<String> = serde_json::from_str(&adjuntos_raw).unwrap_or_default();
        let motivos: Vec<String> = serde_json::from_str(&motivos_raw).unwrap_or_default();

        Ok(RichMailSummary {
            id: row.get("id")?,
            thread_id: row.get("thread_id")?,
            fecha_raw: row.get("fecha_raw")?,
            fecha_arequipa: row.get("fecha_arequipa")?,
            fecha_ts: row.get("fecha_ts")?,
            de: row.get("de")?,
            remitente_email: row.get("remitente_email")?,
            asunto: row.get("asunto")?,
            fragmento: row.get("fragmento")?,
            etiquetas,
            no_leido: row.get::<_, i64>("no_leido")? != 0,
            importante_gmail: row.get::<_, i64>("importante_gmail")? != 0,
            destacado: row.get::<_, i64>("destacado")? != 0,
            tiene_adjuntos: row.get::<_, i64>("tiene_adjuntos")? != 0,
            adjuntos,
            es_lista_masiva: row.get::<_, i64>("es_lista_masiva")? != 0,
            puntaje: row.get("puntaje")?,
            motivos,
            enlace: row.get("enlace")?,
        })
    }

    pub fn search(&self, query: &str, days: Option<i64>, limit: usize) -> Vec<RichMailSummary> {
        if !self.db_path.is_file() {
            return Vec::new();
        }
        let fts_q = Self::sanitize_fts_query(query);
        let cutoff_ts = match days {
            Some(d) if d > 0 => (now_lima() - ChronoDuration::days(d)).timestamp(),
            _ => 0,
        };
        let capped_limit = limit.clamp(1, 200) as i64;

        let Ok(conn) = self.connect(true) else {
            return Vec::new();
        };

        let mut results = Vec::new();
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
            if let Ok(rows) = stmt.query_map(
                params![fts_q, cutoff_ts, capped_limit],
                Self::row_to_summary,
            ) {
                for r in rows.flatten() {
                    results.push(r);
                }
            }
        } else {
            let Ok(mut stmt) = conn.prepare(
                "SELECT * FROM messages
                 WHERE fecha_ts >= ?1
                 ORDER BY puntaje DESC, fecha_ts DESC
                 LIMIT ?2",
            ) else {
                return Vec::new();
            };
            if let Ok(rows) = stmt.query_map(params![cutoff_ts, capped_limit], Self::row_to_summary)
            {
                for r in rows.flatten() {
                    results.push(r);
                }
            }
        }
        results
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
        let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
            return HashSet::new();
        };
        rows.flatten().collect()
    }

    pub fn stats(&self) -> MailIndexStats {
        if !self.db_path.is_file() {
            return MailIndexStats {
                existe: false,
                db_path: None,
                total: 0,
                no_leidos: 0,
                ultimo_correo: String::new(),
                ultima_sync_ts: 0,
            };
        }
        let Ok(conn) = self.connect(true) else {
            return MailIndexStats {
                existe: false,
                db_path: None,
                total: 0,
                no_leidos: 0,
                ultimo_correo: String::new(),
                ultima_sync_ts: 0,
            };
        };
        let res = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(no_leido), 0), COALESCE(MAX(fecha_arequipa), ''), COALESCE(MAX(synced_ts), 0) FROM messages",
            [],
            |row| {
                Ok(MailIndexStats {
                    existe: true,
                    db_path: Some(self.db_path.display().to_string()),
                    total: row.get::<_, i64>(0)?.max(0) as usize,
                    no_leidos: row.get::<_, i64>(1)?.max(0) as usize,
                    ultimo_correo: row.get::<_, String>(2)?,
                    ultima_sync_ts: row.get::<_, i64>(3)?,
                })
            },
        );
        res.unwrap_or(MailIndexStats {
            existe: false,
            db_path: None,
            total: 0,
            no_leidos: 0,
            ultimo_correo: String::new(),
            ultima_sync_ts: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[derive(Debug, Deserialize)]
    struct GoldenCorpus {
        importance_scorer: Vec<GoldenScorerCase>,
    }

    #[derive(Debug, Deserialize)]
    struct GoldenScorerCase {
        label: String,
        now_ts: i64,
        input: RichMailSummary,
        expected: RichMailSummary,
    }

    #[test]
    fn test_importance_scorer_6_of_6_golden_corpus() {
        let corpus_path = Path::new("/home/diego/.local/src/carlos-rs-fixtures/golden_corpus.json");
        let raw = fs::read_to_string(corpus_path).expect("must read golden_corpus.json");
        let corpus: GoldenCorpus = serde_json::from_str(&raw).expect("valid golden JSON");
        assert_eq!(corpus.importance_scorer.len(), 6);

        let scorer = ImportanceScorer::new(Some(MailFilterConfig::default()));
        for case in &corpus.importance_scorer {
            let actual = scorer.score(&case.input, Some(case.now_ts));
            assert_eq!(
                actual.puntaje, case.expected.puntaje,
                "score mismatch on case {}",
                case.label
            );
            assert_eq!(
                actual.motivos, case.expected.motivos,
                "motivos mismatch on case {}",
                case.label
            );
            assert_eq!(
                actual, case.expected,
                "full summary mismatch on case {}",
                case.label
            );
        }
    }

    #[test]
    fn test_query_builder_profiles_and_date_parser_and_dedupe() {
        let qb = MailQueryBuilder::new(Some(MailFilterConfig::default()));
        let q_uni = qb.build("compiladores", "universidad", Some(30), true, true);
        assert!(q_uni.contains("(label:Universidad OR from:ulasalle.edu.pe OR from:classroom.google.com)"));
        assert!(q_uni.contains("-from:github.com"));
        assert!(q_uni.contains("compiladores"));
        assert!(q_uni.contains("has:attachment"));
        assert!(q_uni.contains("is:unread"));
        assert!(q_uni.contains("newer_than:30d"));

        // Searching github explicitly in 'limpio' skips excluding github.com
        let q_gh = qb.build("github.com PR", "limpio", None, false, false);
        assert!(!q_gh.contains("-from:github.com"));
        assert!(q_gh.contains("-from:linkedin.com"));

        // Work profile does not exclude linkedin/freelancer/workana
        let q_work = qb.build("rust", "trabajo", Some(7), false, false);
        assert!(q_work.starts_with("(from:linkedin.com OR from:freelancer.com OR from:workana.com)"));
        assert!(!q_work.contains("-from:linkedin.com"));

        // RFC-2822 -> America/Lima conversion
        let (iso, ts) = parse_email_date_lima("Tue, 15 Dec 2026 15:00:00 +0000");
        assert_eq!(iso, "2026-12-15T10:00-05:00");
        assert_eq!(ts, 1_797_346_800);

        assert_eq!(
            extract_email_address("Prof. Juan <JPerez@ulasalle.edu.pe>"),
            "jperez@ulasalle.edu.pe"
        );

        // Thread deduplication keeps highest score
        let m_low = RichMailSummary {
            id: "1".into(),
            thread_id: "th1".into(),
            fecha_raw: String::new(),
            fecha_arequipa: String::new(),
            fecha_ts: 100,
            de: String::new(),
            remitente_email: String::new(),
            asunto: "A".into(),
            fragmento: String::new(),
            etiquetas: vec![],
            no_leido: false,
            importante_gmail: false,
            destacado: false,
            tiene_adjuntos: false,
            adjuntos: vec![],
            es_lista_masiva: false,
            puntaje: 30,
            motivos: vec![],
            enlace: String::new(),
        };
        let mut m_high = m_low.clone();
        m_high.id = "2".into();
        m_high.puntaje = 85;
        let deduped = dedupe_by_thread(&[m_low, m_high]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].0.id, "2");
        assert_eq!(deduped[0].1, 2);
    }

    #[test]
    fn test_fts5_diacritic_insensitive_search_and_existing_db_compat() {
        let dir = std::env::temp_dir().join(format!("carlos_mail_fts_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("mail_index.db");
        let idx = MailFtsIndex::new(Some(db_path));

        let msg = RichMailSummary {
            id: "msg-tilde-1".into(),
            thread_id: "th-tilde-1".into(),
            fecha_raw: "Tue, 15 Dec 2026 10:00:00 -0500".into(),
            fecha_arequipa: "2026-12-15T10:00-05:00".into(),
            fecha_ts: now_lima().timestamp(),
            de: "Coordinación Académica <coord@ulasalle.edu.pe>".into(),
            remitente_email: "coord@ulasalle.edu.pe".into(),
            asunto: "Confirmación de Matrícula y Sustentación Semántica".into(),
            fragmento: "Revisión de rúbrica de evaluación en Arequipa.".into(),
            etiquetas: vec!["INBOX".into()],
            no_leido: true,
            importante_gmail: true,
            destacado: false,
            tiene_adjuntos: true,
            adjuntos: vec!["rúbrica_final.pdf".into()],
            es_lista_masiva: false,
            puntaje: 95,
            motivos: vec!["docente o correo directo ULASALLE".into()],
            enlace: "https://mail.google.com/mail/u/0/#inbox/msg-tilde-1".into(),
        };

        assert_eq!(idx.upsert_many(&[msg]).unwrap(), 1);
        assert!(idx.existing_ids().contains("msg-tilde-1"));
        assert_eq!(idx.stats().total, 1);

        // Search WITHOUT accents must match accented subject, snippet, sender, and attachments!
        let hits1 = idx.search("matricula sustentacion semantica", None, 10);
        assert_eq!(hits1.len(), 1);
        assert_eq!(hits1[0].id, "msg-tilde-1");

        let hits2 = idx.search("rubrica evaluacion coordinacion", None, 10);
        assert_eq!(hits2.len(), 1);
        assert_eq!(hits2[0].id, "msg-tilde-1");

        // Also verify read-only compatibility with live ~/.local/share/carlos/mail_index.db if present
        let real_db = default_mail_index_db_path();
        if real_db.is_file() {
            let real_idx = MailFtsIndex::new(Some(real_db));
            let st = real_idx.stats();
            assert!(st.existe);
            let _ = real_idx.search("universidad", None, 5);
        }
    }
}
