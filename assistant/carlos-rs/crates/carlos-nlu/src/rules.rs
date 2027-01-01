//! Clasificador determinista de intenciones (Nivel 1, < 0.3 ms).
//!
//! Aplica reglas exactas y patrones rápidos en español para resolver comandos conocidos sin invocar modelos pesados ni consumir tokens.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use crate::catalog::{default_apps_config_path, get_desktop_catalog, get_web_catalog};
use carlos_types::{IntentResult, IntentStep};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use unicode_normalization::UnicodeNormalization;

// ---------------------------------------------------------------------------
// IntentResult / IntentStep construction with Python __post_init__ parity
// ---------------------------------------------------------------------------

pub fn make_intent_result(
    estado: &str,
    pasos: Vec<IntentStep>,
    aclaracion: &str,
) -> IntentResult {
    let mut accion = String::new();
    let mut argumento = String::new();

    if let Some(first) = pasos.first() {
        accion = first.accion.clone();
        if !first.params.is_empty() {
            for key in [
                "target",
                "query",
                "index",
                "workspace",
                "percent",
                "seconds",
                "delta_pct",
                "edge",
                "key",
                "title",
                "prompt",
                "msg",
            ] {
                if let Some(val) = first.params.get(key) {
                    if !val.is_null() {
                        argumento = match val {
                            Value::String(s) => s.clone(),
                            Value::Bool(b) => {
                                if *b {
                                    "True".to_string()
                                } else {
                                    "False".to_string()
                                }
                            }
                            other => other.to_string(),
                        };
                        break;
                    }
                }
            }
        }
    }

    IntentResult {
        estado: estado.to_string(),
        pasos,
        aclaracion: aclaracion.to_string(),
        accion,
        argumento,
    }
}

fn ok_empty(ruta: &str, accion: &str) -> IntentResult {
    make_intent_result(
        "reconocida",
        vec![IntentStep {
            ruta: ruta.to_string(),
            accion: accion.to_string(),
            params: Map::new(),
        }],
        "",
    )
}

fn ok_params(ruta: &str, accion: &str, params_val: Value) -> IntentResult {
    let params = match params_val {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    make_intent_result(
        "reconocida",
        vec![IntentStep {
            ruta: ruta.to_string(),
            accion: accion.to_string(),
            params,
        }],
        "",
    )
}

fn ambiguous(aclaracion: &str) -> IntentResult {
    make_intent_result("ambigua", Vec::new(), aclaracion)
}

fn unknown() -> IntentResult {
    make_intent_result("desconocida", Vec::new(), "")
}

fn cancelled_stop() -> IntentResult {
    make_intent_result(
        "cancelada",
        vec![IntentStep {
            ruta: "control".to_string(),
            accion: "stop".to_string(),
            params: Map::new(),
        }],
        "",
    )
}

// ---------------------------------------------------------------------------
// Text folding & normalization (matching intenciones.py `_fold` and `normalize`)
// ---------------------------------------------------------------------------

static FOLD_PUNCT_SIMPLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[,;:¡!¿?…"'«»()\[\]—–]+"#).expect("valid FOLD_PUNCT_SIMPLE_RE"));

static WAKE_NORMALIZE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:oye[, ]+|hola[, ]+)?carlos(?:[, ]+|$)").expect("valid WAKE_NORMALIZE_RE")
});

static CLEAN_TARGET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:el|la|los|las|un|una|mi|mis)\s+").expect("valid CLEAN_TARGET_RE")
});

/// Fold accents, case, and punctuation, preserving inner dots between ASCII `[a-z0-9]`
/// (e.g. `reuniones.md` stays `reuniones.md`, while `Abresen.` becomes `abresen`).
pub fn fold_intent(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    for ch in text.nfd() {
        if !unicode_normalization::char::is_combining_mark(ch) {
            for lc in ch.to_lowercase() {
                stripped.push(lc);
            }
        }
    }
    let stage1 = FOLD_PUNCT_SIMPLE_RE.replace_all(&stripped, " ");
    let chars: Vec<char> = stage1.chars().collect();
    let mut stage2 = String::with_capacity(stage1.len());
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == '.' {
            let prev_alnum = idx > 0 && chars[idx - 1].is_ascii_alphanumeric();
            let next_alnum = idx + 1 < chars.len() && chars[idx + 1].is_ascii_alphanumeric();
            if prev_alnum && next_alnum {
                stage2.push('.');
            } else {
                stage2.push(' ');
            }
        } else {
            stage2.push(ch);
        }
    }
    let trimmed = stage2.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | '-'));
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Fold accents/case/punctuation and remove leading wake-phrase (used also by `pestanas`).
pub fn normalize(text: &str) -> String {
    let folded = fold_intent(text);
    WAKE_NORMALIZE_RE.replace(&folded, "").trim().to_string()
}

fn clean_target_phrase(phrase: &str) -> String {
    let folded = fold_intent(phrase);
    CLEAN_TARGET_RE.replace(&folded, "").trim().to_string()
}

// ---------------------------------------------------------------------------
// Catalog loading & caching (zero subprocesses, mtime_ns invalidated)
// ---------------------------------------------------------------------------

type CatalogCacheEntry = (Vec<i128>, HashMap<String, String>, HashMap<String, String>);

static CATALOG_CACHE: LazyLock<Mutex<HashMap<PathBuf, CatalogCacheEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const DEFAULT_CATALOG_TOML: &str = r#"
[apps.zen]
aliases = ["zen", "sen", "navegador", "browser", "zen browser"]

[apps.firefox]
aliases = ["firefox", "mozilla"]

[apps.brave]
aliases = ["brave", "brave browser"]

[apps.kitty]
aliases = ["kitty", "terminal", "consola"]

[apps.nemo]
aliases = ["nemo", "archivos", "explorador", "explorador de archivos", "gestor de archivos", "mis archivos"]

[apps.vscode]
aliases = ["vscode", "vs code", "code", "codigo", "editor", "visual studio code"]

[apps.steam]
aliases = ["steam", "juegos"]

[folders]
descargas = "/home/usuario/Descargas"
documentos = "/home/usuario/Documentos"
escritorio = "/home/usuario/Escritorio"
universidad = "/home/usuario/Escritorio/Universidad"
carlos = "/home/usuario/Escritorio/Carlos"

[folder_aliases]
descargas = ["descargas", "mis descargas", "carpeta descargas", "carpeta de descargas"]
documentos = ["documentos", "mis documentos", "carpeta documentos", "carpeta de documentos"]
escritorio = ["escritorio", "mi escritorio", "carpeta escritorio", "carpeta de escritorio", "carpeta del escritorio"]
universidad = ["universidad", "mi universidad", "carpeta universidad", "carpeta de universidad", "carpeta de la universidad"]
carlos = ["carlos", "carpeta carlos", "carpeta de carlos"]
"#;

fn mtime_ns_of(path: &Path) -> i128 {
    match fs::metadata(path) {
        Ok(meta) => (meta.mtime() as i128) * 1_000_000_000 + (meta.mtime_nsec() as i128),
        Err(_) => -1,
    }
}

pub fn load_catalog(config_path: Option<&Path>) -> (HashMap<String, String>, HashMap<String, String>) {
    let default_cfg = default_apps_config_path();
    let cfg_path: PathBuf = match config_path {
        Some(p) => p.to_path_buf(),
        None => match env::var("CARLOS_APPS_CONFIG") {
            Ok(v) if !v.is_empty() => PathBuf::from(v),
            _ => default_cfg.clone(),
        },
    };

    let mtime_ns = mtime_ns_of(&cfg_path);
    let mut sig = vec![mtime_ns];

    let use_desktop = env::var("CARLOS_DISABLE_DESKTOP_SCAN").as_deref() != Ok("1")
        && (cfg_path == default_cfg
            || env::var("CARLOS_FORCE_DESKTOP_SCAN").as_deref() == Ok("1"));

    if use_desktop {
        sig.extend(get_desktop_catalog().stat_signature());
    }

    {
        let cache = CATALOG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_sig, apps, folders)) = cache.get(&cfg_path) {
            if cached_sig == &sig {
                return (apps.clone(), folders.clone());
            }
        }
    }

    let raw_table: toml::Table = if mtime_ns != -1 {
        fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|s| s.parse::<toml::Table>().ok())
            .unwrap_or_else(|| {
                DEFAULT_CATALOG_TOML
                    .parse::<toml::Table>()
                    .expect("valid DEFAULT_CATALOG_TOML")
            })
    } else {
        DEFAULT_CATALOG_TOML
            .parse::<toml::Table>()
            .expect("valid DEFAULT_CATALOG_TOML")
    };

    let mut app_map: HashMap<String, String> = HashMap::new();
    if let Some(apps_tbl) = raw_table.get("apps").and_then(|v| v.as_table()) {
        for (app_key, app_val) in apps_tbl {
            let key_norm = fold_intent(app_key);
            app_map.insert(key_norm, app_key.clone());
            if let Some(aliases) = app_val
                .as_table()
                .and_then(|t| t.get("aliases"))
                .and_then(|v| v.as_array())
            {
                for alias_val in aliases {
                    if let Some(alias_str) = alias_val.as_str() {
                        let alias_norm = fold_intent(alias_str);
                        if !alias_norm.is_empty() {
                            app_map.insert(alias_norm.clone(), app_key.clone());
                            let stripped_alias = clean_target_phrase(&alias_norm);
                            if !stripped_alias.is_empty() && !app_map.contains_key(&stripped_alias)
                            {
                                app_map.insert(stripped_alias, app_key.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut folder_map: HashMap<String, String> = HashMap::new();
    if let Some(folders_tbl) = raw_table.get("folders").and_then(|v| v.as_table()) {
        for folder_key in folders_tbl.keys() {
            let fnorm = fold_intent(folder_key);
            folder_map.insert(fnorm.clone(), folder_key.clone());
            folder_map.insert(format!("carpeta {fnorm}"), folder_key.clone());
            folder_map.insert(format!("carpeta de {fnorm}"), folder_key.clone());
            folder_map.insert(format!("carpeta del {fnorm}"), folder_key.clone());
            folder_map.insert(format!("carpeta de la {fnorm}"), folder_key.clone());
        }
    }

    if let Some(fa_tbl) = raw_table.get("folder_aliases").and_then(|v| v.as_table()) {
        for (k, val) in fa_tbl {
            if let Some(arr) = val.as_array() {
                for alias_val in arr {
                    if let Some(alias_str) = alias_val.as_str() {
                        let anorm = fold_intent(alias_str);
                        if !anorm.is_empty() {
                            folder_map.insert(anorm.clone(), k.clone());
                            let stripped_a = clean_target_phrase(&anorm);
                            if !stripped_a.is_empty() && !folder_map.contains_key(&stripped_a) {
                                folder_map.insert(stripped_a, k.clone());
                            }
                        }
                    }
                }
            } else if let Some(s) = val.as_str() {
                let anorm = fold_intent(k);
                if !anorm.is_empty() {
                    folder_map.insert(anorm, s.to_string());
                }
            }
        }
    }

    if use_desktop {
        for (alias_norm, app_key) in get_desktop_catalog().alias_map() {
            if !alias_norm.is_empty() && !app_map.contains_key(&alias_norm) {
                app_map.insert(alias_norm, app_key);
            }
        }
    }

    {
        let mut cache = CATALOG_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(cfg_path, (sig, app_map.clone(), folder_map.clone()));
    }

    (app_map, folder_map)
}

// ---------------------------------------------------------------------------
// Spanish numbers (0..999) & durations
// ---------------------------------------------------------------------------

static SIMPLE_NUMBERS: LazyLock<HashMap<&'static str, i32>> = LazyLock::new(|| {
    HashMap::from([
        ("cero", 0),
        ("un", 1),
        ("uno", 1),
        ("una", 1),
        ("dos", 2),
        ("tres", 3),
        ("cuatro", 4),
        ("cinco", 5),
        ("seis", 6),
        ("siete", 7),
        ("ocho", 8),
        ("nueve", 9),
        ("diez", 10),
        ("once", 11),
        ("doce", 12),
        ("trece", 13),
        ("catorce", 14),
        ("quince", 15),
        ("dieciseis", 16),
        ("diecisiete", 17),
        ("dieciocho", 18),
        ("diecinueve", 19),
        ("veinte", 20),
        ("veintiun", 21),
        ("veintiuno", 21),
        ("veintiuna", 21),
        ("veintidos", 22),
        ("veintitres", 23),
        ("veinticuatro", 24),
        ("veinticinco", 25),
        ("veintiseis", 26),
        ("veintisiete", 27),
        ("veintiocho", 28),
        ("veintinueve", 29),
        ("treinta", 30),
        ("cuarenta", 40),
        ("cincuenta", 50),
        ("sesenta", 60),
        ("setenta", 70),
        ("ochenta", 80),
        ("noventa", 90),
        ("cien", 100),
        ("ciento", 100),
        ("doscientos", 200),
        ("doscientas", 200),
        ("trescientos", 300),
        ("trescientas", 300),
        ("cuatrocientos", 400),
        ("cuatrocientas", 400),
        ("quinientos", 500),
        ("quinientas", 500),
        ("seiscientos", 600),
        ("seiscientas", 600),
        ("setecientos", 700),
        ("setecientas", 700),
        ("ochocientos", 800),
        ("ochocientas", 800),
        ("novecientos", 900),
        ("novecientas", 900),
    ])
});

static HUNDREDS: LazyLock<HashMap<&'static str, i32>> = LazyLock::new(|| {
    HashMap::from([
        ("ciento", 100),
        ("doscientos", 200),
        ("doscientas", 200),
        ("trescientos", 300),
        ("trescientas", 300),
        ("cuatrocientos", 400),
        ("cuatrocientas", 400),
        ("quinientos", 500),
        ("quinientas", 500),
        ("seiscientos", 600),
        ("seiscientas", 600),
        ("setecientos", 700),
        ("setecientas", 700),
        ("ochocientos", 800),
        ("ochocientas", 800),
        ("novecientos", 900),
        ("novecientas", 900),
    ])
});

static ORDINALS: LazyLock<HashMap<&'static str, i32>> = LazyLock::new(|| {
    HashMap::from([
        ("primer", 1),
        ("primero", 1),
        ("primera", 1),
        ("segundo", 2),
        ("segunda", 2),
        ("tercer", 3),
        ("tercero", 3),
        ("tercera", 3),
        ("cuarto", 4),
        ("cuarta", 4),
        ("quinto", 5),
        ("quinta", 5),
        ("sexto", 6),
        ("sexta", 6),
        ("septimo", 7),
        ("septima", 7),
        ("octavo", 8),
        ("octava", 8),
        ("noveno", 9),
        ("novena", 9),
        ("decimo", 10),
        ("decima", 10),
        ("undecimo", 11),
        ("undecima", 11),
        ("duodecimo", 12),
        ("duodecima", 12),
    ])
});

static TENS: LazyLock<HashMap<&'static str, i32>> = LazyLock::new(|| {
    HashMap::from([
        ("veinte", 20),
        ("treinta", 30),
        ("cuarenta", 40),
        ("cincuenta", 50),
        ("sesenta", 60),
        ("setenta", 70),
        ("ochenta", 80),
        ("noventa", 90),
    ])
});

static UNITS_1_9: LazyLock<HashMap<&'static str, i32>> = LazyLock::new(|| {
    HashMap::from([
        ("un", 1),
        ("uno", 1),
        ("una", 1),
        ("dos", 2),
        ("tres", 3),
        ("cuatro", 4),
        ("cinco", 5),
        ("seis", 6),
        ("siete", 7),
        ("ocho", 8),
        ("nueve", 9),
    ])
});

pub fn parse_spanish_int(raw: &str, allow_ordinals: bool) -> Option<i32> {
    let s = fold_intent(raw);
    if s.is_empty() {
        return None;
    }
    if s.is_ascii() && s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse::<i32>().ok();
    }
    if let Some(&v) = SIMPLE_NUMBERS.get(s.as_str()) {
        return Some(v);
    }
    if allow_ordinals {
        if let Some(&v) = ORDINALS.get(s.as_str()) {
            return Some(v);
        }
    }
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() == 3 && parts[1] == "y" {
        if let (Some(&t), Some(&u)) = (TENS.get(parts[0]), UNITS_1_9.get(parts[2])) {
            return Some(t + u);
        }
    }
    if parts.len() >= 2 {
        if let Some(&h) = HUNDREDS.get(parts[0]) {
            let rem = parse_spanish_int(&parts[1..].join(" "), false)?;
            if (1..=99).contains(&rem) {
                return Some(h + rem);
            }
        }
    }
    None
}

static DUR_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:en|por|durante|dentro de)\s+").expect("valid DUR_PREFIX_RE"));
static DUR_HM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)\s+horas?\s+y\s+media$").expect("valid DUR_HM_RE"));
static DUR_HC_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)\s+horas?\s+y\s+cuarto$").expect("valid DUR_HC_RE"));
static DUR_BOTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+?)\s+horas?\s+(?:y\s+|con\s+)?(.+?)\s+minutos?$").expect("valid DUR_BOTH_RE")
});
static DUR_H_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)\s+horas?$").expect("valid DUR_H_RE"));
static DUR_M_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?)\s+(?:minutos?|min)$").expect("valid DUR_M_RE"));

pub fn parse_duration_minutes(raw: &str) -> Option<i32> {
    let folded = fold_intent(raw);
    let s = DUR_PREFIX_RE.replace(&folded, "");
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    match s {
        "media hora" | "1/2 hora" => return Some(30),
        "un cuarto de hora" | "cuarto de hora" | "1/4 de hora" => return Some(15),
        "tres cuartos de hora" => return Some(45),
        "hora y media" | "una hora y media" | "1 hora y media" => return Some(90),
        "hora y cuarto" | "una hora y cuarto" | "1 hora y cuarto" => return Some(75),
        _ => {}
    }

    if let Some(caps) = DUR_HM_RE.captures(s) {
        if let Some(h) = parse_spanish_int(&caps[1], false) {
            if h >= 1 {
                return Some(h * 60 + 30);
            }
        }
    }
    if let Some(caps) = DUR_HC_RE.captures(s) {
        if let Some(h) = parse_spanish_int(&caps[1], false) {
            if h >= 1 {
                return Some(h * 60 + 15);
            }
        }
    }
    if let Some(caps) = DUR_BOTH_RE.captures(s) {
        if let (Some(h), Some(mins)) = (
            parse_spanish_int(&caps[1], false),
            parse_spanish_int(&caps[2], false),
        ) {
            if h >= 0 && mins >= 0 {
                let total = h * 60 + mins;
                return if total > 0 { Some(total) } else { None };
            }
        }
    }
    if let Some(caps) = DUR_H_RE.captures(s) {
        if let Some(h) = parse_spanish_int(&caps[1], false) {
            if h >= 1 {
                return Some(h * 60);
            }
        }
    }
    if let Some(caps) = DUR_M_RE.captures(s) {
        if let Some(mins) = parse_spanish_int(&caps[1], false) {
            if mins >= 1 {
                return Some(mins);
            }
        }
    }

    None
}

// ---------------------------------------------------------------------------
// Linguistic normalization, phonetic corrections & polite imperatives
// ---------------------------------------------------------------------------

static PHONETIC_FIXES_DISPLAY: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        (
            Regex::new(r"(?i)\b(?:abresen|abresendo|abrecen|abracen)\b").expect("valid regex"),
            "abre zen",
        ),
        (
            Regex::new(r"(?i)\babre\s+sen\b").expect("valid regex"),
            "abre zen",
        ),
        (
            Regex::new(r"(?i)\benfocasen\b").expect("valid regex"),
            "enfoca zen",
        ),
        (
            Regex::new(r"(?i)\benfoca\s+sen\b").expect("valid regex"),
            "enfoca zen",
        ),
        (
            Regex::new(r"(?i)\bmontos\s+extracurriculares\b").expect("valid regex"),
            "créditos extracurriculares",
        ),
    ]
});

static SELF_CANCEL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[\s,.;:…—-]+)(?:(?:no\s+)?mejor\s+no|espera(?:\s+mejor)?\s+no|olvidalo|(?:no\s+)?mejor\s+cancela(?:lo)?|cancela\s+eso)(?:\s+(?:por\s+favor|porfa|carlos))*$",
    )
    .expect("valid SELF_CANCEL_RE")
});

static LEADING_WRAPPER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:oye\s+carlos|hola\s+carlos|buenas\s+carlos|disculpa\s+carlos|carlos|eh+|em+|este+|oye|mira|a\s+ver|disculpa|por\s+favor|porfa)(?:[\s,.:;¡!¿?…—-]+|$)",
    )
    .expect("valid LEADING_WRAPPER_RE")
});

static TRAILING_COURTESY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:[\s,]+(?:por\s+favor|porfa|gracias))+$")
        .expect("valid TRAILING_COURTESY_RE")
});

static TAIL_CARLOS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:,\s*|\s+)carlos$").expect("valid TAIL_CARLOS_RE"));

static POLITE_MODAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:me\s+)?(?:puedes|podrias|quieres|me\s+haces\s+el\s+favor\s+de)\s+([a-z]+)(?:\s+(.*))?$",
    )
    .expect("valid POLITE_MODAL_RE")
});

static INFINITIVE_TO_IMPERATIVE: LazyLock<HashMap<&'static str, &'static str>> =
    LazyLock::new(|| {
        HashMap::from([
            ("abrir", "abre"),
            ("abrirme", "abre"),
            ("cerrar", "cierra"),
            ("cerrarme", "cierra"),
            ("enfocar", "enfoca"),
            ("enfocarme", "enfoca"),
            ("pasar", "pasa"),
            ("pasarme", "pasame"),
            ("cambiar", "cambia"),
            ("cambiarme", "cambia"),
            ("ir", "ve"),
            ("llevar", "lleva"),
            ("llevarme", "llevame"),
            ("volver", "vuelve"),
            ("regresar", "regresa"),
            ("activar", "activa"),
            ("desactivar", "desactiva"),
            ("apagar", "apaga"),
            ("subir", "sube"),
            ("subirle", "sube"),
            ("bajar", "baja"),
            ("bajarle", "baja"),
            ("aumentar", "aumenta"),
            ("reducir", "reduce"),
            ("poner", "pon"),
            ("ponerme", "pon"),
            ("ajustar", "ajusta"),
            ("silenciar", "silencia"),
            ("mutear", "mutea"),
            ("quitar", "quita"),
            ("pausar", "pausa"),
            ("reanudar", "reanuda"),
            ("continuar", "continua"),
            ("reproducir", "reproduce"),
            ("adelantar", "adelanta"),
            ("avanzar", "avanza"),
            ("retroceder", "retrocede"),
            ("atrasar", "atrasa"),
            ("recargar", "recarga"),
            ("actualizar", "actualiza"),
            ("refrescar", "refresca"),
            ("buscar", "busca"),
            ("acercar", "acerca"),
            ("alejar", "aleja"),
            ("restablecer", "restablece"),
            ("reabrir", "reabre"),
            ("recuperar", "recupera"),
            ("mover", "mueve"),
            ("enviar", "envia"),
            ("mandar", "manda"),
            ("hacer", "haz"),
            ("presionar", "presiona"),
            ("pulsar", "pulsa"),
            ("desplazar", "desplazate"),
            ("desplazarte", "desplazate"),
            ("recordar", "recuerda"),
            ("recordarme", "recuerdame"),
            ("avisar", "avisa"),
            ("avisarme", "avisame"),
            ("posponer", "pospon"),
            ("posponerlo", "posponlo"),
            ("aplazar", "aplaza"),
            ("aplazarlo", "aplazalo"),
            ("completar", "completa"),
            ("marcar", "marca"),
            ("listar", "lista"),
            ("mostrar", "muestrame"),
            ("mostrarme", "muestrame"),
            ("decir", "dime"),
            ("decirme", "dime"),
            ("repetir", "repite"),
            ("repetirme", "repite"),
            ("olvidar", "olvida"),
            ("borrar", "borra"),
            ("dejar", "deja"),
            ("terminar", "termina"),
        ])
    });

fn apply_phonetics(text: &str) -> String {
    let mut out = text.to_string();
    for (pattern, repl) in PHONETIC_FIXES_DISPLAY.iter() {
        out = pattern.replace_all(&out, *repl).into_owned();
    }
    out
}

fn is_wrapper_trim_char(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\r' | '\n' | '¿' | '?' | '¡' | '!' | '.' | ',' | ';' | ':' | '…' | '"' | '\'' | '«' | '»'
    )
}

fn is_wrapper_trim_dash_char(c: char) -> bool {
    is_wrapper_trim_char(c) || matches!(c, '—' | '-')
}

fn split_keep_whitespace(s: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut last = 0;
    let mut last_ws: Option<bool> = None;

    for (idx, ch) in s.char_indices() {
        let is_ws = ch.is_whitespace();
        match last_ws {
            None => last_ws = Some(is_ws),
            Some(prev_ws) if prev_ws != is_ws => {
                result.push(&s[last..idx]);
                last = idx;
                last_ws = Some(is_ws);
            }
            _ => {}
        }
    }
    if last < s.len() {
        result.push(&s[last..]);
    }
    result
}

fn strip_wrappers_preserve_case(text: &str) -> String {
    let mut s = text.trim_matches(is_wrapper_trim_char).to_string();
    while !s.is_empty() {
        let folded_s = fold_intent(&s);
        let Some(m) = LEADING_WRAPPER_RE.find(&folded_s) else {
            break;
        };
        let prefix_words = folded_s[..m.end()].split_whitespace().count();
        let tokens = split_keep_whitespace(&s);
        let mut word_count = 0usize;
        let mut cut_idx = 0usize;
        for tok in tokens {
            cut_idx += tok.len();
            if !tok.trim_matches(is_wrapper_trim_dash_char).is_empty() {
                word_count += 1;
                if word_count >= prefix_words {
                    break;
                }
            }
        }
        let rest = s[cut_idx..].trim_start_matches(is_wrapper_trim_dash_char);
        if rest.is_empty() {
            return String::new();
        }
        s = rest.to_string();
    }

    s = TRAILING_COURTESY_RE
        .replace(&s, "")
        .trim_matches(is_wrapper_trim_char)
        .to_string();

    let folded_s = fold_intent(&s);
    if let Some(m_tail) = TAIL_CARLOS_RE.find(&folded_s) {
        let before: Vec<&str> = folded_s[..m_tail.start()].split_whitespace().collect();
        if let Some(&last_word) = before.last() {
            if !matches!(last_word, "de" | "carpeta" | "a" | "soy" | "llamo") {
                s = TAIL_CARLOS_RE
                    .replace(&s, "")
                    .trim_matches(is_wrapper_trim_char)
                    .to_string();
            }
        }
    }
    s
}

fn convert_polite_modal(folded: &str) -> String {
    let Some(caps) = POLITE_MODAL_RE.captures(folded) else {
        return folded.to_string();
    };
    let inf_verb = &caps[1];
    let rest = caps.get(2).map(|m| m.as_str()).unwrap_or("");
    let Some(&imp) = INFINITIVE_TO_IMPERATIVE.get(inf_verb) else {
        return folded.to_string();
    };
    format!("{imp} {rest}").trim().to_string()
}

// ---------------------------------------------------------------------------
// Domain sets & regexes for the 10 families
// ---------------------------------------------------------------------------

static KNOWN_SITES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "gmail",
        "youtube",
        "classroom",
        "aula",
        "aula virtual",
        "whatsapp",
        "github",
        "gitlab",
        "chatgpt",
        "claude",
        "drive",
        "google drive",
        "calendar",
        "google calendar",
        "docs",
        "google docs",
        "meet",
        "google meet",
        "spotify",
        "netflix",
        "reddit",
        "wikipedia",
        "overleaf",
        "notion",
        "figma",
        "moodle",
        "canvas",
    ])
});

static TAB_CONTENT_ESCALATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:donde\s+(?:estaba|estuve|venia|hablaba|hablan|dice|decia|leia|lei)|en\s+(?:que|cual)\s+pestana\s+(?:estaba|hablan|dice|hay|aparece)|pestana\s+que\s+(?:habla|trata|dice|tiene|menciona)|busca\s+en\s+(?:que|cual)\s+pestana)\b",
    )
    .expect("valid TAB_CONTENT_ESCALATION_RE")
});

static COMPOUND_TAIL_GUARD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\s+(?:y\s+luego|y\s+despues|y)\s+(?:explic\w*|dime\b|resum\w*|lee\b|busca\b|analiz\w*|cuent\w*|traduc\w*|escrib\w*|redact\w*|ayud\w*|revis\w*|que\s+|como\s+|por\s+que\s+|cual\s+)",
    )
    .expect("valid COMPOUND_TAIL_GUARD_RE")
});

static INFO_QUESTION_BLOCKER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:como\s+|por\s+que\s+|para\s+que\s+|que\s+(?:pasa|pasaria|ocurre|sucede)\s+si\b|que\s+(?:significa|quiere\s+decir|hace|es|son|diferencia)\b|si\s+(?:cierro|abro|apago|presiono|muevo|borro|quito|pauso|cambio)\b|donde\s+|cuando\s+|deberia\s+|conviene\s+|es\s+seguro\s+|se\s+puede\s+)",
    )
    .expect("valid INFO_QUESTION_BLOCKER_RE")
});

static UNI_NEGATIVE_CLAUSE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:no|sin)\s+(?:quiero\s+que\s+|hace\s+falta\s+(?:que\s+)?|necesito\s+que\s+)?(?:revis\w*|consult\w*|busc\w*|abr\w*|le\w*|entr\w*|acced\w*|mir\w*)\s+(?:mi\s+|el\s+|la\s+|los\s+|las\s+|a\s+|en\s+)*(?:gmail|g\s*mail|correo\w*|bandeja|email|e-mail|classroom|class\s*room|tareas\s+de\s+la\s+universidad)(?:\s+universitari\w*|\s+de\s+la\s+universidad)?$",
    )
    .expect("valid UNI_NEGATIVE_CLAUSE_RE")
});

static UNI_DETAIL_GUARD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:detalle\w*|detallad\w*|tod[oa]s|resum\w*|explic\w*|curso\s+de|solo\s+de|de\s+parte\s+de|remitente|asunto|prioridad|anota\w*|guarda\w*|descarga\w*|ayer|semana|mes|desde|recibidos|ultimos|manana|version|y\s+que|y\s+dime|y\s+cual|y\s+tambien)\b",
    )
    .expect("valid UNI_DETAIL_GUARD_RE")
});

static COMPOUND_LOCAL_ACTIONS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "app_open",
        "app_focus",
        "folder_open",
        "tab_next",
        "tab_previous",
        "tab_first",
        "tab_last",
        "tab_new",
        "tab_reopen",
        "tab_index",
        "tab_name",
        "window_next",
        "window_fullscreen",
        "workspace_goto",
        "workspace_prev",
        "window_move_ws",
        "media_pause",
        "media_play",
        "media_toggle",
        "volume_mute",
        "volume_step",
        "volume_set",
        "brightness_step",
        "brightness_set",
    ])
});

static OPEN_PROMPT_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:explic\w*|dime\b|cuent\w*|resum\w*|lee\b|leeme\b|revis\w*|analiz\w*|busc\w*|ayud\w*|traduc\w*|escrib\w*|redact\w*|compar\w*|corrige\w*|interpreta\w*|que\b|como\b|por\s+que\b|cual\b|cuales\b|cuanto\w*\b|quien\b|donde\b|cuando\b|haz\s+un\b|arma\s+un\b|genera\b|crea\s+un\b|dame\b|muestrame\s+(?:que|como|el\s+resumen))",
    )
    .expect("valid OPEN_PROMPT_START_RE")
});

// ---------------------------------------------------------------------------
// Family matchers
// ---------------------------------------------------------------------------

fn match_control(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "para"
            | "callate"
            | "ya callate"
            | "deja de hablar"
            | "cancela"
            | "cancelar"
            | "detente"
            | "alto"
            | "basta"
            | "silencio"
            | "silencio carlos"
    ) {
        return Some(cancelled_stop());
    }

    if matches!(
        folded,
        "repite"
            | "repite eso"
            | "repiteme eso"
            | "repitelo"
            | "repite la ultima respuesta"
            | "repite tu ultima respuesta"
            | "repite lo ultimo"
            | "repiteme lo ultimo"
            | "repite lo que dijiste"
            | "vuelve a decir eso"
            | "vuelve a repetir"
            | "dilo de nuevo"
    ) {
        return Some(ok_empty("control", "repeat_last"));
    }

    if matches!(
        folded,
        "apaga la escucha"
            | "desactiva la escucha"
            | "deja de escuchar"
            | "deja de escucharme"
            | "apaga el modo escucha"
            | "desactiva el modo escucha"
            | "apaga manos libres"
            | "desactiva manos libres"
    ) {
        return Some(ok_empty("control", "listen_off"));
    }

    if matches!(
        folded,
        "me escuchas"
            | "estas escuchando"
            | "me estas escuchando"
            | "hola me escuchas"
            | "alo me escuchas"
            | "sigues escuchando"
            | "me oyes"
    ) {
        return Some(ok_empty("control", "listen_status"));
    }

    if matches!(
        folded,
        "quien eres"
            | "como te llamas"
            | "cual es tu nombre"
            | "dime quien eres"
            | "presentate"
    ) {
        return Some(ok_empty("control", "identity"));
    }

    if matches!(
        folded,
        "olvida la conversacion"
            | "olvida nuestra conversacion"
            | "olvida la memoria reciente"
            | "borra la memoria breve"
            | "borra la memoria reciente"
            | "limpia la memoria reciente"
            | "limpia la memoria breve"
    ) {
        return Some(ok_empty("control", "forget_memory"));
    }

    None
}

static MIC_GUARD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:silencia|mutea|desmutea|activa|desactiva|apaga|enciende|prende|quita\s+el\s+(?:silencio|mute)\s+(?:de|del)|pon\s+en\s+silencio)\s+(?:el\s+|mi\s+)?(?:microfono|micro|entrada\s+de\s+audio)$",
    )
    .expect("valid MIC_GUARD_RE")
});

static NEGATION_START_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:no|sin|nunca|jamas)\b").expect("valid NEGATION_START_RE"));

static NEGATION_CLAUSE_SPLIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[,;]+|\s+(?:pero|sino|en\s+cambio)\s+")
        .expect("valid NEGATION_CLAUSE_SPLIT_RE")
});

fn match_negations_and_mic_guard(raw_cleaned: &str, folded: &str) -> Option<IntentResult> {
    if MIC_GUARD_RE.is_match(folded) {
        return Some(ok_params(
            "control",
            "no_action",
            json!({ "msg": "El silencio del micrófono lo controlas directamente tú." }),
        ));
    }

    if matches!(
        folded,
        "no cierres"
            | "no cierres eso"
            | "no cierres esto"
            | "no cierres nada"
            | "no cierres la pestana"
            | "no cierres esta pestana"
            | "no cierres la pestana actual"
            | "no me cierres la pestana"
            | "no cierres la ventana"
            | "no cierres esta ventana"
            | "no cierres la ventana actual"
            | "no hagas nada"
            | "no toques nada"
            | "no abras nada"
            | "no muevas nada"
    ) {
        return Some(ok_params(
            "control",
            "no_action",
            json!({ "msg": "De acuerdo." }),
        ));
    }

    if folded.starts_with("no me interrumpas") {
        return None;
    }

    if UNI_NEGATIVE_CLAUSE_RE.is_match(folded) {
        return Some(ok_params(
            "control",
            "no_action",
            json!({ "msg": "De acuerdo. Dime qué información quieres que revise." }),
        ));
    }

    if NEGATION_START_RE.is_match(folded) {
        let clauses: Vec<&str> = NEGATION_CLAUSE_SPLIT_RE
            .split(raw_cleaned)
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .collect();
        if clauses.len() == 2 && UNI_NEGATIVE_CLAUSE_RE.is_match(&fold_intent(clauses[0])) {
            let second_folded = fold_intent(clauses[1]);
            if let Some(local_m) = match_meetings_and_uni_fast(&second_folded) {
                return Some(local_m);
            }
        }
        return Some(unknown());
    }

    None
}

static MAIL_OR_CLS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:gmail|g\s*mail|correo\w*|bandeja|email|classroom|class\s*room)\b")
        .expect("valid MAIL_OR_CLS_RE")
});
static MEETINGS_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:reunion|reuniones|charlas?|eventos?|extracurricular\w*)\b")
        .expect("valid MEETINGS_WORD_RE")
});
static MEETINGS_LOCAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:tengo\s+(?:anotad|guardad|registrad)|ya\s+(?:anot|guard|registr)|reuniones\s+md|reuniones\.md|mis\s+notas|mis\s+recuerdos|en\s+(?:el|mi)\s+archivo|reuniones\s+(?:anotad|guardad|registrad|locales))",
    )
    .expect("valid MEETINGS_LOCAL_RE")
});

static UNI_COUNT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:cuantos|numero|cantidad)\b").expect("valid UNI_COUNT_RE"));
static UNI_UNREAD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:sin\s+leer|no\s+leidos|no\s+he\s+leido)\b").expect("valid UNI_UNREAD_RE")
});
static UNI_MAIL_NOUN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:correos?|mensajes?|gmail|bandeja|emails?)\b").expect("valid UNI_MAIL_NOUN_RE")
});
static UNI_DE_WORD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bde\s+(\w+)").expect("valid UNI_DE_WORD_RE"));

static UNI_CLS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:classroom|class\s*room|cursos?|universidad)\b").expect("valid UNI_CLS_RE")
});
static UNI_HOY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:hoy|para\s+hoy)\b").expect("valid UNI_HOY_RE"));
static UNI_DUE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:vence\w*|entrega\w*|tareas?|pendientes?)\b").expect("valid UNI_DUE_RE")
});
static UNI_CONN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:conectad\w*|conexion|tienes\s+acceso|acceso\s+a|estado\s+de)\b")
        .expect("valid UNI_CONN_RE")
});
static UNI_STATUS_EXCLUDE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:cuant\w*|revis\w*|busc\w*|tareas?|sin\s+leer|no\s+leidos)\b")
        .expect("valid UNI_STATUS_EXCLUDE_RE")
});
static UNI_GMAIL_OR_CLS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:gmail|g\s*mail|correo\w*|classroom|class\s*room)\b")
        .expect("valid UNI_GMAIL_OR_CLS_RE")
});

fn has_disallowed_de_qualifier(folded: &str) -> bool {
    // Equivalent to Python `re.search(r"\bde\s+(?!correo|correos|mensajes|gmail)\w+", folded)`
    for caps in UNI_DE_WORD_RE.captures_iter(folded) {
        let w = &caps[1];
        if !w.starts_with("correo") && !w.starts_with("mensajes") && !w.starts_with("gmail") {
            return true;
        }
    }
    false
}

fn match_meetings_and_uni_fast(folded: &str) -> Option<IntentResult> {
    let has_mail_or_cls = MAIL_OR_CLS_RE.is_match(folded);
    if !has_mail_or_cls && MEETINGS_WORD_RE.is_match(folded) {
        if MEETINGS_LOCAL_RE.is_match(folded) || folded.contains("reuniones.md") {
            return Some(ok_empty("local", "meetings_local"));
        }
    }

    if UNI_DETAIL_GUARD_RE.is_match(folded) {
        return None;
    }

    if UNI_COUNT_RE.is_match(folded)
        && UNI_UNREAD_RE.is_match(folded)
        && UNI_MAIL_NOUN_RE.is_match(folded)
        && !has_disallowed_de_qualifier(folded)
    {
        return Some(ok_empty("universidad_fast", "uni_unread"));
    }

    if UNI_CLS_RE.is_match(folded) && UNI_HOY_RE.is_match(folded) && UNI_DUE_RE.is_match(folded) {
        return Some(ok_empty("universidad_fast", "uni_today"));
    }

    if UNI_GMAIL_OR_CLS_RE.is_match(folded)
        && UNI_CONN_RE.is_match(folded)
        && !UNI_STATUS_EXCLUDE_RE.is_match(folded)
    {
        return Some(ok_empty("universidad_fast", "uni_status"));
    }

    None
}

fn match_status_queries(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "en que escritorio estoy"
            | "cual escritorio es este"
            | "que escritorio es este"
            | "en cual escritorio estoy"
            | "dime en que escritorio estoy"
            | "escritorio actual"
    ) {
        return Some(ok_empty("local", "workspace_query"));
    }

    if matches!(
        folded,
        "que hora es"
            | "que hora son"
            | "que hora tienes"
            | "dime la hora"
            | "me dices la hora"
            | "dime que hora es"
            | "hora actual"
    ) {
        return Some(ok_empty("local", "time_now"));
    }

    if matches!(
        folded,
        "que fecha es"
            | "que fecha es hoy"
            | "que dia es hoy"
            | "dime la fecha"
            | "dime que fecha es"
            | "dime que dia es hoy"
            | "en que fecha estamos"
            | "a que estamos hoy"
            | "fecha de hoy"
            | "fecha actual"
    ) {
        return Some(ok_empty("local", "date_now"));
    }

    if matches!(
        folded,
        "cuanta bateria queda"
            | "cuanta bateria tengo"
            | "cuanta bateria le queda"
            | "cuanta bateria tiene la laptop"
            | "nivel de bateria"
            | "como va la bateria"
            | "estado de la bateria"
            | "porcentaje de bateria"
            | "dime la bateria"
            | "en cuanto esta la bateria"
    ) {
        return Some(ok_empty("local", "battery_status"));
    }

    if matches!(
        folded,
        "lista mis recordatorios"
            | "listar recordatorios"
            | "listar mis recordatorios"
            | "que recordatorios activos tengo"
            | "que recordatorios tengo"
            | "cuales son mis recordatorios"
            | "muestrame mis recordatorios"
            | "dime mis recordatorios"
            | "recordatorios activos"
            | "mis recordatorios activos"
    ) {
        return Some(ok_empty("local", "reminder_list"));
    }

    None
}

static TAB_AFTER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:ve|pasame|pasa|cambia|activa|llevame)\s+a\s+la\s+|abre\s+la\s+)?pestana\s+(?:numero\s+)?(.+)$",
    )
    .expect("valid TAB_AFTER_RE")
});
static TAB_BEFORE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:ve|pasame|pasa|cambia|activa|llevame)\s+a\s+la\s+|abre\s+la\s+)?([a-z0-9]+)\s+pestana$",
    )
    .expect("valid TAB_BEFORE_RE")
});

fn match_tabs_positional(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "siguiente pestana"
            | "pestana siguiente"
            | "pasame a la siguiente pestana"
            | "pasa a la siguiente pestana"
            | "cambia a la siguiente pestana"
            | "ve a la siguiente pestana"
            | "llevame a la siguiente pestana"
            | "avanza de pestana"
            | "avanza una pestana"
            | "ve a otra pagina"
            | "otra pagina"
            | "siguiente pagina"
            | "pagina siguiente"
            | "cambia de pagina"
            | "cambiar de pagina"
            | "pasame a la otra pagina"
            | "pasa a la otra pagina"
            | "pasame a la siguiente pagina"
            | "ve a la siguiente pagina"
            | "cambia a la siguiente pagina"
    ) {
        return Some(ok_empty("local", "tab_next"));
    }

    if matches!(
        folded,
        "pestana anterior"
            | "anterior pestana"
            | "pasame a la pestana anterior"
            | "pasa a la pestana anterior"
            | "cambia a la pestana anterior"
            | "ve a la pestana anterior"
            | "regresa a la pestana anterior"
            | "vuelve a la pestana anterior"
            | "regresa a la anterior"
            | "vuelve a la anterior"
            | "retrocede de pestana"
            | "retrocede una pestana"
            | "pagina anterior"
            | "anterior pagina"
            | "ve a la pagina anterior"
            | "vuelve a la pagina anterior"
            | "regresa a la pagina anterior"
            | "pasame a la pagina anterior"
    ) {
        return Some(ok_empty("local", "tab_previous"));
    }

    if matches!(
        folded,
        "primera pestana"
            | "ve a la primera pestana"
            | "pasame a la primera pestana"
            | "pasa a la primera pestana"
            | "cambia a la primera pestana"
            | "activa la primera pestana"
            | "abre la primera pestana"
    ) {
        return Some(ok_empty("local", "tab_first"));
    }

    if matches!(
        folded,
        "ultima pestana"
            | "ve a la ultima pestana"
            | "pasame a la ultima pestana"
            | "pasa a la ultima pestana"
            | "cambia a la ultima pestana"
            | "activa la ultima pestana"
            | "abre la ultima pestana"
    ) {
        return Some(ok_empty("local", "tab_last"));
    }

    if matches!(
        folded,
        "nueva pestana"
            | "pestana nueva"
            | "abre una nueva pestana"
            | "abre nueva pestana"
            | "abre una pestana nueva"
            | "abre otra pestana"
            | "crea una pestana"
            | "crea una nueva pestana"
            | "nueva pagina"
            | "abre otra pagina"
            | "abre una nueva pagina"
    ) {
        return Some(ok_empty("local", "tab_new"));
    }

    if matches!(
        folded,
        "cierra esta pestana"
            | "cierra la pestana"
            | "cierra la pestana actual"
            | "cierrame esta pestana"
            | "cierrame la pestana"
            | "cerrar pestana"
            | "cerrar esta pestana"
            | "cierra esta pagina"
            | "cierra la pagina"
            | "cierra la pagina actual"
    ) {
        return Some(ok_empty("local", "tab_close"));
    }

    if matches!(
        folded,
        "reabre la ultima pestana"
            | "reabre la ultima pestana cerrada"
            | "reabre la pestana cerrada"
            | "reabre la ultima cerrada"
            | "recupera la pestana cerrada"
            | "recupera la ultima pestana"
            | "recupera la ultima pestana cerrada"
            | "restaura la pestana cerrada"
            | "abre la ultima pestana cerrada"
    ) {
        return Some(ok_empty("local", "tab_reopen"));
    }

    if let Some(caps) = TAB_AFTER_RE.captures(folded) {
        if let Some(idx) = parse_spanish_int(&caps[1], true) {
            if (1..=8).contains(&idx) {
                return Some(ok_params("local", "tab_index", json!({ "index": idx })));
            }
            return Some(ambiguous(
                "Solo puedo ir por número de la pestaña 1 a la 8, o a la última pestaña.",
            ));
        }
    }

    if let Some(caps) = TAB_BEFORE_RE.captures(folded) {
        let word = &caps[1];
        if matches!(word, "primera" | "primer") {
            return Some(ok_empty("local", "tab_first"));
        }
        if word == "ultima" {
            return Some(ok_empty("local", "tab_last"));
        }
        if let Some(idx) = parse_spanish_int(word, true) {
            if (1..=8).contains(&idx) {
                return Some(ok_params("local", "tab_index", json!({ "index": idx })));
            }
            return Some(ambiguous(
                "Solo puedo ir por número de la pestaña 1 a la 8, o a la última pestaña.",
            ));
        }
    }

    None
}

static TAB_EXP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:ve\s+a|pasame\s+a|pasa\s+a|cambia\s+a|regresa\s+a|vuelve\s+a|llevame\s+a|abre|activa|enfoca|pon)\s+(?:la\s+)?pestana\s+(?:de\s+la\s+|del\s+|de\s+|llamada\s+|sobre\s+)?(.{1,100})$",
    )
    .expect("valid TAB_EXP_RE")
});
static TAB_SITE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:ve\s+(?:a\s+la|al|a)|pasame\s+(?:a\s+la|al|a)|pasa\s+(?:a\s+la|al|a)|cambia\s+(?:a\s+la|al|a)|regresa\s+(?:a\s+la|al|a)|vuelve\s+(?:a\s+la|al|a)|llevame\s+(?:a\s+la|al|a)|activa)\s+(.{2,60})$",
    )
    .expect("valid TAB_SITE_RE")
});

fn match_tabs_by_name(
    folded: &str,
    app_map: &HashMap<String, String>,
    folder_map: &HashMap<String, String>,
) -> Option<IntentResult> {
    if TAB_CONTENT_ESCALATION_RE.is_match(folded) {
        return Some(unknown());
    }
    if COMPOUND_TAIL_GUARD_RE.is_match(folded) {
        return None;
    }

    if let Some(caps) = TAB_EXP_RE.captures(folded) {
        let query = clean_target_phrase(&caps[1]);
        if !query.is_empty() && !matches!(query.as_str(), "esta" | "actual" | "cerrada" | "nueva" | "otra")
        {
            return Some(ok_params("local", "tab_name", json!({ "query": query })));
        }
    }

    if let Some(caps) = TAB_SITE_RE.captures(folded) {
        let raw_target = clean_target_phrase(&caps[1]);
        if !app_map.contains_key(&raw_target)
            && !folder_map.contains_key(&raw_target)
            && KNOWN_SITES.contains(raw_target.as_str())
        {
            return Some(ok_params(
                "local",
                "tab_name",
                json!({ "query": raw_target }),
            ));
        }
    }

    None
}

static APP_NEW_WIN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:abre\s+)?(?:una\s+)?(?:otra|nueva)\s+(?:ventana|instancia)\s+(?:de\s+la|del|de|en)\s+(.+)$",
    )
    .expect("valid APP_NEW_WIN_RE")
});
static APP_ANOTHER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:abre\s+(?:otra|otro)|nueva|nuevo)\s+(.+)$").expect("valid APP_ANOTHER_RE")
});
static APP_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:abre|ejecuta|inicia|lanza)\s+(.+)$").expect("valid APP_OPEN_RE"));
static APP_FOCUS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:enfoca|ve\s+(?:a\s+la|al|a)|pasame\s+(?:a\s+la|al|a)|pasa\s+(?:a\s+la|al|a)|cambia\s+(?:a\s+la|al|a)|regresa\s+(?:a\s+la|al|a)|vuelve\s+(?:a\s+la|al|a)|llevame\s+(?:a\s+la|al|a)|activa|pon)\s+(.+)$",
    )
    .expect("valid APP_FOCUS_RE")
});

fn match_apps_and_folders(
    folded: &str,
    app_map: &HashMap<String, String>,
    folder_map: &HashMap<String, String>,
) -> Option<IntentResult> {
    if COMPOUND_TAIL_GUARD_RE.is_match(folded) {
        return None;
    }

    if let Some(caps) = APP_NEW_WIN_RE.captures(folded) {
        let target_clean = clean_target_phrase(&caps[1]);
        if let Some(app_key) = app_map.get(&target_clean).or_else(|| app_map.get(&caps[1])) {
            return Some(ok_params(
                "local",
                "app_open",
                json!({ "target": app_key, "new_window": true }),
            ));
        }
    }

    if let Some(caps) = APP_ANOTHER_RE.captures(folded) {
        let target_clean = clean_target_phrase(&caps[1]);
        if let Some(app_key) = app_map.get(&target_clean).or_else(|| app_map.get(&caps[1])) {
            return Some(ok_params(
                "local",
                "app_open",
                json!({ "target": app_key, "new_window": true }),
            ));
        }
    }

    if let Some(caps) = APP_OPEN_RE.captures(folded) {
        let raw_t = caps[1].trim();
        let clean_t = clean_target_phrase(raw_t);
        if raw_t.starts_with("carpeta ")
            || raw_t.starts_with("la carpeta ")
            || raw_t.starts_with("mi carpeta ")
        {
            if let Some(folder_key) = folder_map.get(raw_t).or_else(|| folder_map.get(&clean_t)) {
                return Some(ok_params(
                    "local",
                    "folder_open",
                    json!({ "target": folder_key }),
                ));
            }
        }
        if let Some(app_key) = app_map.get(raw_t).or_else(|| app_map.get(&clean_t)) {
            return Some(ok_params(
                "local",
                "app_open",
                json!({ "target": app_key, "new_window": false }),
            ));
        }
        if let Some(folder_key) = folder_map.get(raw_t).or_else(|| folder_map.get(&clean_t)) {
            return Some(ok_params(
                "local",
                "folder_open",
                json!({ "target": folder_key }),
            ));
        }
    }

    if let Some(caps) = APP_FOCUS_RE.captures(folded) {
        let raw_t = caps[1].trim();
        let clean_t = clean_target_phrase(raw_t);
        if let Some(app_key) = app_map.get(raw_t).or_else(|| app_map.get(&clean_t)) {
            return Some(ok_params(
                "local",
                "app_focus",
                json!({ "target": app_key }),
            ));
        }
        if raw_t.starts_with("carpeta ")
            || raw_t.starts_with("la carpeta ")
            || matches!(clean_t.as_str(), "descargas" | "documentos")
        {
            if let Some(folder_key) = folder_map.get(raw_t).or_else(|| folder_map.get(&clean_t)) {
                return Some(ok_params(
                    "local",
                    "folder_open",
                    json!({ "target": folder_key }),
                ));
            }
        }
    }

    None
}

static WIN_MOVE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:mueve|lleva|envia|manda|pasa)\s+(?:esta\s+ventana|la\s+ventana(?:\s+actual)?|esto)\s+(?:al\s+escritorio|al\s+workspace|al)\s+(.+?)(?:\s+(sin\s+seguir(?:la|lo)?|en\s+silencio|sin\s+cambiar(?:\s+de\s+escritorio)?|sin\s+ir))?$",
    )
    .expect("valid WIN_MOVE_RE")
});
static WS_GOTO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:ve|pasame|pasa|cambia|llevame|vuelve|regresa)\s+al\s+)?(?:escritorio|workspace)\s+(?:numero\s+)?(.+)$",
    )
    .expect("valid WS_GOTO_RE")
});

fn match_windows_and_workspaces(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "siguiente ventana"
            | "ventana siguiente"
            | "cambia de ventana"
            | "cambiar de ventana"
            | "pasa a la siguiente ventana"
            | "pasame a la siguiente ventana"
            | "alterna de ventana"
    ) {
        return Some(ok_empty("local", "window_next"));
    }

    if matches!(
        folded,
        "cierra esta ventana"
            | "cierra la ventana"
            | "cierra la ventana actual"
            | "cierrame esta ventana"
            | "cierrame la ventana"
            | "cerrar esta ventana"
            | "cerrar ventana"
    ) {
        return Some(ok_empty("local", "window_close"));
    }

    if matches!(
        folded,
        "pantalla completa"
            | "pon pantalla completa"
            | "poner pantalla completa"
            | "pon en pantalla completa"
            | "modo pantalla completa"
            | "activa pantalla completa"
            | "activa la pantalla completa"
            | "sal de pantalla completa"
            | "salir de pantalla completa"
            | "quita pantalla completa"
            | "quita la pantalla completa"
            | "desactiva pantalla completa"
    ) {
        return Some(ok_empty("local", "window_fullscreen"));
    }

    if matches!(
        folded,
        "escritorio anterior"
            | "anterior escritorio"
            | "vuelve al escritorio anterior"
            | "regresa al escritorio anterior"
            | "ve al escritorio anterior"
            | "cambia al escritorio anterior"
            | "pasame al escritorio anterior"
    ) {
        return Some(ok_empty("local", "workspace_prev"));
    }

    if let Some(caps) = WIN_MOVE_RE.captures(folded) {
        if let Some(ws) = parse_spanish_int(&caps[1], true) {
            if (1..=20).contains(&ws) {
                let follow = caps.get(2).is_none();
                return Some(ok_params(
                    "local",
                    "window_move_ws",
                    json!({ "workspace": ws, "follow": follow }),
                ));
            }
            return Some(ambiguous("Indica un número de escritorio entre 1 y 20."));
        }
    }

    if let Some(caps) = WS_GOTO_RE.captures(folded) {
        if let Some(ws) = parse_spanish_int(&caps[1], true) {
            if (1..=20).contains(&ws) {
                return Some(ok_params(
                    "local",
                    "workspace_goto",
                    json!({ "workspace": ws }),
                ));
            }
            return Some(ambiguous("Indica un número de escritorio entre 1 y 20."));
        }
    }

    None
}

fn match_internal_navigation(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "atras" | "ve atras" | "ve hacia atras" | "vuelve atras" | "regresa" | "pagina anterior"
    ) {
        return Some(ok_empty("local", "nav_back"));
    }

    if matches!(
        folded,
        "adelante" | "ve adelante" | "ve hacia adelante" | "avanza" | "pagina siguiente"
    ) {
        return Some(ok_empty("local", "nav_forward"));
    }

    if matches!(
        folded,
        "recarga"
            | "recargar"
            | "recarga la pagina"
            | "recarga esta pagina"
            | "actualiza la pagina"
            | "actualiza esta pagina"
            | "refresca"
            | "refresca la pagina"
    ) {
        return Some(ok_empty("local", "reload"));
    }

    if matches!(
        folded,
        "busca en esta pagina"
            | "buscar en esta pagina"
            | "busca en la pagina"
            | "buscar en la pagina"
            | "busca texto en la pagina"
    ) {
        return Some(ok_empty("local", "find"));
    }

    if matches!(
        folded,
        "acerca"
            | "acerca la pagina"
            | "acerca la vista"
            | "aumenta el zoom"
            | "sube el zoom"
            | "mas zoom"
            | "haz zoom"
            | "agranda la pagina"
            | "agranda la letra"
    ) {
        return Some(ok_empty("local", "zoom_in"));
    }

    if matches!(
        folded,
        "aleja"
            | "aleja la pagina"
            | "aleja la vista"
            | "reduce el zoom"
            | "baja el zoom"
            | "menos zoom"
            | "achica la pagina"
            | "achica la letra"
    ) {
        return Some(ok_empty("local", "zoom_out"));
    }

    if matches!(
        folded,
        "restablece el zoom"
            | "reinicia el zoom"
            | "zoom normal"
            | "zoom al cien"
            | "zoom al 100"
            | "zoom al 100%"
            | "zoom al cien por ciento"
            | "quita el zoom"
            | "tamano normal"
    ) {
        return Some(ok_empty("local", "zoom_reset"));
    }

    if matches!(
        folded,
        "ve al inicio"
            | "ir al inicio"
            | "ve al inicio de la pagina"
            | "ve al principio"
            | "ve al principio de la pagina"
            | "ir arriba del todo"
            | "ve arriba del todo"
            | "sube hasta arriba"
    ) {
        return Some(ok_params("local", "scroll_edge", json!({ "edge": "top" })));
    }

    if matches!(
        folded,
        "ve al final"
            | "ir al final"
            | "ve al final de la pagina"
            | "ir al final de la pagina"
            | "ve abajo del todo"
            | "ir abajo del todo"
            | "baja hasta el final"
    ) {
        return Some(ok_params(
            "local",
            "scroll_edge",
            json!({ "edge": "bottom" }),
        ));
    }

    None
}

static MEDIA_SEEK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(retrocede|atrasa|regresa|vuelve|adelanta|avanza|salta)(?:\s+el\s+video|\s+la\s+cancion|\s+el\s+audio)?\s+(.+?)\s+segundos?(?:\s+atras|\s+adelante)?$",
    )
    .expect("valid MEDIA_SEEK_RE")
});
static VOL_STEP_1_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(sube|aumenta|baja|reduce)\s+(?:el\s+)?volumen\s+(?:un\s+|en\s+)?(.+?)(?:\s*%|(?:\s+por\s+ciento))$",
    )
    .expect("valid VOL_STEP_1_RE")
});
static VOL_STEP_2_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(sube|aumenta|baja|reduce)\s+(?:un\s+)?(.+?)(?:\s*%|(?:\s+por\s+ciento))\s+(?:el\s+)?volumen$",
    )
    .expect("valid VOL_STEP_2_RE")
});
static VOL_SET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:pon|ajusta|deja|sube|baja)\s+(?:el\s+)?)?volumen\s+(?:al|a|en)\s+(.+?)(?:\s*%|(?:\s+por\s+ciento))?$",
    )
    .expect("valid VOL_SET_RE")
});

fn match_media_and_audio(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "pausa"
            | "pausar"
            | "pon pausa"
            | "pon en pausa"
            | "pausa el video"
            | "pausa la musica"
            | "pausa la cancion"
            | "pausa el audio"
            | "pausa la reproduccion"
    ) {
        return Some(ok_empty("local", "media_pause"));
    }

    if matches!(
        folded,
        "continua"
            | "continua el video"
            | "continua la musica"
            | "continua la reproduccion"
            | "reanuda"
            | "reanuda el video"
            | "reanuda la musica"
            | "reanuda la reproduccion"
            | "dale play"
            | "pon play"
            | "reproduce"
            | "sigue reproduciendo"
    ) {
        return Some(ok_empty("local", "media_play"));
    }

    if matches!(
        folded,
        "play pausa" | "alterna reproduccion" | "pausa o reproduce"
    ) {
        return Some(ok_empty("local", "media_toggle"));
    }

    if matches!(
        folded,
        "siguiente cancion"
            | "cancion siguiente"
            | "siguiente pista"
            | "pista siguiente"
            | "siguiente tema"
            | "pasa de cancion"
            | "cambia de cancion"
            | "salta la cancion"
    ) {
        return Some(ok_empty("local", "media_next"));
    }

    if matches!(
        folded,
        "cancion anterior"
            | "anterior cancion"
            | "pista anterior"
            | "anterior pista"
            | "tema anterior"
            | "vuelve a la cancion anterior"
            | "regresa a la cancion anterior"
    ) {
        return Some(ok_empty("local", "media_prev"));
    }

    if let Some(caps) = MEDIA_SEEK_RE.captures(folded) {
        let verb = &caps[1];
        let num_raw = &caps[2];
        if let Some(secs) = parse_spanish_int(num_raw, false) {
            if (1..=120).contains(&secs) {
                let sign = if matches!(verb, "retrocede" | "atrasa" | "regresa" | "vuelve") {
                    -1
                } else {
                    1
                };
                return Some(ok_params(
                    "local",
                    "media_seek",
                    json!({ "seconds": sign * secs }),
                ));
            }
            return Some(ambiguous(
                "Indica entre 1 y 120 segundos para adelantar o retroceder.",
            ));
        }
    }

    match folded {
        "retrocede medio minuto" | "atrasa medio minuto" => {
            return Some(ok_params("local", "media_seek", json!({ "seconds": -30 })));
        }
        "adelanta medio minuto" | "avanza medio minuto" => {
            return Some(ok_params("local", "media_seek", json!({ "seconds": 30 })));
        }
        "retrocede un minuto" | "atrasa un minuto" => {
            return Some(ok_params("local", "media_seek", json!({ "seconds": -60 })));
        }
        "adelanta un minuto" | "avanza un minuto" => {
            return Some(ok_params("local", "media_seek", json!({ "seconds": 60 })));
        }
        _ => {}
    }

    if matches!(
        folded,
        "silencia el audio"
            | "silencia la salida"
            | "silencia el sonido"
            | "silencia el volumen"
            | "silencia los parlantes"
            | "mutea el sonido"
            | "mutea el audio"
            | "pon en silencio el audio"
            | "desactiva el sonido"
            | "apaga el sonido"
    ) {
        return Some(ok_params("local", "volume_mute", json!({ "mute": true })));
    }

    if matches!(
        folded,
        "quita el silencio"
            | "quitar silencio"
            | "quita el mute"
            | "activa el sonido"
            | "activa el audio"
            | "desmutea el audio"
            | "desmutea el sonido"
            | "prende el sonido"
            | "devuelve el sonido"
    ) {
        return Some(ok_params("local", "volume_mute", json!({ "mute": false })));
    }

    if matches!(
        folded,
        "sube el volumen"
            | "sube volumen"
            | "sube un poco el volumen"
            | "sube el volumen un poco"
            | "aumenta el volumen"
            | "mas volumen"
            | "subele al volumen"
    ) {
        return Some(ok_params("local", "volume_step", json!({ "delta_pct": 5 })));
    }

    if matches!(
        folded,
        "baja el volumen"
            | "baja volumen"
            | "baja un poco el volumen"
            | "baja el volumen un poco"
            | "reduce el volumen"
            | "menos volumen"
            | "bajale al volumen"
    ) {
        return Some(ok_params(
            "local",
            "volume_step",
            json!({ "delta_pct": -5 }),
        ));
    }

    if let Some(caps) = VOL_STEP_1_RE
        .captures(folded)
        .or_else(|| VOL_STEP_2_RE.captures(folded))
    {
        let raw_num = &caps[2];
        if !raw_num.starts_with("a ") && !raw_num.starts_with("al ") {
            if let Some(delta) = parse_spanish_int(raw_num, false) {
                if (1..=100).contains(&delta) {
                    let sign = if matches!(&caps[1], "sube" | "aumenta") {
                        1
                    } else {
                        -1
                    };
                    return Some(ok_params(
                        "local",
                        "volume_step",
                        json!({ "delta_pct": sign * delta }),
                    ));
                }
            }
        }
    }

    if let Some(caps) = VOL_SET_RE.captures(folded) {
        if let Some(pct) = parse_spanish_int(&caps[1], false) {
            if (0..=150).contains(&pct) {
                return Some(ok_params("local", "volume_set", json!({ "percent": pct })));
            }
            return Some(ambiguous("Indica un volumen entre 0 y 150 por ciento."));
        }
    }

    None
}

static BRIGHT_STEP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(sube|aumenta|baja|reduce)\s+(?:el\s+)?brillo\s+(?:un\s+|en\s+)?(.+?)(?:\s*%|(?:\s+por\s+ciento))$",
    )
    .expect("valid BRIGHT_STEP_RE")
});
static BRIGHT_SET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:pon|ajusta|deja|sube|baja)\s+(?:el\s+)?)?brillo\s+(?:al|a|en)\s+(.+?)(?:\s*%|(?:\s+por\s+ciento))?$",
    )
    .expect("valid BRIGHT_SET_RE")
});

fn match_brightness(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "sube el brillo"
            | "sube brillo"
            | "sube un poco el brillo"
            | "sube el brillo un poco"
            | "aumenta el brillo"
            | "mas brillo"
    ) {
        return Some(ok_params(
            "local",
            "brightness_step",
            json!({ "delta_pct": 5 }),
        ));
    }

    if matches!(
        folded,
        "baja el brillo"
            | "baja brillo"
            | "baja un poco el brillo"
            | "baja el brillo un poco"
            | "reduce el brillo"
            | "menos brillo"
    ) {
        return Some(ok_params(
            "local",
            "brightness_step",
            json!({ "delta_pct": -5 }),
        ));
    }

    if let Some(caps) = BRIGHT_STEP_RE.captures(folded) {
        let raw_num = &caps[2];
        if !raw_num.starts_with("a ") && !raw_num.starts_with("al ") {
            if let Some(delta) = parse_spanish_int(raw_num, false) {
                if (1..=100).contains(&delta) {
                    let sign = if matches!(&caps[1], "sube" | "aumenta") {
                        1
                    } else {
                        -1
                    };
                    return Some(ok_params(
                        "local",
                        "brightness_step",
                        json!({ "delta_pct": sign * delta }),
                    ));
                }
            }
        }
    }

    if let Some(caps) = BRIGHT_SET_RE.captures(folded) {
        if let Some(pct) = parse_spanish_int(&caps[1], false) {
            if (1..=100).contains(&pct) {
                return Some(ok_params(
                    "local",
                    "brightness_set",
                    json!({ "percent": pct }),
                ));
            }
            return Some(ambiguous(
                "Por seguridad, indica un brillo entre 1 y 100 por ciento.",
            ));
        }
    }

    None
}

static CLICK_XY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:haz\s+|hacer\s+)?(?:(doble)\s+clic|clic(?:\s+(izquierdo|derecho|medio|central))?)\s+(?:en\s+)?([0-9]{1,5})(?:[\s,]+)([0-9]{1,5})$",
    )
    .expect("valid CLICK_XY_RE")
});
static CLICK_NAMED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:haz\s+clic|clic|doble\s+clic|pulsa\s+el\s+boton|presiona\s+el\s+boton)\b")
        .expect("valid CLICK_NAMED_RE")
});
static MOVE_XY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:mueve|pon|lleva)\s+(?:el\s+)?(?:puntero|cursor|mouse|raton)\s+(?:a|en)\s+([0-9]{1,5})(?:[\s,]+)([0-9]{1,5})$",
    )
    .expect("valid MOVE_XY_RE")
});

fn match_mouse_and_keyboard(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "haz clic"
            | "hacer clic"
            | "un clic"
            | "haz un clic"
            | "clic izquierdo"
            | "haz clic izquierdo"
    ) {
        return Some(ok_params(
            "local",
            "mouse_click",
            json!({ "button": "izquierdo", "x": null, "y": null }),
        ));
    }
    if matches!(folded, "doble clic" | "haz doble clic" | "hacer doble clic") {
        return Some(ok_params(
            "local",
            "mouse_click",
            json!({ "button": "doble", "x": null, "y": null }),
        ));
    }
    if matches!(
        folded,
        "clic derecho" | "haz clic derecho" | "hacer clic derecho"
    ) {
        return Some(ok_params(
            "local",
            "mouse_click",
            json!({ "button": "derecho", "x": null, "y": null }),
        ));
    }
    if matches!(
        folded,
        "clic medio" | "haz clic medio" | "clic central" | "haz clic central"
    ) {
        return Some(ok_params(
            "local",
            "mouse_click",
            json!({ "button": "medio", "x": null, "y": null }),
        ));
    }

    if let Some(caps) = CLICK_XY_RE.captures(folded) {
        let mut btn = if caps.get(1).is_some() {
            "doble"
        } else {
            caps.get(2).map(|m| m.as_str()).unwrap_or("izquierdo")
        };
        if btn == "central" {
            btn = "medio";
        }
        if let (Ok(x), Ok(y)) = (caps[3].parse::<i32>(), caps[4].parse::<i32>()) {
            return Some(ok_params(
                "local",
                "mouse_click",
                json!({ "button": btn, "x": x, "y": y }),
            ));
        }
    }

    if CLICK_NAMED_RE.is_match(folded) {
        return Some(unknown());
    }

    if let Some(caps) = MOVE_XY_RE.captures(folded) {
        if let (Ok(x), Ok(y)) = (caps[1].parse::<i32>(), caps[2].parse::<i32>()) {
            return Some(ok_params("local", "mouse_move", json!({ "x": x, "y": y })));
        }
    }

    if matches!(
        folded,
        "desplazate hacia abajo"
            | "desplaza hacia abajo"
            | "desplazate abajo"
            | "baja un poco la pagina"
            | "baja la pagina"
            | "baja un poco"
            | "scroll abajo"
            | "scroll hacia abajo"
    ) {
        return Some(ok_params("local", "mouse_scroll", json!({ "delta": -5 })));
    }

    if matches!(
        folded,
        "desplazate hacia arriba"
            | "desplaza hacia arriba"
            | "desplazate arriba"
            | "sube un poco la pagina"
            | "sube la pagina"
            | "sube un poco"
            | "scroll arriba"
            | "scroll hacia arriba"
    ) {
        return Some(ok_params("local", "mouse_scroll", json!({ "delta": 5 })));
    }

    let key = match folded {
        "presiona escape" | "pulsa escape" | "presiona esc" | "pulsa esc" | "tecla escape" => {
            Some("Escape")
        }
        "presiona enter" | "pulsa enter" | "presiona intro" | "pulsa intro" | "tecla enter" => {
            Some("Return")
        }
        "presiona espacio"
        | "pulsa espacio"
        | "presiona la barra espaciadora"
        | "pulsa la barra espaciadora" => Some("space"),
        "presiona tab" | "pulsa tab" | "presiona tabulador" | "pulsa tabulador" => Some("Tab"),
        _ => None,
    };
    if let Some(k) = key {
        return Some(ok_params("local", "key_press", json!({ "key": k })));
    }

    None
}

static FOCUS_DUR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:voy\s+a\s+(?:estudiar|trabajar(?:\s+en\s+esto)?|concentrarme)|(?:activa\s+(?:el\s+)?)?modo\s+(?:concentracion|estudio)|activa\s+(?:la\s+)?concentracion|no\s+me\s+interrumpas)\s+(?:por\s+|durante\s+)?(.+)$",
    )
    .expect("valid FOCUS_DUR_RE")
});
static REMLO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:recuerdamelo|avisamelo|vuelve\s+a\s+avisarme)\s+(?:en|dentro\s+de|por)\s+(.+)$")
        .expect("valid REMLO_RE")
});
static POST_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:pospon|aplaza)\s+(?:el\s+)?recordatorio\s+([1-9][0-9]{0,8})\s+(?:por\s+|en\s+|unos\s+)?(.+)$",
    )
    .expect("valid POST_ID_RE")
});
static POST_GEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:pospon|posponlo|aplaza|aplazalo)\s+(.+)$").expect("valid POST_GEN_RE")
});
static POST_PRON_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:esto|eso|este\s+recordatorio|el\s+recordatorio)\s+")
        .expect("valid POST_PRON_RE")
});
static POST_QDUR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:el\s+recordatorio|la\s+tarea)\s+de\s+)?(.+?)\s+((?:por\s+|en\s+)?(?:(?:un\s+)?cuarto\s+de\s+hora|media\s+hora|(?:una\s+)?hora\s+y\s+media|.+?\s+(?:minutos?|min|horas?)))$",
    )
    .expect("valid POST_QDUR_RE")
});
static COMP_ID_1_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:completa|marca\s+como\s+(?:completad[oa]|hech[oa]))\s+(?:el\s+)?recordatorio\s+([1-9][0-9]{0,8})$",
    )
    .expect("valid COMP_ID_1_RE")
});
static COMP_ID_2_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^marca\s+(?:el\s+)?recordatorio\s+([1-9][0-9]{0,8})\s+como\s+(?:completad[oa]|hech[oa])$",
    )
    .expect("valid COMP_ID_2_RE")
});
static COMP_Q_1_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:completa|marca\s+como\s+(?:completad[oa]|hech[oa]))\s+(?:(?:el\s+recordatorio|la\s+tarea)\s+(?:de\s+)?)?(.{2,120})$",
    )
    .expect("valid COMP_Q_1_RE")
});
static COMP_Q_2_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^marca\s+(?:(?:el\s+recordatorio|la\s+tarea)\s+(?:de\s+)?)?(.{2,120})\s+como\s+(?:completad[oa]|hech[oa])$",
    )
    .expect("valid COMP_Q_2_RE")
});
static REM_ADD_1_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:me\s+)?(?:puedes\s+|podrias\s+)?(?:recuerdame|recordarme|avisame|avisarme|pon\s+un\s+recordatorio|crea\s+un\s+recordatorio)\s+(?:en|dentro\s+de)\s+((?:un\s+)?cuarto\s+de\s+hora|tres\s+cuartos\s+de\s+hora|media\s+hora|(?:una\s+|1\s+)?hora\s+y\s+(?:media|cuarto)|[a-z0-9]+(?:\s+y\s+[a-z0-9]+)?\s+horas?(?:\s+y\s+(?:media|cuarto|[a-z0-9]+\s+minutos?))?|[a-z0-9]+(?:\s+y\s+[a-z0-9]+)?\s+(?:minutos?|min))\s+(?:de\s+|para\s+|que\s+)?(.{1,300})$",
    )
    .expect("valid REM_ADD_1_RE")
});
static REM_ADD_2_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:me\s+)?(?:puedes\s+|podrias\s+)?(?:recuerdame|recordarme|avisame|avisarme)\s+(.{2,250}?)\s+(?:en|dentro\s+de)\s+((?:un\s+)?cuarto\s+de\s+hora|tres\s+cuartos\s+de\s+hora|media\s+hora|(?:una\s+|1\s+)?hora\s+y\s+(?:media|cuarto)|[a-z0-9]+(?:\s+y\s+[a-z0-9]+)?\s+horas?(?:\s+y\s+(?:media|cuarto|[a-z0-9]+\s+minutos?))?|[a-z0-9]+(?:\s+y\s+[a-z0-9]+)?\s+(?:minutos?|min))$",
    )
    .expect("valid REM_ADD_2_RE")
});
static REM_ADD_2_VERB_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:me\s+)?(?:puedes\s+|podr[ií]as\s+)?(?:recu[eé]rdame|recordarme|av[ií]same|avisarme)\s+",
    )
    .expect("valid REM_ADD_2_VERB_RE")
});
static REM_ADD_2_TAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s+(?:en|dentro\s+de)\s+.+$").expect("valid REM_ADD_2_TAIL_RE")
});

fn match_reminders_and_focus(raw_cleaned: &str, folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "ya termine"
            | "ya termine de estudiar"
            | "ya termine de trabajar"
            | "termina la concentracion"
            | "desactiva la concentracion"
            | "apaga la concentracion"
            | "sal del modo concentracion"
            | "termina el modo estudio"
            | "desactiva el modo estudio"
    ) {
        return Some(ok_empty("local", "focus_end"));
    }

    if matches!(
        folded,
        "voy a estudiar"
            | "voy a trabajar"
            | "voy a trabajar en esto"
            | "voy a estudiar en esto"
            | "voy a concentrarme"
            | "modo concentracion"
            | "activa modo concentracion"
            | "activa el modo concentracion"
            | "modo estudio"
            | "activa modo estudio"
            | "no me interrumpas"
    ) {
        return Some(ok_params("local", "focus_start", json!({ "minutes": 60 })));
    }

    if let Some(caps) = FOCUS_DUR_RE.captures(folded) {
        if let Some(mins) = parse_duration_minutes(&caps[1]) {
            if (1..=720).contains(&mins) {
                return Some(ok_params(
                    "local",
                    "focus_start",
                    json!({ "minutes": mins }),
                ));
            }
        }
    }

    if matches!(
        folded,
        "despues"
            | "mas tarde"
            | "recuerdamelo despues"
            | "recuerdamelo mas tarde"
            | "avisame despues"
            | "luego me avisas"
            | "posponlo"
            | "pospon esto"
            | "aplazalo"
    ) {
        return Some(ok_params(
            "local",
            "reminder_postpone",
            json!({ "minutes": 15, "task_id": null, "query": "" }),
        ));
    }

    if let Some(caps) = REMLO_RE.captures(folded) {
        if let Some(mins) = parse_duration_minutes(&caps[1]) {
            return Some(ok_params(
                "local",
                "reminder_postpone",
                json!({ "minutes": mins, "task_id": null, "query": "" }),
            ));
        }
    }

    if let Some(caps) = POST_ID_RE.captures(folded) {
        if let (Ok(task_id), Some(mins)) = (
            caps[1].parse::<i64>(),
            parse_duration_minutes(&caps[2]),
        ) {
            return Some(ok_params(
                "local",
                "reminder_postpone",
                json!({ "minutes": mins, "task_id": task_id, "query": "" }),
            ));
        }
    }

    if let Some(caps) = POST_GEN_RE.captures(folded) {
        let rest = &caps[1];
        let rest_no_pron = POST_PRON_RE.replace(rest, "");
        if let Some(mins_direct) = parse_duration_minutes(&rest_no_pron) {
            return Some(ok_params(
                "local",
                "reminder_postpone",
                json!({ "minutes": mins_direct, "task_id": null, "query": "" }),
            ));
        }
        if let Some(qcaps) = POST_QDUR_RE.captures(rest) {
            let query_str = clean_target_phrase(&qcaps[1]);
            if let Some(mins_q) = parse_duration_minutes(&qcaps[2]) {
                if !query_str.is_empty() {
                    return Some(ok_params(
                        "local",
                        "reminder_postpone",
                        json!({ "minutes": mins_q, "task_id": null, "query": query_str }),
                    ));
                }
            }
        }
    }

    if matches!(
        folded,
        "ya lo hice"
            | "listo ya lo hice"
            | "ya esta hecho"
            | "marca eso como hecho"
            | "marca esto como hecho"
            | "marca eso como completado"
            | "marca esto como completado"
            | "marca esta tarea como hecha"
            | "marca esta tarea como completada"
            | "marca la tarea como hecha"
            | "marcalo como hecho"
            | "marcalo como completado"
            | "completa este recordatorio"
            | "completa el recordatorio"
    ) {
        return Some(ok_params(
            "local",
            "reminder_complete",
            json!({ "task_id": null, "query": "" }),
        ));
    }

    if let Some(caps) = COMP_ID_1_RE
        .captures(folded)
        .or_else(|| COMP_ID_2_RE.captures(folded))
    {
        if let Ok(task_id) = caps[1].parse::<i64>() {
            return Some(ok_params(
                "local",
                "reminder_complete",
                json!({ "task_id": task_id, "query": "" }),
            ));
        }
    }

    if let Some(caps) = COMP_Q_1_RE
        .captures(folded)
        .or_else(|| COMP_Q_2_RE.captures(folded))
    {
        let q = clean_target_phrase(&caps[1]);
        if !q.is_empty()
            && !matches!(
                q.as_str(),
                "esto" | "eso" | "esta tarea" | "tarea" | "recordatorio"
            )
        {
            return Some(ok_params(
                "local",
                "reminder_complete",
                json!({ "task_id": null, "query": q }),
            ));
        }
    }

    if !COMPOUND_TAIL_GUARD_RE.is_match(folded) {
        let folded_raw = fold_intent(raw_cleaned);
        if let Some(caps) = REM_ADD_1_RE.captures(&folded_raw) {
            if let Some(mins) = parse_duration_minutes(&caps[1]) {
                if (1..=10_080).contains(&mins) {
                    let title_words_count = caps[2].split_whitespace().count();
                    let orig_tokens: Vec<&str> = raw_cleaned.split_whitespace().collect();
                    let mut title = if title_words_count <= orig_tokens.len() {
                        orig_tokens[orig_tokens.len() - title_words_count..].join(" ")
                    } else {
                        caps[2].to_string()
                    };
                    title = title
                        .trim_matches(|c: char| {
                            matches!(
                                c,
                                ' ' | '\t'
                                    | '\r'
                                    | '\n'
                                    | '¿'
                                    | '?'
                                    | '¡'
                                    | '!'
                                    | '.'
                                    | ','
                                    | ';'
                                    | ':'
                                    | '…'
                                    | '"'
                                    | '\''
                            )
                        })
                        .to_string();
                    if !title.is_empty() {
                        return Some(ok_params(
                            "local",
                            "reminder_add",
                            json!({ "minutes": mins, "title": title }),
                        ));
                    }
                }
            }
        }

        if let Some(caps) = REM_ADD_2_RE.captures(&folded_raw) {
            if let Some(mins) = parse_duration_minutes(&caps[2]) {
                if (1..=10_080).contains(&mins) {
                    let orig_no_verb = REM_ADD_2_VERB_RE.replace(raw_cleaned, "");
                    let mut title = REM_ADD_2_TAIL_RE.replace(&orig_no_verb, "").into_owned();
                    let title_wc = caps[1].split_whitespace().count();
                    let nv_tokens: Vec<&str> = orig_no_verb.split_whitespace().collect();
                    if title_wc >= 1 && title_wc <= nv_tokens.len() {
                        title = nv_tokens[..title_wc].join(" ");
                    }
                    title = title
                        .trim_matches(|c: char| {
                            matches!(
                                c,
                                ' ' | '\t'
                                    | '\r'
                                    | '\n'
                                    | '¿'
                                    | '?'
                                    | '¡'
                                    | '!'
                                    | '.'
                                    | ','
                                    | ';'
                                    | ':'
                                    | '…'
                                    | '"'
                                    | '\''
                            )
                        })
                        .to_string();
                    if !title.is_empty() {
                        return Some(ok_params(
                            "local",
                            "reminder_add",
                            json!({ "minutes": mins, "title": title }),
                        ));
                    }
                }
            }
        }
    }

    None
}

fn match_ambiguous(folded: &str) -> Option<IntentResult> {
    if matches!(
        folded,
        "cierra" | "cerrar" | "cierra eso" | "cierra esa" | "cierra esto" | "cierralo" | "cierrala"
    ) {
        return Some(ambiguous("¿Quieres cerrar esta pestaña o esta ventana?"));
    }
    if matches!(
        folded,
        "abre" | "abrir" | "abre eso" | "abre esa" | "abrelo" | "abrela"
    ) {
        return Some(ambiguous(
            "¿Qué aplicación, carpeta o pestaña quieres abrir?",
        ));
    }
    if matches!(
        folded,
        "enfoca" | "enfocar" | "enfoca eso" | "enfoca esa" | "enfocalo" | "enfocala"
    ) {
        return Some(ambiguous("¿Qué aplicación o ventana quieres enfocar?"));
    }
    if matches!(
        folded,
        "cambia" | "cambiar" | "cambia eso" | "pasame" | "ve"
    ) {
        return Some(ambiguous(
            "¿A qué pestaña, aplicación o escritorio quieres cambiar?",
        ));
    }
    if matches!(
        folded,
        "mueve" | "mueve esto" | "mueve esta ventana" | "lleva esta ventana"
    ) {
        return Some(ambiguous(
            "¿A qué número de escritorio quieres mover la ventana?",
        ));
    }
    None
}

// ---------------------------------------------------------------------------
// Agenda, tasks, web actions, single & compound classification
// ---------------------------------------------------------------------------

static AGENDA_OPEN_UI_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:abre|abreme|muestra|muestrame|cierra|oculta|enseña|ensename|ensena)\s+(?:el\s+|la\s+|mi\s+)?(?:horario|agenda|calendario)(?:\s+local)?$",
    )
    .expect("valid AGENDA_OPEN_UI_RE")
});
static TIMER_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:inicia|empieza|comienza|pon|arranca)\s+(?:el\s+|un\s+|una\s+)?(?:temporizador|cronometro|sesion)\s+de\s+estudio(?:\s+(?:de|para|sobre)\s+(.+))?$",
    )
    .expect("valid TIMER_START_RE")
});
static TIMER_START_RAW_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)estudio\s+(?:de|para|sobre)\s+(.+)$").expect("valid TIMER_START_RAW_RE")
});
static TIMER_STOP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:deten|para|termina|finaliza|apaga)\s+(?:el\s+|mi\s+)?(?:temporizador|cronometro|sesion)\s+de\s+estudio$",
    )
    .expect("valid TIMER_STOP_RE")
});
static TIMER_STATUS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:como\s+va|cuanto\s+lleva|estado\s+de(?:l)?)\s+(?:el\s+|mi\s+)?(?:temporizador|cronometro|sesion)\s+de\s+estudio$",
    )
    .expect("valid TIMER_STATUS_RE")
});
static AGENDA_NEXT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:que\s+clase\s+sigue|cual\s+es\s+mi\s+proxima\s+clase|que\s+sigue\s+en\s+mi\s+horario|proximo\s+evento|proxima\s+clase)\b",
    )
    .expect("valid AGENDA_NEXT_RE")
});
static AGENDA_WEEK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:que\s+tengo\s+esta\s+semana|horario\s+de\s+la\s+semana|agenda\s+de\s+la\s+semana|eventos\s+de\s+esta\s+semana)\b",
    )
    .expect("valid AGENDA_WEEK_RE")
});
static AGENDA_DAY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:(?:que\s+tengo|tengo\s+algo|que\s+hay(?:\s+en\s+mi\s+(?:agenda|horario))?)\s+(?:hoy|manana|pasado\s+manana)|revisa\s+mi\s+(?:horario|agenda)|tienes\s+(?:acceso|exceso)\s+a\s+mi\s+(?:horario|agenda))\b",
    )
    .expect("valid AGENDA_DAY_RE")
});
static TASKS_DONE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:marca|marcar|pon|poner)\s+(?:la\s+)?tarea\s+(.+?)\s+como\s+(?:hecha|completada|terminada|lista)$",
    )
    .expect("valid TASKS_DONE_RE")
});
static TASKS_LIST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:que\s+(?:tareas|trabajos)\s+(?:pendientes\s+)?tengo|que\s+tareas\s+tengo\s+pendientes|que\s+trabajos\s+tengo\s+pendientes|que\s+tareas\s+hay\s+disponibles)\b(?:\s+(?:de|en|para)\s+(.+))?$",
    )
    .expect("valid TASKS_LIST_RE")
});
static COURSE_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:el\s+curso\s+de\s+|la\s+materia\s+de\s+)").expect("valid COURSE_PREFIX_RE")
});

fn match_agenda_and_tasks(raw_cleaned: &str, folded: &str) -> Option<IntentResult> {
    if AGENDA_OPEN_UI_RE.is_match(folded) {
        return Some(ok_empty("local", "agenda_open_ui"));
    }

    if let Some(caps) = TIMER_START_RE.captures(folded) {
        let mut label = caps
            .get(1)
            .map(|m| m.as_str().trim().to_string())
            .unwrap_or_default();
        if !label.is_empty() {
            if let Some(rcaps) = TIMER_START_RAW_RE.captures(raw_cleaned) {
                label = rcaps[1]
                    .trim_matches(|c: char| matches!(c, ' ' | '.' | '?' | '!' | ',' | ';' | ':'))
                    .to_string();
            }
        }
        let final_label = if label.is_empty() {
            "Estudio".to_string()
        } else {
            label
        };
        return Some(ok_params(
            "local",
            "agenda_timer_start",
            json!({ "label": final_label }),
        ));
    }

    if TIMER_STOP_RE.is_match(folded) {
        return Some(ok_empty("local", "agenda_timer_stop"));
    }

    if TIMER_STATUS_RE.is_match(folded) {
        return Some(ok_empty("local", "agenda_timer_status"));
    }

    if AGENDA_NEXT_RE.is_match(folded) {
        return Some(ok_empty("local", "agenda_next"));
    }

    if AGENDA_WEEK_RE.is_match(folded) {
        return Some(ok_empty("local", "agenda_week"));
    }

    if AGENDA_DAY_RE.is_match(folded) {
        let day_offset = if folded.contains("pasado manana") {
            2
        } else if folded.contains("manana") {
            1
        } else {
            0
        };
        return Some(ok_params(
            "local",
            "agenda_day",
            json!({ "day_offset": day_offset, "date_iso": "" }),
        ));
    }

    if let Some(caps) = TASKS_DONE_RE.captures(folded) {
        let q = caps[1].trim();
        if !q.is_empty() {
            return Some(ok_params(
                "local",
                "tasks_done",
                json!({ "task_id": null, "query": q }),
            ));
        }
    }

    if !folded.contains("classroom") && !folded.contains("gmail") && !folded.contains("correo") {
        if let Some(caps) = TASKS_LIST_RE.captures(folded) {
            let raw_course = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
            let mut course = COURSE_PREFIX_RE.replace(raw_course, "").trim().to_string();
            let mut only_today = false;
            if matches!(course.as_str(), "hoy" | "para hoy") {
                only_today = true;
                course.clear();
            }
            return Some(ok_params(
                "local",
                "tasks_list",
                json!({ "course": course, "only_today": only_today }),
            ));
        }
    }

    None
}

static WEB_SEARCH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:busca|buscame|buscar)\s+(.{2,100}?)\s+en\s+(google|youtube|you tube|wikipedia)$",
    )
    .expect("valid WEB_SEARCH_RE")
});
static WEB_SEARCH_RAW_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:busca|búscame|buscame|buscar)\s+(.{2,100}?)\s+en\s+(?:google|youtube|you\s+tube|wikipedia)\s*$",
    )
    .expect("valid WEB_SEARCH_RAW_RE")
});
static WEB_OPEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:abre|abreme|entra\s+a|ingresa\s+a|navega\s+a)\s+(.{2,60})$")
        .expect("valid WEB_OPEN_RE")
});

fn match_web_actions(raw_cleaned: &str, folded: &str) -> Option<IntentResult> {
    if COMPOUND_TAIL_GUARD_RE.is_match(folded) {
        return None;
    }

    if let Some(caps) = WEB_SEARCH_RE.captures(folded) {
        let engine = caps[2].replace(' ', "");
        let raw_q = WEB_SEARCH_RAW_RE
            .captures(raw_cleaned)
            .map(|rc| rc[1].to_string())
            .unwrap_or_else(|| caps[1].to_string());
        let query = raw_q
            .trim_matches(|c: char| matches!(c, ' ' | '.' | '?' | '!' | ',' | ';' | ':'))
            .to_string();
        if !query.is_empty() {
            return Some(ok_params(
                "local",
                "web_search",
                json!({ "engine": engine, "query": query }),
            ));
        }
    }

    if let Some(caps) = WEB_OPEN_RE.captures(folded) {
        let raw_site = caps[1].trim();
        if let Some(site) = get_web_catalog().resolve(raw_site) {
            return Some(ok_params(
                "local",
                "web_open",
                json!({ "site": site.key, "url": site.url, "name": site.name }),
            ));
        }
    }

    None
}

fn classify_single(
    raw_cleaned: &str,
    app_map: &HashMap<String, String>,
    folder_map: &HashMap<String, String>,
) -> IntentResult {
    let mut folded = fold_intent(raw_cleaned);
    if folded.is_empty() {
        return unknown();
    }

    if let Some(ctrl) = match_control(&folded) {
        return ctrl;
    }

    if let Some(neg) = match_negations_and_mic_guard(raw_cleaned, &folded) {
        return neg;
    }

    if let Some(uni_or_meet) = match_meetings_and_uni_fast(&folded) {
        return uni_or_meet;
    }

    if let Some(status_q) = match_status_queries(&folded) {
        return status_q;
    }

    if let Some(agenda_q) = match_agenda_and_tasks(raw_cleaned, &folded) {
        return agenda_q;
    }

    if INFO_QUESTION_BLOCKER_RE.is_match(&folded) {
        return unknown();
    }

    let imperative = convert_polite_modal(&folded);
    if imperative != folded {
        if let Some(ctrl2) = match_control(&imperative) {
            return ctrl2;
        }
        if let Some(status_q2) = match_status_queries(&imperative) {
            return status_q2;
        }
        folded = imperative;
    }

    if let Some(res) = match_tabs_positional(&folded) {
        return res;
    }
    if let Some(res) = match_windows_and_workspaces(&folded) {
        return res;
    }
    if let Some(res) = match_apps_and_folders(&folded, app_map, folder_map) {
        return res;
    }
    if let Some(res) = match_web_actions(raw_cleaned, &folded) {
        return res;
    }
    if let Some(res) = match_tabs_by_name(&folded, app_map, folder_map) {
        return res;
    }
    if let Some(res) = match_internal_navigation(&folded) {
        return res;
    }
    if let Some(res) = match_media_and_audio(&folded) {
        return res;
    }
    if let Some(res) = match_brightness(&folded) {
        return res;
    }
    if let Some(res) = match_mouse_and_keyboard(&folded) {
        return res;
    }
    if let Some(res) = match_reminders_and_focus(raw_cleaned, &folded) {
        return res;
    }
    if let Some(res) = match_ambiguous(&folded) {
        return res;
    }

    unknown()
}

static COMPOUND_CONN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+(?:y\s+luego|y\s+despues|y)\s+").expect("valid COMPOUND_CONN_RE"));
static ENCLITIC_ME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z]+me\b").expect("valid ENCLITIC_ME_RE"));

fn try_compound(
    raw_cleaned: &str,
    app_map: &HashMap<String, String>,
    folder_map: &HashMap<String, String>,
) -> Option<IntentResult> {
    for m in COMPOUND_CONN_RE.find_iter(raw_cleaned) {
        let left_raw = raw_cleaned[..m.start()]
            .trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | ',' | '.' | ';' | ':'));
        let right_raw = raw_cleaned[m.end()..]
            .trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n'))
            .trim_end_matches('.');
        if left_raw.is_empty() || right_raw.is_empty() {
            continue;
        }

        let left_res = classify_single(left_raw, app_map, folder_map);
        if left_res.estado != "reconocida"
            || left_res.pasos.is_empty()
            || !COMPOUND_LOCAL_ACTIONS.contains(left_res.pasos[0].accion.as_str())
        {
            continue;
        }

        let right_folded = fold_intent(right_raw);
        if right_folded.is_empty() {
            continue;
        }

        let right_folded_check = if ENCLITIC_ME_RE.is_match(&right_folded)
            && !OPEN_PROMPT_START_RE.is_match(&right_folded)
        {
            let (first_word, rest_r) = match right_folded.split_once(' ') {
                Some((fw, r)) => (fw, r),
                None => (right_folded.as_str(), ""),
            };
            if let Some(&imp) = INFINITIVE_TO_IMPERATIVE.get(first_word) {
                format!("{imp} {rest_r}").trim().to_string()
            } else {
                right_folded.clone()
            }
        } else {
            right_folded.clone()
        };

        let right_single = classify_single(right_raw, app_map, folder_map);
        if right_single.estado == "desconocida"
            && (OPEN_PROMPT_START_RE.is_match(&right_folded_check)
                || right_folded.split_whitespace().count() >= 3)
        {
            let mut delegate_params = Map::new();
            delegate_params.insert("prompt".to_string(), Value::String(right_raw.to_string()));
            return Some(make_intent_result(
                "compuesta",
                vec![
                    left_res.pasos[0].clone(),
                    IntentStep {
                        ruta: "follow_up".to_string(),
                        accion: "delegate".to_string(),
                        params: delegate_params,
                    },
                ],
                "",
            ));
        }
    }

    None
}

/// Classify a complete utterance into a deterministic local/control/compound/unknown `IntentResult`.
pub fn classify(text: &str) -> IntentResult {
    classify_with_config(text, None)
}

/// Classify an utterance with an optional custom `aplicaciones.toml` path.
pub fn classify_with_config(text: &str, config_path: Option<&Path>) -> IntentResult {
    if text.trim().is_empty() {
        return unknown();
    }

    let fixed_display = apply_phonetics(text);
    let folded_full = fold_intent(&fixed_display);
    if folded_full.is_empty() {
        return unknown();
    }

    if SELF_CANCEL_RE.is_match(&folded_full) {
        return cancelled_stop();
    }

    if matches!(folded_full.as_str(), "hola me escuchas" | "alo me escuchas") {
        return ok_empty("control", "listen_status");
    }

    let cleaned = strip_wrappers_preserve_case(&fixed_display);
    if cleaned.is_empty() {
        return unknown();
    }

    let (app_map, folder_map) = load_catalog(config_path);

    let single = classify_single(&cleaned, &app_map, &folder_map);
    if single.estado != "desconocida" {
        return single;
    }

    if let Some(compound) = try_compound(&cleaned, &app_map, &folder_map) {
        return compound;
    }

    unknown()
}
