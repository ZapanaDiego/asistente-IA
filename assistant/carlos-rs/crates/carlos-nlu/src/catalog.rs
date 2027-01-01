//! Catálogo dinámico de aplicaciones y sitios web.
//!
//! Indexa archivos `.desktop` instalados en el sistema y sitios web frecuentes para resolver órdenes como abrir apps o páginas conocidas.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use unicode_normalization::UnicodeNormalization;

static FIELD_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^%[fFuUdDnNickvm]$").expect("valid FIELD_CODE_RE"));
static FOLD_PUNCT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[,;:¡!¿?…"'«»()\[\]—–/]+"#).expect("valid FOLD_PUNCT_RE"));
static SLUG_NON_ALNUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("valid SLUG_NON_ALNUM_RE"));
static WEB_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:la\s+pagina\s+de|pagina\s+de|el\s+sitio\s+de|sitio\s+de|web\s+de|la\s+web\s+de|el|la|mi)\s+",
    )
    .expect("valid WEB_PREFIX_RE")
});

/// Generic words that must never hijack aliases during `.desktop` auto-discovery.
pub static RESERVED_ALIAS_STOPWORDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "app",
        "application",
        "aplicacion",
        "archivo",
        "archivos",
        "ventana",
        "pestana",
        "pagina",
        "sistema",
        "configuracion",
        "ajustes",
        "settings",
        "help",
        "ayuda",
        "hora",
        "fecha",
        "horario",
        "agenda",
        "calendario",
        "tarea",
        "tareas",
        "correo",
        "correos",
        "musica",
        "video",
        "juegos",
        "editor",
        "navegador",
        "browser",
        "terminal",
        "consola",
        "explorador",
        "descargas",
        "documentos",
        "escritorio",
        "universidad",
        "carlos",
    ])
});

static KNOWN_EXTRA_ALIASES: LazyLock<HashMap<&'static str, &'static [&'static str]>> =
    LazyLock::new(|| {
        HashMap::from([
            ("discord", &["discord", "discor"][..]),
            ("obs", &["obs", "obs studio", "grabador de pantalla"][..]),
            ("blender", &["blender"][..]),
            ("krita", &["krita"][..]),
            ("alacritty", &["alacritty"][..]),
            (
                "davinciresolve",
                &["davinci", "davinci resolve", "resolve"][..],
            ),
            (
                "heroic",
                &["heroic", "heroic games", "heroic launcher"][..],
            ),
            ("antigravity", &["antigravity"][..]),
            ("btop", &["btop", "monitor del sistema"][..]),
            ("spotify", &["spotify"][..]),
            ("vlc", &["vlc"][..]),
            ("gimp", &["gimp"][..]),
            ("libreoffice", &["libreoffice", "office"][..]),
            ("telegram", &["telegram"][..]),
            ("obsidian", &["obsidian"][..]),
            ("calculator", &["calculadora"][..]),
            ("gnome-calculator", &["calculadora"][..]),
            ("kcalc", &["calculadora"][..]),
        ])
    });

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/home/usuario"))
}

pub fn default_apps_config_path() -> PathBuf {
    home_dir().join(".config/carlos/aplicaciones.toml")
}

pub fn default_desktop_dirs() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/usr/share/applications"),
        home_dir().join(".local/share/applications"),
    ]
}

pub fn fold_catalog(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    for ch in text.nfd() {
        if !unicode_normalization::char::is_combining_mark(ch) {
            for lc in ch.to_lowercase() {
                stripped.push(lc);
            }
        }
    }
    let cleaned = FOLD_PUNCT_RE.replace_all(&stripped, " ");
    let trimmed = cleaned.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | '-'));
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn slugify(name: &str) -> String {
    let folded = fold_catalog(name);
    let slug = SLUG_NON_ALNUM_RE.replace_all(&folded, "-");
    slug.trim_matches('-').to_string()
}

/// POSIX shell-style tokenizer matching Python's `shlex.split` for `.desktop` `Exec=` lines.
fn shlex_split(raw: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    if let Some(&next_ch) = chars.peek() {
                        if matches!(next_ch, '$' | '`' | '"' | '\\' | '\n') {
                            chars.next();
                            if next_ch != '\n' {
                                current.push(next_ch);
                            }
                        } else {
                            current.push(ch);
                        }
                    } else {
                        return None;
                    }
                } else {
                    current.push(ch);
                }
            }
            Some(_) => unreachable!(),
            None => match ch {
                '\'' | '"' => {
                    in_token = true;
                    quote = Some(ch);
                }
                '\\' => {
                    in_token = true;
                    if let Some(next_ch) = chars.next() {
                        if next_ch != '\n' {
                            current.push(next_ch);
                        }
                    } else {
                        return None;
                    }
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                _ => {
                    in_token = true;
                    current.push(ch);
                }
            },
        }
    }

    if quote.is_some() {
        return None;
    }
    if in_token {
        tokens.push(current);
    }
    Some(tokens)
}

pub fn clean_exec_command(raw_exec: &str) -> Vec<String> {
    if raw_exec.trim().is_empty() {
        return Vec::new();
    }
    let Some(tokens) = shlex_split(raw_exec) else {
        return Vec::new();
    };
    let mut cleaned = Vec::with_capacity(tokens.len());
    for tok in tokens {
        if FIELD_CODE_RE.is_match(&tok) {
            continue;
        }
        if tok.starts_with('%') && tok.chars().count() == 2 {
            continue;
        }
        cleaned.push(tok);
    }
    cleaned
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppEntry {
    pub key: String,
    pub name: String,
    pub command: Vec<String>,
    pub new_window_command: Vec<String>,
    pub classes: Vec<String>,
    pub aliases: Vec<String>,
    pub shortcuts: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSiteEntry {
    pub key: String,
    pub name: String,
    pub url: String,
    pub aliases: Vec<String>,
}

pub fn default_web_sites() -> Vec<WebSiteEntry> {
    let items: &[(&str, &str, &str, &[&str])] = &[
        (
            "youtube",
            "YouTube",
            "https://www.youtube.com",
            &["youtube", "you tube", "yt"],
        ),
        (
            "gmail",
            "Gmail",
            "https://mail.google.com",
            &["gmail", "g mail", "mi gmail", "mi correo"],
        ),
        (
            "classroom",
            "Google Classroom",
            "https://classroom.google.com",
            &[
                "classroom",
                "google classroom",
                "mi classroom",
                "aula virtual",
                "aula",
            ],
        ),
        (
            "drive",
            "Google Drive",
            "https://drive.google.com",
            &["drive", "google drive", "mi drive"],
        ),
        (
            "github",
            "GitHub",
            "https://github.com",
            &["github", "git hub"],
        ),
        (
            "whatsapp",
            "WhatsApp Web",
            "https://web.whatsapp.com",
            &["whatsapp", "whats app", "whatsapp web", "wasap"],
        ),
        (
            "chatgpt",
            "ChatGPT",
            "https://chatgpt.com",
            &["chatgpt", "chat gpt"],
        ),
        ("claude", "Claude", "https://claude.ai", &["claude", "claude ai"]),
        (
            "spotify",
            "Spotify",
            "https://open.spotify.com",
            &["spotify"],
        ),
        ("twitch", "Twitch", "https://www.twitch.tv", &["twitch"]),
        ("netflix", "Netflix", "https://www.netflix.com", &["netflix"]),
        ("google", "Google", "https://www.google.com", &["google"]),
        (
            "calendar",
            "Google Calendar",
            "https://calendar.google.com",
            &["google calendar", "calendario de google"],
        ),
        (
            "traductor",
            "Traductor",
            "https://translate.google.com",
            &["traductor", "google translate", "translate"],
        ),
        (
            "wikipedia",
            "Wikipedia",
            "https://es.wikipedia.org",
            &["wikipedia"],
        ),
        (
            "campus",
            "Campus La Salle",
            "https://classroom.google.com",
            &["campus", "campus virtual"],
        ),
    ];

    items
        .iter()
        .map(|(k, n, u, aliases)| WebSiteEntry {
            key: (*k).to_string(),
            name: (*n).to_string(),
            url: (*u).to_string(),
            aliases: aliases.iter().map(|s| (*s).to_string()).collect(),
        })
        .collect()
}

/// Deterministic catalog for direct website navigation and quick web searches.
#[derive(Debug, Clone)]
pub struct WebSiteCatalog {
    entries_list: Vec<WebSiteEntry>,
    alias_map: HashMap<String, WebSiteEntry>,
}

impl Default for WebSiteCatalog {
    fn default() -> Self {
        Self::new(default_web_sites())
    }
}

impl WebSiteCatalog {
    pub fn new(entries: Vec<WebSiteEntry>) -> Self {
        let mut alias_map = HashMap::new();
        let mut dedup_entries = Vec::with_capacity(entries.len());
        let mut seen_keys = HashMap::new();

        for entry in entries {
            if let Some(idx) = seen_keys.get(&entry.key).copied() {
                dedup_entries[idx] = entry.clone();
            } else {
                seen_keys.insert(entry.key.clone(), dedup_entries.len());
                dedup_entries.push(entry.clone());
            }
            alias_map.insert(fold_catalog(&entry.key), entry.clone());
            alias_map.insert(fold_catalog(&entry.name), entry.clone());
            for alias in &entry.aliases {
                let norm = fold_catalog(alias);
                if !norm.is_empty() {
                    alias_map.insert(norm, entry.clone());
                }
            }
        }

        Self {
            entries_list: dedup_entries,
            alias_map,
        }
    }

    pub fn resolve(&self, raw_query: &str) -> Option<&WebSiteEntry> {
        let norm = fold_catalog(raw_query);
        if norm.is_empty() {
            return None;
        }
        let stripped = WEB_PREFIX_RE.replace(&norm, "");
        let key = stripped.trim();
        self.alias_map.get(key)
    }

    pub fn known_aliases(&self) -> HashSet<String> {
        self.alias_map.keys().cloned().collect()
    }

    pub fn entries(&self) -> &[WebSiteEntry] {
        &self.entries_list
    }
}

#[derive(Debug, Default)]
struct CatalogState {
    cache_key: Option<Vec<i128>>,
    apps_order: Vec<String>,
    apps: HashMap<String, DesktopAppEntry>,
    alias_to_key: HashMap<String, String>,
}

/// Combines curated `aplicaciones.toml` with `mtime`-cached `.desktop` auto-discovery.
#[derive(Debug)]
pub struct DynamicDesktopCatalog {
    config_path: Option<PathBuf>,
    desktop_dirs: Vec<PathBuf>,
    enable_desktop_scan: Option<bool>,
    state: Mutex<CatalogState>,
}

impl Default for DynamicDesktopCatalog {
    fn default() -> Self {
        Self::new(None, None, None)
    }
}

impl DynamicDesktopCatalog {
    pub fn new(
        config_path: Option<PathBuf>,
        desktop_dirs: Option<Vec<PathBuf>>,
        enable_desktop_scan: Option<bool>,
    ) -> Self {
        Self {
            config_path,
            desktop_dirs: desktop_dirs.unwrap_or_else(default_desktop_dirs),
            enable_desktop_scan,
            state: Mutex::new(CatalogState::default()),
        }
    }

    pub fn effective_config_path(&self) -> PathBuf {
        if let Some(ref p) = self.config_path {
            return p.clone();
        }
        if let Ok(env_override) = env::var("CARLOS_APPS_CONFIG") {
            if !env_override.is_empty() {
                return PathBuf::from(env_override);
            }
        }
        default_apps_config_path()
    }

    pub fn should_scan_desktop(&self) -> bool {
        if let Some(enabled) = self.enable_desktop_scan {
            return enabled;
        }
        if env::var("CARLOS_DISABLE_DESKTOP_SCAN").as_deref() == Ok("1") {
            return false;
        }
        let has_env_cfg = env::var("CARLOS_APPS_CONFIG")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        if self.config_path.is_some() || has_env_cfg {
            return env::var("CARLOS_FORCE_DESKTOP_SCAN").as_deref() == Ok("1");
        }
        true
    }

    pub fn stat_signature(&self) -> Vec<i128> {
        let mut sig = Vec::new();
        let cfg = self.effective_config_path();
        sig.push(mtime_ns_of(&cfg));
        if self.should_scan_desktop() {
            for d in &self.desktop_dirs {
                sig.push(mtime_ns_of(d));
            }
        } else {
            sig.push(0);
        }
        sig
    }

    fn load_curated(&self, cfg_path: &Path) -> (Vec<String>, HashMap<String, DesktopAppEntry>) {
        let mut order = Vec::new();
        let mut apps = HashMap::new();
        if !cfg_path.is_file() {
            return (order, apps);
        }
        let Ok(content) = fs::read_to_string(cfg_path) else {
            return (order, apps);
        };
        let Ok(raw) = content.parse::<toml::Table>() else {
            return (order, apps);
        };

        let Some(apps_tbl) = raw.get("apps").and_then(|v| v.as_table()) else {
            return (order, apps);
        };

        for (app_key, app_val) in apps_tbl {
            let Some(app_cfg) = app_val.as_table() else {
                continue;
            };
            let cmd = toml_string_vec(app_cfg.get("command"));
            let new_cmd = match app_cfg.get("new_window_command") {
                Some(v) => {
                    let parsed = toml_string_vec(Some(v));
                    if parsed.is_empty() {
                        cmd.clone()
                    } else {
                        parsed
                    }
                }
                None => cmd.clone(),
            };
            let classes = toml_string_vec(app_cfg.get("classes"));
            let mut aliases = toml_string_vec(app_cfg.get("aliases"));
            if aliases.is_empty() {
                aliases.push(app_key.clone());
            }
            let shortcuts = app_cfg
                .get("shortcuts")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("none")
                .to_string();

            order.push(app_key.clone());
            apps.insert(
                app_key.clone(),
                DesktopAppEntry {
                    key: app_key.clone(),
                    name: app_key.clone(),
                    command: cmd,
                    new_window_command: new_cmd,
                    classes,
                    aliases,
                    shortcuts,
                    source: "toml".to_string(),
                },
            );
        }

        (order, apps)
    }

    fn parse_desktop_file(&self, path: &Path) -> Option<DesktopAppEntry> {
        let content = fs::read_to_string(path).ok()?;
        let sec = parse_desktop_entry_section(&content)?;

        if sec.get("Type").map(|s| s.trim()) != Some("Application") {
            return None;
        }
        if sec
            .get("NoDisplay")
            .map(|s| s.trim().eq_ignore_ascii_case("true"))
            == Some(true)
        {
            return None;
        }
        if sec
            .get("Hidden")
            .map(|s| s.trim().eq_ignore_ascii_case("true"))
            == Some(true)
        {
            return None;
        }
        if sec
            .get("Terminal")
            .map(|s| s.trim().eq_ignore_ascii_case("true"))
            == Some(true)
        {
            return None;
        }

        let name = sec
            .get("Name[es]")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| sec.get("Name").map(|s| s.trim()).filter(|s| !s.is_empty()))?
            .to_string();

        let raw_exec = sec.get("Exec").map(|s| s.trim()).unwrap_or("");
        let cmd = clean_exec_command(raw_exec);
        if name.is_empty() || cmd.is_empty() {
            return None;
        }

        let stem = path.file_stem()?.to_str()?;
        let stem_low = stem.to_lowercase();
        if stem_low.contains("urlhandler")
            || stem_low.contains("url-handler")
            || stem_low.contains("geo-handler")
        {
            return None;
        }

        let wm_class = sec
            .get("StartupWMClass")
            .map(|s| s.trim())
            .unwrap_or("")
            .to_string();
        let bin_name = Path::new(&cmd[0])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();

        let stem_tail = stem.rsplit('.').next().unwrap_or(stem);
        let mut key = slugify(stem_tail);
        if key.is_empty() {
            key = slugify(&name);
        }
        if key.is_empty() {
            return None;
        }

        let en_name = sec.get("Name").map(|s| s.trim()).unwrap_or("");
        let key_spaced = key.replace('-', " ");
        let mut aliases: Vec<String> = Vec::new();
        for candidate in [&name[..], en_name, &wm_class, &key_spaced, &bin_name] {
            let norm = fold_catalog(candidate);
            if norm.chars().count() >= 2
                && !RESERVED_ALIAS_STOPWORDS.contains(norm.as_str())
                && !aliases.contains(&norm)
            {
                aliases.push(norm);
            }
        }

        let probe_key = key.replace('-', "");
        let probe_name = fold_catalog(&name).replace(' ', "");
        for probe in [probe_key.as_str(), bin_name.as_str(), probe_name.as_str()] {
            if let Some(extras) = KNOWN_EXTRA_ALIASES.get(probe) {
                for extra in *extras {
                    let norm_extra = fold_catalog(extra);
                    if !norm_extra.is_empty() && !aliases.contains(&norm_extra) {
                        aliases.push(norm_extra);
                    }
                }
            }
        }

        let mut classes: Vec<String> = Vec::new();
        for cls in [wm_class.as_str(), stem, bin_name.as_str(), key.as_str()] {
            let c = cls.trim();
            if !c.is_empty()
                && !classes
                    .iter()
                    .any(|existing| existing.to_lowercase() == c.to_lowercase())
            {
                classes.push(c.to_string());
            }
        }

        Some(DesktopAppEntry {
            key,
            name,
            command: cmd.clone(),
            new_window_command: cmd,
            classes,
            aliases,
            shortcuts: "none".to_string(),
            source: "desktop".to_string(),
        })
    }

    fn refresh_if_needed(&self, state: &mut CatalogState) {
        let sig = self.stat_signature();
        if state.cache_key.as_ref() == Some(&sig) {
            return;
        }

        let cfg_path = self.effective_config_path();
        let (mut order, mut apps) = self.load_curated(&cfg_path);
        let mut alias_map: HashMap<String, String> = HashMap::new();

        for app_key in &order {
            if let Some(entry) = apps.get(app_key) {
                alias_map.insert(fold_catalog(app_key), app_key.clone());
                for alias in &entry.aliases {
                    let norm = fold_catalog(alias);
                    if !norm.is_empty() {
                        alias_map.insert(norm, app_key.clone());
                    }
                }
            }
        }

        let curated_classes: HashSet<String> = apps
            .values()
            .filter(|cur| cur.source == "toml")
            .flat_map(|cur| cur.classes.iter().map(|c| c.to_lowercase()))
            .collect();

        if self.should_scan_desktop() {
            for directory in &self.desktop_dirs {
                if !directory.is_dir() {
                    continue;
                }
                let Ok(read_dir) = fs::read_dir(directory) else {
                    continue;
                };
                let mut files: Vec<PathBuf> = read_dir
                    .filter_map(|e| e.ok().map(|de| de.path()))
                    .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("desktop"))
                    .collect();
                files.sort();

                for df in files {
                    let Some(entry) = self.parse_desktop_file(&df) else {
                        continue;
                    };
                    if apps.contains_key(&entry.key) {
                        continue;
                    }
                    if entry
                        .classes
                        .iter()
                        .take(2)
                        .any(|c| curated_classes.contains(&c.to_lowercase()))
                    {
                        continue;
                    }
                    for alias in &entry.aliases {
                        if !alias.is_empty()
                            && !alias_map.contains_key(alias)
                            && !RESERVED_ALIAS_STOPWORDS.contains(alias.as_str())
                        {
                            alias_map.insert(alias.clone(), entry.key.clone());
                        }
                    }
                    order.push(entry.key.clone());
                    apps.insert(entry.key.clone(), entry);
                }
            }
        }

        state.apps_order = order;
        state.apps = apps;
        state.alias_to_key = alias_map;
        state.cache_key = Some(sig);
    }

    pub fn alias_map(&self) -> HashMap<String, String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh_if_needed(&mut guard);
        guard.alias_to_key.clone()
    }

    pub fn get_app(&self, key_or_alias: &str) -> Option<DesktopAppEntry> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh_if_needed(&mut guard);
        if let Some(entry) = guard.apps.get(key_or_alias) {
            return Some(entry.clone());
        }
        let norm = fold_catalog(key_or_alias);
        let key = guard.alias_to_key.get(&norm)?;
        guard.apps.get(key).cloned()
    }

    pub fn as_config_dict(&self, key_or_alias: &str) -> Option<(String, Map<String, Value>)> {
        let entry = self.get_app(key_or_alias)?;
        let mut map = Map::new();
        map.insert(
            "command".to_string(),
            Value::Array(entry.command.into_iter().map(Value::String).collect()),
        );
        map.insert(
            "new_window_command".to_string(),
            Value::Array(
                entry
                    .new_window_command
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
        );
        map.insert(
            "classes".to_string(),
            Value::Array(entry.classes.into_iter().map(Value::String).collect()),
        );
        map.insert("shortcuts".to_string(), Value::String(entry.shortcuts));
        map.insert(
            "aliases".to_string(),
            Value::Array(entry.aliases.into_iter().map(Value::String).collect()),
        );
        Some((entry.key, map))
    }

    pub fn list_apps(&self) -> Vec<DesktopAppEntry> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        self.refresh_if_needed(&mut guard);
        guard
            .apps_order
            .iter()
            .filter_map(|k| guard.apps.get(k).cloned())
            .collect()
    }
}

fn mtime_ns_of(path: &Path) -> i128 {
    match fs::metadata(path) {
        Ok(meta) => (meta.mtime() as i128) * 1_000_000_000 + (meta.mtime_nsec() as i128),
        Err(_) => -1,
    }
}

fn toml_string_vec(val: Option<&toml::Value>) -> Vec<String> {
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| match item {
            toml::Value::String(s) => Some(s.clone()),
            other => Some(other.to_string()),
        })
        .collect()
}

/// Parse `[Desktop Entry]` section key-value pairs cleanly (case-sensitive keys like `Name[es]`).
fn parse_desktop_entry_section(content: &str) -> Option<HashMap<String, String>> {
    let mut in_desktop_entry = false;
    let mut found = false;
    let mut map = HashMap::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section_name = &line[1..line.len() - 1];
            if section_name == "Desktop Entry" {
                in_desktop_entry = true;
                found = true;
            } else {
                in_desktop_entry = false;
            }
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    if found {
        Some(map)
    } else {
        None
    }
}

static DEFAULT_DESKTOP_CATALOG: LazyLock<DynamicDesktopCatalog> =
    LazyLock::new(DynamicDesktopCatalog::default);
static DEFAULT_WEB_CATALOG: LazyLock<WebSiteCatalog> = LazyLock::new(WebSiteCatalog::default);

pub fn get_desktop_catalog() -> &'static DynamicDesktopCatalog {
    &DEFAULT_DESKTOP_CATALOG
}

pub fn get_web_catalog() -> &'static WebSiteCatalog {
    &DEFAULT_WEB_CATALOG
}
