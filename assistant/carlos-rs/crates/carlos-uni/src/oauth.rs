//! Read-only OAuth2 PKCE S256 client and exponential-backoff HTTP client for Carlos University.
//!
//! Strictly 100% read-only against Google APIs:
//! - Only `GET` requests to Gmail, Classroom, and Drive.
//! - `POST` is restricted exclusively to the OAuth2 token endpoint (`https://oauth2.googleapis.com/token`
//!   or a localhost mock override in unit tests) for authorization code exchange and refresh.
//! - Zero destructive filesystem calls (`remove_file`, `remove_dir*`, `set_len` are never used).

use carlos_types::atomic_write_0600;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const UNIVERSITY_EMAIL: &str = "usuario@ejemplo.edu";
pub const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

pub const SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/classroom.courses.readonly",
    "https://www.googleapis.com/auth/classroom.student-submissions.me.readonly",
    "https://www.googleapis.com/auth/classroom.announcements.readonly",
    "https://www.googleapis.com/auth/classroom.courseworkmaterials.readonly",
    "https://www.googleapis.com/auth/gmail.readonly",
    "https://www.googleapis.com/auth/drive.readonly",
];

pub const BACKOFF_DELAYS_MS: &[u64] = &[500, 1000, 2000, 4000];

/// Configurable paths and endpoints for OAuth and API requests.
/// Defaults to user runtime directories when invoked normally, and allows
/// isolated temporary directories + mock localhost servers in unit tests.
#[derive(Debug, Clone)]
pub struct UniConfig {
    pub email: String,
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub credentials_path: PathBuf,
    pub token_path: PathBuf,
    pub download_dir: PathBuf,
    pub mail_filters_path: PathBuf,
    pub mail_index_db_path: PathBuf,
    pub reuniones_md_path: PathBuf,
    pub auth_url: String,
    pub token_url: String,
    pub gmail_base_url: String,
    pub classroom_base_url: String,
    pub drive_base_url: String,
    pub backoff_scale_ms: Option<u64>,
}

impl Default for UniConfig {
    fn default() -> Self {
        Self::from_env()
    }
}

impl UniConfig {
    pub fn from_env() -> Self {
        let home = std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/home/diego"));
        let config_dir = std::env::var("CARLOS_GOOGLE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home.join(".config/carlos-google"));
        let state_dir = std::env::var("CARLOS_GOOGLE_STATE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home.join(".local/state/carlos-google"));
        let credentials_path = config_dir.join("credentials.json");
        let token_path = state_dir.join("token.json");
        let download_dir = std::env::var("CARLOS_UNI_DOWNLOAD_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| home.join("Escritorio/Universidad"));
        let mail_filters_path = std::env::var("CARLOS_MAIL_FILTERS_CONFIG")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config/carlos/correo_filtros.toml"));
        let mail_index_db_path = std::env::var("CARLOS_MAIL_INDEX_DB")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share/carlos/mail_index.db"));
        let reuniones_md_path = std::env::var("CARLOS_REUNIONES_MD")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("Recuerdos Asistente Carlos/reuniones.md"));

        let gmail_base_url = std::env::var("CARLOS_GMAIL_BASE_URL")
            .unwrap_or_else(|_| "https://gmail.googleapis.com/gmail/v1/users/me".to_string());
        let classroom_base_url = std::env::var("CARLOS_CLASSROOM_BASE_URL")
            .unwrap_or_else(|_| "https://classroom.googleapis.com/v1".to_string());
        let drive_base_url = std::env::var("CARLOS_DRIVE_BASE_URL")
            .unwrap_or_else(|_| "https://www.googleapis.com/drive/v3".to_string());
        let token_url = std::env::var("CARLOS_OAUTH_TOKEN_URL")
            .unwrap_or_else(|_| TOKEN_URL.to_string());

        Self {
            email: UNIVERSITY_EMAIL.to_string(),
            config_dir,
            state_dir,
            credentials_path,
            token_path,
            download_dir,
            mail_filters_path,
            mail_index_db_path,
            reuniones_md_path,
            auth_url: AUTH_URL.to_string(),
            token_url,
            gmail_base_url,
            classroom_base_url,
            drive_base_url,
            backoff_scale_ms: None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ApiError {
    Permission(String),
    Unauthorized(String),
    RateLimited(String),
    Network(String),
    Http(u16, String),
    Other(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Permission(s)
            | ApiError::Unauthorized(s)
            | ApiError::RateLimited(s)
            | ApiError::Network(s)
            | ApiError::Other(s) => write!(f, "{s}"),
            ApiError::Http(_, s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<ApiError> for String {
    fn from(e: ApiError) -> Self {
        e.to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthClientCredentials {
    pub client_id: String,
    pub client_secret: String,
}

/// URL-safe base64 encoding without padding (`=`).
pub fn base64url_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(ALPHABET[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
    }
    out
}

/// URL-safe (and standard) base64 decoding, tolerant of missing padding and whitespace.
pub fn base64url_decode(encoded: &str) -> Result<Vec<u8>, String> {
    let mut sextets = Vec::with_capacity(encoded.len());
    for b in encoded.bytes() {
        if b == b'=' || b.is_ascii_whitespace() {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return Err("Base64 inválido".to_string()),
        };
        sextets.push(val);
    }
    if sextets.len() % 4 == 1 {
        return Err("Longitud Base64 inválida".to_string());
    }
    let mut out = Vec::with_capacity(sextets.len() * 3 / 4);
    let mut i = 0;
    while i + 4 <= sextets.len() {
        let n = ((sextets[i] as u32) << 18)
            | ((sextets[i + 1] as u32) << 12)
            | ((sextets[i + 2] as u32) << 6)
            | (sextets[i + 3] as u32);
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
        i += 4;
    }
    let rem = sextets.len() - i;
    if rem == 2 {
        let n = ((sextets[i] as u32) << 18) | ((sextets[i + 1] as u32) << 12);
        out.push(((n >> 16) & 0xff) as u8);
    } else if rem == 3 {
        let n = ((sextets[i] as u32) << 18)
            | ((sextets[i + 1] as u32) << 12)
            | ((sextets[i + 2] as u32) << 6);
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
    }
    Ok(out)
}

/// Percent-encode a string (RFC 3986 unreserved characters kept intact, plus `safe` ASCII bytes).
pub fn url_encode_with_safe(input: &str, safe: &[u8]) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || safe.contains(&b)
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub fn url_encode(input: &str) -> String {
    url_encode_with_safe(input, b"")
}

/// Form URL-encode key/value pairs (`application/x-www-form-urlencoded`).
pub fn form_urlencode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn parse_query_string(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(pair), String::new()),
        };
        map.entry(k).or_insert(v);
    }
    map
}

/// Append or replace `pageToken` in a URL preserving existing query items.
pub fn with_page_token(base_url: &str, page_token: &str) -> String {
    let (without_frag, frag) = match base_url.split_once('#') {
        Some((a, f)) => (a, Some(f)),
        None => (base_url, None),
    };
    let (path, existing_query) = match without_frag.split_once('?') {
        Some((p, q)) => (p, q),
        None => (without_frag, ""),
    };
    let mut pairs: Vec<String> = Vec::new();
    for item in existing_query.split('&') {
        if item.is_empty() {
            continue;
        }
        let key = item.split_once('=').map(|(k, _)| k).unwrap_or(item);
        if percent_decode(key) != "pageToken" {
            pairs.push(item.to_string());
        }
    }
    pairs.push(format!("pageToken={}", url_encode(page_token)));
    let mut built = format!("{}?{}", path, pairs.join("&"));
    if let Some(f) = frag {
        built.push('#');
        built.push_str(f);
    }
    built
}

fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    let mut f = File::open("/dev/urandom")
        .map_err(|e| format!("No pude leer entropía del sistema: {e}"))?;
    f.read_exact(&mut buf)
        .map_err(|e| format!("Entropía insuficiente: {e}"))?;
    Ok(buf)
}

pub fn generate_pkce_s256() -> Result<(String, String), String> {
    let verifier_bytes = random_bytes(64)?;
    let verifier = base64url_encode(&verifier_bytes);
    let challenge = pkce_s256_challenge(&verifier);
    Ok((verifier, challenge))
}

pub fn pkce_s256_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    let digest = hasher.finalize();
    base64url_encode(&digest)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Ensure private OAuth directories exist with `0o700` permissions.
pub fn ensure_private_dirs(cfg: &UniConfig) -> Result<(), String> {
    fs::create_dir_all(&cfg.config_dir)
        .map_err(|e| format!("No pude crear {}: {e}", cfg.config_dir.display()))?;
    fs::create_dir_all(&cfg.state_dir)
        .map_err(|e| format!("No pude crear {}: {e}", cfg.state_dir.display()))?;
    fs::set_permissions(&cfg.config_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("No pude asegurar permisos 0700 en {}: {e}", cfg.config_dir.display()))?;
    fs::set_permissions(&cfg.state_dir, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("No pude asegurar permisos 0700 en {}: {e}", cfg.state_dir.display()))?;
    Ok(())
}

/// Strictly validate `credentials.json`:
/// - `symlink_metadata` (lstat): must exist and be a regular file (not symlink/dir/fifo)
/// - `uid == libc::getuid()`
/// - `mode & 0o077 == 0`
/// - Valid JSON containing `installed` or `web` with non-empty `client_id` and `client_secret`
pub fn load_client(credentials_path: &Path) -> Result<OAuthClientCredentials, String> {
    let meta = match fs::symlink_metadata(credentials_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("Falta el archivo OAuth: {}", credentials_path.display()));
        }
        Err(e) => {
            return Err(format!(
                "No pude revisar el archivo OAuth {}: {e}",
                credentials_path.display()
            ));
        }
    };

    if !meta.file_type().is_file() {
        return Err(format!(
            "El archivo OAuth no es un archivo regular: {}",
            credentials_path.display()
        ));
    }

    // SAFETY: `libc::getuid()` has no preconditions and always succeeds on Linux.
    let current_uid = unsafe { libc::getuid() };
    if meta.uid() != current_uid {
        return Err(format!(
            "El archivo OAuth no pertenece al usuario actual: {}",
            credentials_path.display()
        ));
    }

    if (meta.mode() & 0o077) != 0 {
        return Err(format!(
            "El archivo OAuth tiene permisos de grupo u otros; ejecuta: chmod 600 {}",
            credentials_path.display()
        ));
    }

    let raw = fs::read_to_string(credentials_path)
        .map_err(|e| format!("No pude leer {}: {e}", credentials_path.display()))?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("El JSON OAuth es inválido: {e}"))?;

    let client_obj = parsed
        .get("installed")
        .or_else(|| parsed.get("web"))
        .and_then(|v| v.as_object())
        .ok_or_else(|| "El JSON OAuth no contiene las credenciales esperadas".to_string())?;

    let client_id = client_obj
        .get("client_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let client_secret = client_obj
        .get("client_secret")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if client_id.is_empty() || client_secret.is_empty() {
        return Err("El JSON OAuth no contiene las credenciales esperadas".to_string());
    }

    Ok(OAuthClientCredentials {
        client_id,
        client_secret,
    })
}

/// Atomically persist `token.json` with mode `0o600` using `carlos_types::atomic_write_0600`.
pub fn save_token(cfg: &UniConfig, token_data: &Value) -> Result<(), String> {
    ensure_private_dirs(cfg)?;
    let bytes = serde_json::to_vec(token_data)
        .map_err(|e| format!("Error serializando token OAuth: {e}"))?;
    atomic_write_0600(&cfg.token_path, &bytes)
        .map_err(|e| format!("No pude guardar token OAuth de forma segura: {e}"))?;
    Ok(())
}

fn is_allowed_token_endpoint(url: &str) -> bool {
    url == TOKEN_URL
        || url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://localhost:")
}

/// POST form-urlencoded exclusively to Google's OAuth2 token endpoint (or localhost test mock).
pub fn post_token_form(token_url: &str, form_pairs: &[(&str, &str)]) -> Result<Value, String> {
    if !is_allowed_token_endpoint(token_url) {
        return Err("Operación bloqueada: POST solo está permitido al endpoint OAuth token.".to_string());
    }
    let body = form_urlencode(form_pairs);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(25))
        .build();

    match agent
        .post(token_url)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .send_string(&body)
    {
        Ok(resp) => {
            let text = resp
                .into_string()
                .map_err(|_| "Respuesta inválida del servidor OAuth de Google".to_string())?;
            serde_json::from_str(&text)
                .map_err(|_| "Respuesta JSON inválida del servidor OAuth de Google".to_string())
        }
        Err(ureq::Error::Status(code, resp)) => {
            let mut detail = String::new();
            if let Ok(err_text) = resp.into_string() {
                if let Ok(payload) = serde_json::from_str::<Value>(&err_text) {
                    let mut parts = Vec::new();
                    if let Some(e) = payload.get("error").and_then(|v| v.as_str()) {
                        if !e.is_empty() {
                            parts.push(e.to_string());
                        }
                    }
                    if let Some(d) = payload.get("error_description").and_then(|v| v.as_str()) {
                        if !d.is_empty() {
                            parts.push(d.to_string());
                        }
                    }
                    detail = parts.join(" - ");
                }
            }
            let suffix = if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            };
            Err(format!(
                "Google rechazó la autorización (HTTP {code}){suffix}"
            ))
        }
        Err(ureq::Error::Transport(_)) => {
            Err("No pude conectar con Google; revisa la conexión a Internet".to_string())
        }
    }
}

/// Load a valid `access_token` from `token.json`, automatically refreshing via `refresh_token`
/// when expired (within a 60-second safety margin) and saving atomically with `0o600`.
pub fn access_token(cfg: &UniConfig) -> Result<String, String> {
    if !cfg.token_path.is_file() {
        return Err("Falta autorizar la cuenta. Ejecuta: carlos-universidad autorizar".to_string());
    }
    let raw = fs::read_to_string(&cfg.token_path)
        .map_err(|e| format!("No pude leer el token OAuth: {e}"))?;
    let mut token_val: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Token OAuth corrupto: {e}"))?;

    let now = unix_now_secs();
    let saved_at = token_val.get("saved_at").and_then(|v| v.as_i64()).unwrap_or(0);
    let expires_in = token_val.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(0);

    if let Some(existing_tok) = token_val
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        if now < saved_at + expires_in - 60 {
            return Ok(existing_tok.to_string());
        }
    }

    let refresh = token_val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .ok_or_else(|| {
            "La autorización caducó. Ejecuta: carlos-universidad autorizar".to_string()
        })?;

    let client = load_client(&cfg.credentials_path)?;
    let renewed = post_token_form(
        &cfg.token_url,
        &[
            ("client_id", &client.client_id),
            ("client_secret", &client.client_secret),
            ("refresh_token", &refresh),
            ("grant_type", "refresh_token"),
        ],
    )?;

    let obj = token_val
        .as_object_mut()
        .ok_or_else(|| "Estructura de token OAuth inválida".to_string())?;
    if let Some(renewed_obj) = renewed.as_object() {
        for (k, v) in renewed_obj {
            obj.insert(k.clone(), v.clone());
        }
    }
    obj.insert("saved_at".to_string(), Value::from(unix_now_secs()));

    let new_access = obj
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .ok_or_else(|| "Google no devolvió un access_token válido al refrescar".to_string())?;

    save_token(cfg, &token_val)?;
    Ok(new_access)
}

pub fn is_rate_limit_response(code: u16, err_body: &str) -> bool {
    code == 429
        || (code == 403
            && (err_body.contains("rateLimitExceeded")
                || err_body.contains("userRateLimitExceeded")
                || err_body.contains("Quota exceeded")))
}

fn sleep_backoff(cfg: &UniConfig, attempt: usize) {
    let base_ms = BACKOFF_DELAYS_MS.get(attempt).copied().unwrap_or(4000);
    let ms = match cfg.backoff_scale_ms {
        Some(scale) => scale.saturating_mul(1_u64 << attempt),
        None => base_ms,
    };
    if ms > 0 {
        thread::sleep(Duration::from_millis(ms));
    }
}

/// Execute a read-only `GET` returning parsed JSON, with 25 s timeout and exponential backoff
/// (`0.5s`, `1s`, `2s`, `4s`) on HTTP 429 or 403 rate-limit responses.
pub fn api_get_with_config(cfg: &UniConfig, url: &str, token: &str) -> Result<Value, ApiError> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(25))
        .build();

    for attempt in 0..5 {
        match agent
            .get(url)
            .set("Authorization", &format!("Bearer {token}"))
            .call()
        {
            Ok(resp) => {
                let body = resp.into_string().map_err(|_| {
                    ApiError::Other("Respuesta ilegible de Google API".to_string())
                })?;
                let val: Value = serde_json::from_str(&body).map_err(|_| {
                    ApiError::Other("Respuesta JSON inválida de Google API".to_string())
                })?;
                return Ok(val);
            }
            Err(ureq::Error::Status(code, resp)) => {
                let err_body = resp.into_string().unwrap_or_default();
                if is_rate_limit_response(code, &err_body) && attempt < 4 {
                    sleep_backoff(cfg, attempt);
                    continue;
                }
                if is_rate_limit_response(code, &err_body) {
                    return Err(ApiError::RateLimited(
                        "Google limitó temporalmente las consultas; vuelve a intentar en unos segundos"
                            .to_string(),
                    ));
                }
                if code == 403 {
                    return Err(ApiError::Permission(
                        "La universidad o Google bloqueó este permiso; no se cambiaron datos"
                            .to_string(),
                    ));
                }
                if code == 401 {
                    return Err(ApiError::Unauthorized(
                        "Google rechazó la autorización; vuelve a autorizar la cuenta".to_string(),
                    ));
                }
                return Err(ApiError::Http(
                    code,
                    format!("Google respondió con error HTTP {code}"),
                ));
            }
            Err(ureq::Error::Transport(_)) => {
                return Err(ApiError::Network(
                    "No pude conectar con Google; revisa la conexión a Internet".to_string(),
                ));
            }
        }
    }

    Err(ApiError::RateLimited(
        "Google limitó temporalmente las consultas; vuelve a intentar en unos segundos".to_string(),
    ))
}

pub fn api_get(url: &str, token: &str) -> Result<Value, String> {
    api_get_with_config(&UniConfig::default(), url, token).map_err(|e| e.to_string())
}

/// Execute a read-only `GET` returning raw bytes (for Drive exports / `alt=media`),
/// with 60 s timeout and exponential backoff (`0.5s`, `1s`, `2s`, `4s`) on rate limits.
pub fn api_get_bytes_with_config(
    cfg: &UniConfig,
    url: &str,
    token: &str,
) -> Result<Vec<u8>, ApiError> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(60))
        .build();

    for attempt in 0..5 {
        match agent
            .get(url)
            .set("Authorization", &format!("Bearer {token}"))
            .call()
        {
            Ok(resp) => {
                let mut bytes = Vec::new();
                resp.into_reader()
                    .take(256 * 1024 * 1024)
                    .read_to_end(&mut bytes)
                    .map_err(|_| {
                        ApiError::Network(
                            "No pude completar la descarga desde Google; revisa tu Internet"
                                .to_string(),
                        )
                    })?;
                return Ok(bytes);
            }
            Err(ureq::Error::Status(code, resp)) => {
                let err_body = resp.into_string().unwrap_or_default();
                if is_rate_limit_response(code, &err_body) && attempt < 4 {
                    sleep_backoff(cfg, attempt);
                    continue;
                }
                if is_rate_limit_response(code, &err_body) {
                    return Err(ApiError::RateLimited(
                        "Google limitó temporalmente las descargas; vuelve a intentar en unos segundos"
                            .to_string(),
                    ));
                }
                if code == 403 {
                    return Err(ApiError::Permission(
                        "Falta permiso de solo lectura en Drive/Classroom; ejecuta: carlos-universidad autorizar"
                            .to_string(),
                    ));
                }
                if code == 401 {
                    return Err(ApiError::Unauthorized(
                        "Google rechazó la autorización; ejecuta: carlos-universidad autorizar"
                            .to_string(),
                    ));
                }
                return Err(ApiError::Http(
                    code,
                    format!("Google respondió con error HTTP {code} al descargar"),
                ));
            }
            Err(ureq::Error::Transport(_)) => {
                return Err(ApiError::Network(
                    "No pude conectar con Google al descargar; revisa tu Internet".to_string(),
                ));
            }
        }
    }

    Err(ApiError::RateLimited(
        "Google limitó temporalmente las descargas; vuelve a intentar en unos segundos".to_string(),
    ))
}

pub fn api_get_bytes(url: &str, token: &str) -> Result<Vec<u8>, ApiError> {
    api_get_bytes_with_config(&UniConfig::default(), url, token)
}

/// Verify that the authorized Gmail profile matches `usuario@ejemplo.edu`.
pub fn verify_account<'a>(cfg: &UniConfig, token: &'a str) -> Result<&'a str, String> {
    let url = format!("{}/profile", cfg.gmail_base_url.trim_end_matches('/'));
    let profile = api_get_with_config(cfg, &url, token).map_err(|e| e.to_string())?;
    let account = profile
        .get("emailAddress")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !account.eq_ignore_ascii_case(&cfg.email) {
        return Err("La cuenta autorizada no es la cuenta universitaria esperada".to_string());
    }
    Ok(token)
}

pub fn verified_token(cfg: &UniConfig) -> Result<String, String> {
    let tok = access_token(cfg)?;
    verify_account(cfg, &tok)?;
    Ok(tok)
}

/// Paginate a Google REST list endpoint up to 100 pages, detecting repeated pagination tokens.
pub fn pages(cfg: &UniConfig, base_url: &str, token: &str, key: &str) -> Result<Vec<Value>, String> {
    let mut items = Vec::new();
    let mut url = base_url.to_string();
    let mut seen_tokens = HashSet::new();

    for _ in 0..100 {
        let page = api_get_with_config(cfg, &url, token).map_err(|e| e.to_string())?;
        if let Some(arr) = page.get(key).and_then(|v| v.as_array()) {
            items.extend(arr.iter().cloned());
        }
        let next_page = page
            .get("nextPageToken")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let Some(next_tok) = next_page else {
            return Ok(items);
        };
        if !seen_tokens.insert(next_tok.to_string()) {
            return Err(
                "Google repitió el token de paginación; el listado quedaría incompleto".to_string(),
            );
        }
        url = with_page_token(base_url, next_tok);
    }

    Err("Se alcanzó el límite de 100 páginas; el listado quedaría incompleto".to_string())
}

pub fn safe_pages(cfg: &UniConfig, base_url: &str, token: &str, key: &str) -> Vec<Value> {
    pages(cfg, base_url, token, key).unwrap_or_default()
}

/// Interactive OAuth2 PKCE S256 authorization flow binding `127.0.0.1:0` with all 6 `readonly` scopes.
pub fn authorize(cfg: &UniConfig) -> Result<(), String> {
    authorize_with_opener(cfg, |auth_full_url| {
        let _ = Command::new("xdg-open").arg(auth_full_url).spawn();
    })
}

pub fn authorize_with_opener<F>(cfg: &UniConfig, opener: F) -> Result<(), String>
where
    F: FnOnce(&str),
{
    let client = load_client(&cfg.credentials_path)?;
    ensure_private_dirs(cfg)?;

    let (verifier, challenge) = generate_pkce_s256()?;
    let state = base64url_encode(&random_bytes(32)?);

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("No pude abrir puerto local OAuth: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("No pude obtener puerto local OAuth: {e}"))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/");
    let scopes_joined = SCOPES.join(" ");

    let query = form_urlencode(&[
        ("client_id", &client.client_id),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("scope", &scopes_joined),
        ("access_type", "offline"),
        ("prompt", "consent"),
        ("login_hint", &cfg.email),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    let full_auth_url = format!("{}?{}", cfg.auth_url, query);

    println!("Se abrirá Google. Revisa que la cuenta sea {}", cfg.email);
    println!("Carlos solicita solo lectura de Classroom y Gmail.");
    opener(&full_auth_url);

    let auth_code = receive_oauth_callback(&listener, &state)?;

    let mut data = post_token_form(
        &cfg.token_url,
        &[
            ("client_id", &client.client_id),
            ("client_secret", &client.client_secret),
            ("code", &auth_code),
            ("code_verifier", &verifier),
            ("grant_type", "authorization_code"),
            ("redirect_uri", &redirect),
        ],
    )?;

    let granted_str = data.get("scope").and_then(|v| v.as_str()).unwrap_or("");
    let granted: HashSet<&str> = granted_str.split_whitespace().collect();
    let mut missing: Vec<&str> = SCOPES
        .iter()
        .copied()
        .filter(|s| !granted.contains(s))
        .collect();
    missing.sort_unstable();
    if !missing.is_empty() {
        return Err(format!(
            "Google no concedió estos permisos de solo lectura: {}",
            missing.join(", ")
        ));
    }

    let access_tok = data
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Google no devolvió access_token".to_string())?
        .to_string();

    verify_account(cfg, &access_tok)?;

    let mut sorted_scopes: Vec<Value> = granted
        .into_iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .into_iter()
        .map(Value::from)
        .collect();
    sorted_scopes.sort_by(|a, b| a.as_str().cmp(&b.as_str()));

    if let Some(obj) = data.as_object_mut() {
        obj.insert("scopes".to_string(), Value::Array(sorted_scopes));
        obj.insert("saved_at".to_string(), Value::from(unix_now_secs()));
    } else {
        let mut map = Map::new();
        map.insert("access_token".to_string(), Value::from(access_tok));
        map.insert("scopes".to_string(), Value::Array(sorted_scopes));
        map.insert("saved_at".to_string(), Value::from(unix_now_secs()));
        data = Value::Object(map);
    }

    save_token(cfg, &data)?;
    println!("Autorización guardada en una carpeta privada del usuario.");
    Ok(())
}

fn receive_oauth_callback(listener: &TcpListener, expected_state: &str) -> Result<String, String> {
    // Poll accept with a 300s deadline using SO_RCVTIMEO / nonblocking accept loop
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Error configurando socket OAuth: {e}"))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    let (mut stream, _) = loop {
        match listener.accept() {
            Ok(pair) => break pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    return Err("No se completó la autorización en Google".to_string());
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("Error recibiendo callback OAuth: {e}")),
        }
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut reader = BufReader::new(&stream);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|_| "Callback HTTP inválido".to_string())?;

    // Drain remaining request headers
    loop {
        let mut hdr = String::new();
        match reader.read_line(&mut hdr) {
            Ok(0) => break,
            Ok(_) if hdr == "\r\n" || hdr == "\n" => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }

    let raw_target = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("/");
    let query_part = raw_target
        .split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("");
    let params = parse_query_string(query_part);

    let got_state = params.get("state").map(|s| s.as_str()).unwrap_or("");
    if !constant_time_eq(got_state.as_bytes(), expected_state.as_bytes()) {
        let body = "<p>Estado OAuth inválido.</p>";
        let resp = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
        return Err("Estado OAuth inválido".to_string());
    }

    let code = params.get("code").cloned().filter(|s| !s.is_empty());
    let err = params.get("error").cloned().filter(|s| !s.is_empty());

    let (status_line, html_body) = if code.is_some() {
        (
            "HTTP/1.1 200 OK",
            "<p>Autorización recibida. Puedes cerrar esta pestaña.</p>".to_string(),
        )
    } else {
        (
            "HTTP/1.1 400 Bad Request",
            format!(
                "<p>Google no autorizó la conexión: {}.</p>",
                err.as_deref().unwrap_or("sin código")
            ),
        )
    };

    let resp = format!(
        "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html_body}",
        html_body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();

    code.ok_or_else(|| "No se completó la autorización en Google".to_string())
}

/// Sanitize a filename or directory title safely across filesystems.
pub fn safe_name(value: &str, fallback: &str, max_len: usize) -> String {
    let mut cleaned = String::with_capacity(value.len());
    let mut prev_invalid = false;
    for ch in value.trim().chars() {
        let invalid = matches!(
            ch,
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\x00'..='\x1f'
        );
        if invalid {
            if !prev_invalid {
                cleaned.push('_');
            }
            prev_invalid = true;
        } else {
            cleaned.push(ch);
            prev_invalid = false;
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c| c == ' ' || c == '.');
    let base = if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        fallback
    } else {
        trimmed
    };
    let truncated: String = base.chars().take(max_len).collect();
    let final_str = truncated.trim_end_matches(|c| c == ' ' || c == '.');
    if final_str.is_empty() {
        fallback.to_string()
    } else {
        final_str.to_string()
    }
}

/// Choose a non-colliding file path inside `directory` without ever overwriting existing files.
pub fn unique_path(directory: &Path, filename: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(directory)
        .map_err(|e| format!("No pude crear carpeta {}: {e}", directory.display()))?;
    let clean_name = safe_name(filename, "archivo", 120);
    let base_path = Path::new(&clean_name);
    let candidate = directory.join(
        base_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("archivo"),
    );
    if !candidate.exists() {
        return Ok(candidate);
    }
    let stem = base_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("archivo");
    let ext = base_path.extension().and_then(|s| s.to_str());
    let suffix = match ext {
        Some(e) if !e.is_empty() => format!(".{e}"),
        _ => String::new(),
    };
    for idx in 2..1000 {
        let alt = directory.join(format!("{stem}_{idx}{suffix}"));
        if !alt.exists() {
            return Ok(alt);
        }
    }
    let rand_hex: String = random_bytes(4)
        .unwrap_or_else(|_| vec![0xab, 0xcd, 0xef, 0x01])
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(directory.join(format!("{stem}_{rand_hex}{suffix}")))
}

/// Append a download summary section to `<dest_root>/resumen.md`.
pub fn append_index_md(
    dest_root: &Path,
    section_title: &str,
    lines: &[String],
) -> Result<String, String> {
    fs::create_dir_all(dest_root)
        .map_err(|e| format!("No pude crear {}: {e}", dest_root.display()))?;
    let index_path = dest_root.join("resumen.md");
    let now_str = carlos_types::now_lima().format("%Y-%m-%d %H:%M").to_string();
    let header = "# Descargas Universitarias de Diego\n\nÍndice actualizado automáticamente por `carlos-universidad`.\n\n";
    let existing = if index_path.is_file() {
        fs::read_to_string(&index_path).unwrap_or_else(|_| header.to_string())
    } else {
        header.to_string()
    };
    let block = format!(
        "## {now_str} — {section_title}\n\n{}\n\n",
        lines.join("\n")
    );
    let full = format!("{existing}{block}");
    fs::write(&index_path, full.as_bytes())
        .map_err(|e| format!("No pude escribir índice {}: {e}", index_path.display()))?;
    Ok(index_path.to_string_lossy().into_owned())
}
