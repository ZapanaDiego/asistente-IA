//! Clasificador semántico local en ONNX (Nivel 2).
//!
//! Carga `multilingual-e5-small` cuantizado para inferir intención y nivel de confianza por similitud vectorial en CPU antes de escalar a un LLM.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use crate::catalog::{get_desktop_catalog, get_web_catalog, home_dir};
use carlos_types::{SemanticMatch, atomic_write_0600};
use ndarray::{Array2, ArrayView1};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::env;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::LazyLock;
use tokenizers::{PaddingDirection, PaddingParams, PaddingStrategy, Tokenizer, TruncationParams};
use unicode_normalization::UnicodeNormalization;

pub const OOD_LABEL: &str = "__gemini__";
pub const MAX_WORDS: usize = 12;

pub fn default_model_dir() -> PathBuf {
    home_dir().join(".local/share/carlos/models/multilingual-e5-small")
}

pub fn default_ort_lib_path() -> PathBuf {
    home_dir().join(".local/share/carlos/lib/libonnxruntime.so")
}

static FOLD_PUNCT_NLU_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[,;:¡!¿?…"'«»()\[\]—–.]+"#).expect("valid FOLD_PUNCT_NLU_RE"));
static STRIP_WAKE_LEAD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:oye\s+|hola\s+)?carlos\s+").expect("valid STRIP_WAKE_LEAD_RE"));
static STRIP_WAKE_TAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\s+(?:por\s+favor|porfa|porfis|carlos)$").expect("valid STRIP_WAKE_TAIL_RE")
});

static PRE_REJECT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:no|nunca|jam[aá]s|sin|tampoco|explica\w*|resume\w*|resumen|traduc\w*|redact\w*|crea\w*|genera\w*|escrib\w*|guarda\w*|analiz\w*|compara\w*|planific\w*|ayuda\w*|dime\s+c[oó]mo|c[oó]mo\s+(?:hago|puedo|se|funciona)|por\s+qu[eé]|para\s+qu[eé]|qu[eé]\s+(?:es|son|significa|opinas|pasa)|temario|diapositiva\w*|ppt\w*|pdf|markdown|\.md|archivo\w*|documento\w*|carpeta\s+de\s+trabajo|classroom|gmail|correo\w*|microfono|micr[oó]fono|micro|instala\w*|desinstala\w*|elimina\w*|borra\w*)\b",
    )
    .expect("valid PRE_REJECT_RE")
});

static ENTITY_ACTIONS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| HashSet::from(["app_open", "web_open"]));
static SENSITIVE_ACTIONS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| HashSet::from(["tab_close", "window_close"]));

/// Curated Alexa-style Spanish intent prototypes (exact parity with `core/semantic_nlu.py`).
pub const INTENT_PROTOTYPES: &[(&str, &[&str])] = &[
    (
        "tab_next",
        &[
            "pásame a la siguiente pestaña",
            "cambia a la otra pestaña",
            "ve a la otra página del navegador",
            "avanza a la pestaña de al lado",
            "cámbiame a la pestaña de al lado",
            "muéstrame la siguiente página abierta",
        ],
    ),
    (
        "tab_previous",
        &[
            "regresa a la pestaña anterior",
            "vuelve a la pestaña de antes",
            "retrocede a la página anterior",
            "pásame a la pestaña previa",
            "cambia a la pestaña de la izquierda",
        ],
    ),
    (
        "tab_new",
        &[
            "abre una pestaña nueva",
            "quiero otra pestaña vacía",
            "crea una pestaña nueva en el navegador",
            "nueva pestaña por favor",
        ],
    ),
    (
        "tab_close",
        &[
            "cierra esta pestaña ahora",
            "quita esta pestaña actual",
            "cierra la página actual del navegador",
            "cerrar pestaña abierta",
        ],
    ),
    (
        "tab_reopen",
        &[
            "recupera la pestaña que cerré",
            "vuelve a abrir la última pestaña cerrada",
            "restaura la pestaña cerrada recién",
        ],
    ),
    (
        "nav_back",
        &[
            "retrocede en esta página",
            "vuelve atrás en el navegador",
            "regresa a la vista anterior",
            "ir hacia atrás",
        ],
    ),
    (
        "nav_forward",
        &[
            "avanza hacia adelante en la página",
            "ve a la página siguiente del historial",
            "seguir adelante en el navegador",
        ],
    ),
    (
        "reload",
        &[
            "recarga esta página web",
            "refresca la página actual",
            "vuelve a cargar el sitio",
            "actualiza lo que se ve en el navegador",
        ],
    ),
    (
        "window_next",
        &[
            "cambia a la otra ventana",
            "alterna entre las ventanas abiertas",
            "pásame a la ventana siguiente",
            "salta a otra ventana",
        ],
    ),
    (
        "window_fullscreen",
        &[
            "pon esta ventana en pantalla completa",
            "maximiza a pantalla completa",
            "sal de la pantalla completa",
            "quita la pantalla completa",
        ],
    ),
    (
        "workspace_prev",
        &[
            "regresa al escritorio anterior",
            "vuelve al espacio de trabajo previo",
            "cambia al escritorio de antes",
        ],
    ),
    (
        "media_pause",
        &[
            "pausa la reproducción",
            "detén el video un momento",
            "para la música por favor",
            "pon en pausa la canción",
            "pausa lo que está sonando",
        ],
    ),
    (
        "media_play",
        &[
            "reanuda la reproducción",
            "sigue reproduciendo el video",
            "pon play a la música",
            "continúa la canción",
            "vuelve a reproducir",
        ],
    ),
    (
        "media_next",
        &[
            "pasa a la siguiente canción",
            "cambia de canción",
            "pon el siguiente tema",
            "salta esta canción",
            "salta esta pista",
            "siguiente pista de música",
        ],
    ),
    (
        "media_prev",
        &[
            "pon la canción anterior",
            "regresa a la pista previa",
            "vuelve al tema anterior",
            "canción de antes",
        ],
    ),
    (
        "volume_up",
        &[
            "sube el volumen",
            "pon el sonido más fuerte",
            "aumenta el audio un poco",
            "más volumen por favor",
            "sube un poquito el sonido",
        ],
    ),
    (
        "volume_down",
        &[
            "baja el volumen",
            "pon el sonido más despacio",
            "reduce el audio un poco",
            "menos volumen por favor",
            "baja un poquito el sonido",
        ],
    ),
    (
        "volume_mute",
        &[
            "silencia el sonido del equipo",
            "pon en silencio la salida de audio",
            "apaga el sonido por completo",
            "mutea los parlantes",
        ],
    ),
    (
        "brightness_up",
        &[
            "sube el brillo de la pantalla",
            "pon la pantalla más brillante",
            "aumenta la iluminación de la pantalla",
            "más brillo por favor",
        ],
    ),
    (
        "brightness_down",
        &[
            "baja el brillo de la pantalla",
            "oscurece un poco la pantalla",
            "está muy brillante la pantalla bájale",
            "reduce el brillo por favor",
            "menos brillo en la pantalla",
        ],
    ),
    (
        "time_now",
        &[
            "qué hora es ahorita",
            "me dices la hora actual",
            "cuál es la hora en Arequipa",
            "qué horas son",
        ],
    ),
    (
        "date_now",
        &[
            "qué fecha es hoy",
            "en qué día estamos hoy",
            "dime la fecha de hoy",
        ],
    ),
    (
        "battery_status",
        &[
            "cuánta batería me queda",
            "qué porcentaje de carga tiene la laptop",
            "cómo está la batería",
            "nivel de batería actual",
        ],
    ),
    (
        "agenda_open_ui",
        &[
            "abre mi horario en pantalla",
            "muéstrame la ventana del calendario",
            "enseña mi agenda visual",
            "cierra la ventana del horario",
        ],
    ),
    (
        "agenda_day",
        &[
            "qué eventos tengo hoy en mi agenda",
            "tengo algo programado para hoy",
            "revisa mi horario del día",
            "qué compromisos tengo hoy",
        ],
    ),
    (
        "agenda_next",
        &[
            "cuál es mi siguiente clase",
            "qué me toca después en el horario",
            "qué evento viene a continuación",
        ],
    ),
    (
        "agenda_week",
        &[
            "qué tengo programado esta semana",
            "muéstrame el resumen semanal de mi horario",
            "eventos de toda esta semana",
        ],
    ),
    (
        "tasks_list",
        &[
            "qué pendientes académicos tengo",
            "dime mis tareas por entregar",
            "lista las tareas que me faltan",
        ],
    ),
    (
        "app_open",
        &[
            "abre la aplicación",
            "lánzame este programa",
            "inicia el programa",
            "ponme esta aplicación en pantalla",
            "quiero abrir el programa",
            "enfoca esta aplicación",
        ],
    ),
    (
        "web_open",
        &[
            "abre esta página web",
            "llévame a ese sitio web",
            "entra a la página",
            "quiero entrar a ese sitio",
            "ponme esa página en el navegador",
        ],
    ),
    (
        OOD_LABEL,
        &[
            "explícame qué es un compilador",
            "cuál es la diferencia entre TCP y UDP",
            "ayúdame a resolver este ejercicio de matemáticas",
            "resúmeme el capítulo del libro",
            "qué opinas de este proyecto",
            "cómo puedo mejorar mi código en Python",
            "cuéntame un chiste",
            "quién ganó el partido de ayer",
            "traduce esta frase al inglés",
            "dame ideas para mi exposición",
            "redacta un mensaje formal para el profesor",
            "crea un archivo con el resumen de las clases",
            "revisa mis documentos y haz un plan de estudio",
            "qué significa este error en la terminal",
            "planifica mi tarde de estudio",
            "busca información sobre inteligencia artificial",
        ],
    ),
];

fn fold_nlu(text: &str) -> String {
    let mut stripped = String::with_capacity(text.len());
    for ch in text.nfd() {
        if !unicode_normalization::char::is_combining_mark(ch) {
            for lc in ch.to_lowercase() {
                stripped.push(lc);
            }
        }
    }
    let cleaned = FOLD_PUNCT_NLU_RE.replace_all(&stripped, " ");
    let trimmed = cleaned.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | '-'));
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_wake(text: &str) -> String {
    let folded = fold_nlu(text);
    let no_lead = STRIP_WAKE_LEAD_RE.replace(&folded, "");
    let no_tail = STRIP_WAKE_TAIL_RE.replace(no_lead.trim(), "");
    no_tail.trim().to_string()
}

pub fn prototype_hash() -> String {
    let mut sorted: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (k, v) in INTENT_PROTOTYPES {
        sorted.insert(*k, v.to_vec());
    }
    let payload = serde_json::to_vec(&sorted).unwrap_or_default();
    let digest = Sha256::digest(&payload);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..16].to_string()
}

/// Fast lexical pre-check before touching ONNX: reject long/negative/conceptual/academic requests.
pub fn passes_lexical_guard(text: &str) -> bool {
    let cleaned = strip_wake(text);
    if cleaned.is_empty() {
        return false;
    }
    let words_count = cleaned.split_whitespace().count();
    if !(2..=MAX_WORDS).contains(&words_count) {
        return false;
    }
    if PRE_REJECT_RE.is_match(&cleaned) {
        return false;
    }
    true
}

fn extract_entity(folded: &str) -> Option<(&'static str, Map<String, Value>)> {
    let tokens: Vec<&str> = folded.split_whitespace().collect();
    if tokens.is_empty() {
        return None;
    }
    let app_aliases = get_desktop_catalog().alias_map();
    let web = get_web_catalog();

    for n in [3usize, 2, 1] {
        if tokens.len() < n {
            continue;
        }
        for i in 0..=(tokens.len() - n) {
            let span = tokens[i..i + n].join(" ");
            if let Some(app_key) = app_aliases.get(&span) {
                let mut params = Map::new();
                params.insert("target".to_string(), Value::String(app_key.clone()));
                params.insert("new_window".to_string(), Value::Bool(false));
                return Some(("app_open", params));
            }
        }
    }

    for n in [3usize, 2, 1] {
        if tokens.len() < n {
            continue;
        }
        for i in 0..=(tokens.len() - n) {
            let span = tokens[i..i + n].join(" ");
            if let Some(site) = web.resolve(&span) {
                let mut params = Map::new();
                params.insert("site".to_string(), Value::String(site.key.clone()));
                params.insert("url".to_string(), Value::String(site.url.clone()));
                params.insert("name".to_string(), Value::String(site.name.clone()));
                return Some(("web_open", params));
            }
        }
    }

    None
}

fn default_params_for(label: &str) -> Option<(&'static str, Map<String, Value>)> {
    let (canon, val) = match label {
        "volume_up" => ("volume_step", json!({ "delta_pct": 5 })),
        "volume_down" => ("volume_step", json!({ "delta_pct": -5 })),
        "volume_mute" => ("volume_mute", json!({ "mute": true })),
        "brightness_up" => ("brightness_step", json!({ "delta_pct": 5 })),
        "brightness_down" => ("brightness_step", json!({ "delta_pct": -5 })),
        "agenda_day" => ("agenda_day", json!({ "day_offset": 0, "date_iso": "" })),
        "tasks_list" => ("tasks_list", json!({ "course": "", "only_today": false })),
        _ => return None,
    };
    match val {
        Value::Object(m) => Some((canon, m)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Minimal ONNX Runtime C API dynamic bindings via `libc::dlopen` (ORT 1.31.1)
// ---------------------------------------------------------------------------

const ORT_API_VERSION: u32 = 17;
const ORT_LOGGING_LEVEL_ERROR: c_int = 3;
const ORT_ENABLE_ALL: c_int = 99;
const ORT_ARENA_ALLOCATOR: c_int = 1;
const ORT_MEM_TYPE_DEFAULT: c_int = 0;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: c_int = 7;

#[repr(C)]
struct OrtApiBase {
    get_api: unsafe extern "C" fn(version: u32) -> *const *const c_void,
    get_version_string: unsafe extern "C" fn() -> *const c_char,
}

type FnOrtGetApiBase = unsafe extern "C" fn() -> *const OrtApiBase;
type FnGetErrorMessage = unsafe extern "C" fn(status: *const c_void) -> *const c_char;
type FnCreateEnv = unsafe extern "C" fn(
    log_severity: c_int,
    logid: *const c_char,
    out: *mut *mut c_void,
) -> *mut c_void;
type FnCreateSession = unsafe extern "C" fn(
    env: *const c_void,
    model_path: *const c_char,
    options: *const c_void,
    out: *mut *mut c_void,
) -> *mut c_void;
type FnRun = unsafe extern "C" fn(
    session: *mut c_void,
    run_options: *const c_void,
    input_names: *const *const c_char,
    inputs: *const *const c_void,
    input_len: usize,
    output_names: *const *const c_char,
    output_names_len: usize,
    outputs: *mut *mut c_void,
) -> *mut c_void;
type FnCreateSessionOptions = unsafe extern "C" fn(out: *mut *mut c_void) -> *mut c_void;
type FnSetGraphOpt = unsafe extern "C" fn(options: *mut c_void, level: c_int) -> *mut c_void;
type FnSetIntraOp = unsafe extern "C" fn(options: *mut c_void, threads: c_int) -> *mut c_void;
type FnSetInterOp = unsafe extern "C" fn(options: *mut c_void, threads: c_int) -> *mut c_void;
type FnSessionGetInputCount =
    unsafe extern "C" fn(session: *const c_void, out: *mut usize) -> *mut c_void;
type FnSessionGetInputName = unsafe extern "C" fn(
    session: *const c_void,
    index: usize,
    allocator: *mut c_void,
    value: *mut *mut c_char,
) -> *mut c_void;
type FnCreateTensorWithData = unsafe extern "C" fn(
    info: *const c_void,
    p_data: *mut c_void,
    p_data_len: usize,
    shape: *const i64,
    shape_len: usize,
    data_type: c_int,
    out: *mut *mut c_void,
) -> *mut c_void;
type FnGetTensorMutableData =
    unsafe extern "C" fn(value: *mut c_void, out: *mut *mut c_void) -> *mut c_void;
type FnGetTensorTypeAndShape =
    unsafe extern "C" fn(value: *const c_void, out: *mut *mut c_void) -> *mut c_void;
type FnGetDimensionsCount =
    unsafe extern "C" fn(info: *const c_void, out: *mut usize) -> *mut c_void;
type FnGetDimensions =
    unsafe extern "C" fn(info: *const c_void, dim_values: *mut i64, dim_values_len: usize) -> *mut c_void;
type FnCreateCpuMemoryInfo = unsafe extern "C" fn(
    alloc_type: c_int,
    mem_type: c_int,
    out: *mut *mut c_void,
) -> *mut c_void;
type FnAllocatorFree =
    unsafe extern "C" fn(allocator: *mut c_void, ptr: *mut c_void) -> *mut c_void;
type FnGetAllocatorDefault = unsafe extern "C" fn(out: *mut *mut c_void) -> *mut c_void;
type FnRelease = unsafe extern "C" fn(ptr: *mut c_void);

struct OrtFns {
    get_error_message: FnGetErrorMessage,
    create_env: FnCreateEnv,
    create_session: FnCreateSession,
    run: FnRun,
    create_session_options: FnCreateSessionOptions,
    set_graph_opt: FnSetGraphOpt,
    set_intra_op: FnSetIntraOp,
    set_inter_op: FnSetInterOp,
    session_get_input_count: FnSessionGetInputCount,
    session_get_input_name: FnSessionGetInputName,
    create_tensor_with_data: FnCreateTensorWithData,
    get_tensor_mutable_data: FnGetTensorMutableData,
    get_tensor_type_and_shape: FnGetTensorTypeAndShape,
    get_dimensions_count: FnGetDimensionsCount,
    get_dimensions: FnGetDimensions,
    create_cpu_memory_info: FnCreateCpuMemoryInfo,
    allocator_free: FnAllocatorFree,
    get_allocator_default: FnGetAllocatorDefault,
    release_env: FnRelease,
    release_status: FnRelease,
    release_memory_info: FnRelease,
    release_session: FnRelease,
    release_value: FnRelease,
    release_tensor_type_and_shape_info: FnRelease,
    release_session_options: FnRelease,
}

impl OrtFns {
    unsafe fn from_table(tbl: *const *const c_void) -> Self {
        unsafe {
            Self {
                get_error_message: std::mem::transmute(*tbl.add(2)),
                create_env: std::mem::transmute(*tbl.add(3)),
                create_session: std::mem::transmute(*tbl.add(7)),
                run: std::mem::transmute(*tbl.add(9)),
                create_session_options: std::mem::transmute(*tbl.add(10)),
                set_graph_opt: std::mem::transmute(*tbl.add(23)),
                set_intra_op: std::mem::transmute(*tbl.add(24)),
                set_inter_op: std::mem::transmute(*tbl.add(25)),
                session_get_input_count: std::mem::transmute(*tbl.add(30)),
                session_get_input_name: std::mem::transmute(*tbl.add(36)),
                create_tensor_with_data: std::mem::transmute(*tbl.add(49)),
                get_tensor_mutable_data: std::mem::transmute(*tbl.add(51)),
                get_dimensions_count: std::mem::transmute(*tbl.add(61)),
                get_dimensions: std::mem::transmute(*tbl.add(62)),
                get_tensor_type_and_shape: std::mem::transmute(*tbl.add(65)),
                create_cpu_memory_info: std::mem::transmute(*tbl.add(69)),
                allocator_free: std::mem::transmute(*tbl.add(76)),
                get_allocator_default: std::mem::transmute(*tbl.add(78)),
                release_env: std::mem::transmute(*tbl.add(92)),
                release_status: std::mem::transmute(*tbl.add(93)),
                release_memory_info: std::mem::transmute(*tbl.add(94)),
                release_session: std::mem::transmute(*tbl.add(95)),
                release_value: std::mem::transmute(*tbl.add(96)),
                release_tensor_type_and_shape_info: std::mem::transmute(*tbl.add(99)),
                release_session_options: std::mem::transmute(*tbl.add(100)),
            }
        }
    }

    unsafe fn check(&self, status: *mut c_void) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        unsafe {
            let msg_ptr = (self.get_error_message)(status);
            let msg = if msg_ptr.is_null() {
                "Unknown ONNX Runtime error".to_string()
            } else {
                CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
            };
            (self.release_status)(status);
            Err(msg)
        }
    }
}

struct OrtRuntimeSession {
    lib_handle: *mut c_void,
    fns: OrtFns,
    env: *mut c_void,
    opts: *mut c_void,
    sess: *mut c_void,
    mem_info: *mut c_void,
    has_token_type_ids: bool,
}

// SAFETY: OrtSession is thread-safe for concurrent Run() calls; we guard mutable lifecycle in OnnxSemanticMatcher.
unsafe impl Send for OrtRuntimeSession {}

impl OrtRuntimeSession {
    fn load(lib_path: &Path, model_path: &Path) -> Result<Self, String> {
        let lib_c = CString::new(lib_path.to_string_lossy().as_bytes())
            .map_err(|_| "Invalid libonnxruntime.so path".to_string())?;
        let model_c = CString::new(model_path.to_string_lossy().as_bytes())
            .map_err(|_| "Invalid model_quantized.onnx path".to_string())?;

        // SAFETY: dlopen/dlsym on a valid CString path to libonnxruntime.so.
        let lib_handle = unsafe { libc::dlopen(lib_c.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if lib_handle.is_null() {
            let err = unsafe {
                let p = libc::dlerror();
                if p.is_null() {
                    "dlopen failed".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(format!("No se pudo cargar {}: {err}", lib_path.display()));
        }

        let sym_name = CString::new("OrtGetApiBase").expect("valid CString");
        let sym_ptr = unsafe { libc::dlsym(lib_handle, sym_name.as_ptr()) };
        if sym_ptr.is_null() {
            unsafe { libc::dlclose(lib_handle) };
            return Err("Símbolo OrtGetApiBase no encontrado en libonnxruntime.so".to_string());
        }

        let get_api_base: FnOrtGetApiBase = unsafe { std::mem::transmute(sym_ptr) };
        let base_ptr = unsafe { get_api_base() };
        if base_ptr.is_null() {
            unsafe { libc::dlclose(lib_handle) };
            return Err("OrtGetApiBase retornó NULL".to_string());
        }
        let api_table = unsafe { ((*base_ptr).get_api)(ORT_API_VERSION) };
        if api_table.is_null() {
            unsafe { libc::dlclose(lib_handle) };
            return Err(format!(
                "OrtApiBase::GetApi({ORT_API_VERSION}) retornó NULL"
            ));
        }

        let fns = unsafe { OrtFns::from_table(api_table) };

        let mut env: *mut c_void = ptr::null_mut();
        let mut opts: *mut c_void = ptr::null_mut();
        let mut sess: *mut c_void = ptr::null_mut();
        let mut mem_info: *mut c_void = ptr::null_mut();

        let init_res: Result<bool, String> = (|| unsafe {
            let logid = CString::new("carlos-nlu").expect("valid CString");
            fns.check((fns.create_env)(ORT_LOGGING_LEVEL_ERROR, logid.as_ptr(), &mut env))?;
            fns.check((fns.create_session_options)(&mut opts))?;
            fns.check((fns.set_intra_op)(opts, 4))?;
            fns.check((fns.set_inter_op)(opts, 1))?;
            fns.check((fns.set_graph_opt)(opts, ORT_ENABLE_ALL))?;
            fns.check((fns.create_session)(env, model_c.as_ptr(), opts, &mut sess))?;
            fns.check((fns.create_cpu_memory_info)(
                ORT_ARENA_ALLOCATOR,
                ORT_MEM_TYPE_DEFAULT,
                &mut mem_info,
            ))?;

            let mut in_count: usize = 0;
            fns.check((fns.session_get_input_count)(sess, &mut in_count))?;
            let mut alloc: *mut c_void = ptr::null_mut();
            fns.check((fns.get_allocator_default)(&mut alloc))?;

            let mut has_tt = false;
            for i in 0..in_count {
                let mut name_ptr: *mut c_char = ptr::null_mut();
                fns.check((fns.session_get_input_name)(sess, i, alloc, &mut name_ptr))?;
                if !name_ptr.is_null() {
                    if CStr::from_ptr(name_ptr).to_str() == Ok("token_type_ids") {
                        has_tt = true;
                    }
                    let _ = (fns.allocator_free)(alloc, name_ptr as *mut c_void);
                }
            }
            Ok(has_tt)
        })();

        match init_res {
            Ok(has_token_type_ids) => Ok(Self {
                lib_handle,
                fns,
                env,
                opts,
                sess,
                mem_info,
                has_token_type_ids,
            }),
            Err(e) => {
                unsafe {
                    if !mem_info.is_null() {
                        (fns.release_memory_info)(mem_info);
                    }
                    if !sess.is_null() {
                        (fns.release_session)(sess);
                    }
                    if !opts.is_null() {
                        (fns.release_session_options)(opts);
                    }
                    if !env.is_null() {
                        (fns.release_env)(env);
                    }
                    libc::dlclose(lib_handle);
                }
                Err(e)
            }
        }
    }

    fn run_embeddings(
        &self,
        batch_size: usize,
        seq_len: usize,
        input_ids: &mut [i64],
        attention_mask: &mut [i64],
    ) -> Result<Array2<f32>, String> {
        let shape = [batch_size as i64, seq_len as i64];
        let byte_len = batch_size * seq_len * std::mem::size_of::<i64>();
        let mut token_type_ids = if self.has_token_type_ids {
            vec![0i64; batch_size * seq_len]
        } else {
            Vec::new()
        };

        let c_input_ids = CString::new("input_ids").expect("valid CString");
        let c_attn = CString::new("attention_mask").expect("valid CString");
        let c_tt = CString::new("token_type_ids").expect("valid CString");
        let c_out = CString::new("last_hidden_state").expect("valid CString");

        let mut v_ids: *mut c_void = ptr::null_mut();
        let mut v_mask: *mut c_void = ptr::null_mut();
        let mut v_tt: *mut c_void = ptr::null_mut();
        let mut v_out: *mut c_void = ptr::null_mut();

        let res: Result<Array2<f32>, String> = (|| unsafe {
            self.fns.check((self.fns.create_tensor_with_data)(
                self.mem_info,
                input_ids.as_mut_ptr() as *mut c_void,
                byte_len,
                shape.as_ptr(),
                shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut v_ids,
            ))?;
            self.fns.check((self.fns.create_tensor_with_data)(
                self.mem_info,
                attention_mask.as_mut_ptr() as *mut c_void,
                byte_len,
                shape.as_ptr(),
                shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut v_mask,
            ))?;

            let mut in_names: Vec<*const c_char> = vec![c_input_ids.as_ptr(), c_attn.as_ptr()];
            let mut in_vals: Vec<*const c_void> = vec![v_ids as *const c_void, v_mask as *const c_void];

            if self.has_token_type_ids {
                self.fns.check((self.fns.create_tensor_with_data)(
                    self.mem_info,
                    token_type_ids.as_mut_ptr() as *mut c_void,
                    byte_len,
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut v_tt,
                ))?;
                in_names.push(c_tt.as_ptr());
                in_vals.push(v_tt as *const c_void);
            }

            let out_names = [c_out.as_ptr()];
            let mut out_vals = [ptr::null_mut::<c_void>()];

            self.fns.check((self.fns.run)(
                self.sess,
                ptr::null(),
                in_names.as_ptr(),
                in_vals.as_ptr(),
                in_names.len(),
                out_names.as_ptr(),
                1,
                out_vals.as_mut_ptr(),
            ))?;
            v_out = out_vals[0];

            let mut info: *mut c_void = ptr::null_mut();
            self.fns.check((self.fns.get_tensor_type_and_shape)(v_out, &mut info))?;
            let mut ndims: usize = 0;
            let dim_res = self.fns.check((self.fns.get_dimensions_count)(info, &mut ndims));
            let mut dims = vec![0i64; ndims];
            let dims_res = if dim_res.is_ok() {
                self.fns
                    .check((self.fns.get_dimensions)(info, dims.as_mut_ptr(), ndims))
            } else {
                dim_res
            };
            (self.fns.release_tensor_type_and_shape_info)(info);
            dims_res?;

            if dims.len() != 3 || dims[0] as usize != batch_size || dims[1] as usize != seq_len {
                return Err(format!("Forma inesperada de salida ONNX: {dims:?}"));
            }
            let hidden = dims[2] as usize;

            let mut data_ptr: *mut c_void = ptr::null_mut();
            self.fns
                .check((self.fns.get_tensor_mutable_data)(v_out, &mut data_ptr))?;
            let flat = std::slice::from_raw_parts(
                data_ptr as *const f32,
                batch_size * seq_len * hidden,
            );

            // Mean-pooling with attention mask + L2 normalization
            let mut pooled = Array2::<f32>::zeros((batch_size, hidden));
            for b in 0..batch_size {
                let mut mask_sum = 0.0f32;
                for t in 0..seq_len {
                    let m = attention_mask[b * seq_len + t] as f32;
                    if m > 0.0 {
                        mask_sum += m;
                        let base = (b * seq_len + t) * hidden;
                        for h in 0..hidden {
                            pooled[[b, h]] += flat[base + h] * m;
                        }
                    }
                }
                let denom = mask_sum.max(1e-9);
                let mut norm_sq = 0.0f32;
                for h in 0..hidden {
                    let val = pooled[[b, h]] / denom;
                    pooled[[b, h]] = val;
                    norm_sq += val * val;
                }
                let norm = norm_sq.sqrt().max(1e-9);
                for h in 0..hidden {
                    pooled[[b, h]] /= norm;
                }
            }

            Ok(pooled)
        })();

        unsafe {
            if !v_out.is_null() {
                (self.fns.release_value)(v_out);
            }
            if !v_tt.is_null() {
                (self.fns.release_value)(v_tt);
            }
            if !v_mask.is_null() {
                (self.fns.release_value)(v_mask);
            }
            if !v_ids.is_null() {
                (self.fns.release_value)(v_ids);
            }
        }

        res
    }
}

impl Drop for OrtRuntimeSession {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_info.is_null() {
                (self.fns.release_memory_info)(self.mem_info);
            }
            if !self.sess.is_null() {
                (self.fns.release_session)(self.sess);
            }
            if !self.opts.is_null() {
                (self.fns.release_session_options)(self.opts);
            }
            if !self.env.is_null() {
                (self.fns.release_env)(self.env);
            }
            if !self.lib_handle.is_null() {
                libc::dlclose(self.lib_handle);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Binary prototype embedding cache (`prototypes_rs_<hash>.bin`)
// Format: magic "CNLU" (4B) | rows u32 LE | cols u32 LE | f32 LE data
// ---------------------------------------------------------------------------

const CACHE_MAGIC: &[u8; 4] = b"CNLU";

fn load_proto_cache(path: &Path, expected_rows: usize) -> Option<Array2<f32>> {
    let bytes = fs::read(path).ok()?;
    if bytes.len() < 12 || &bytes[0..4] != CACHE_MAGIC {
        return None;
    }
    let rows = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let cols = u32::from_le_bytes(bytes[8..12].try_into().ok()?) as usize;
    if rows != expected_rows || cols == 0 {
        return None;
    }
    let expected_bytes = 12usize.checked_add(rows.checked_mul(cols)?.checked_mul(4)?)?;
    if bytes.len() != expected_bytes {
        return None;
    }
    let mut data = Vec::with_capacity(rows * cols);
    for chunk in bytes[12..].chunks_exact(4) {
        data.push(f32::from_le_bytes(chunk.try_into().ok()?));
    }
    Array2::from_shape_vec((rows, cols), data).ok()
}

fn save_proto_cache(path: &Path, mat: &Array2<f32>) {
    let (rows, cols) = mat.dim();
    let mut buf = Vec::with_capacity(12 + rows * cols * 4);
    buf.extend_from_slice(CACHE_MAGIC);
    buf.extend_from_slice(&(rows as u32).to_le_bytes());
    buf.extend_from_slice(&(cols as u32).to_le_bytes());
    for &val in mat.iter() {
        buf.extend_from_slice(&val.to_le_bytes());
    }
    let _ = atomic_write_0600(path, &buf);
}

// ---------------------------------------------------------------------------
// OnnxSemanticMatcher
// ---------------------------------------------------------------------------

pub struct OnnxSemanticMatcher {
    pub model_dir: PathBuf,
    pub lib_path: PathBuf,
    pub min_score: f32,
    pub min_margin: f32,
    pub min_ood_margin: f32,
    pub sensitive_min_score: f32,
    session: Option<OrtRuntimeSession>,
    tokenizer: Option<Tokenizer>,
    proto_labels: Vec<&'static str>,
    proto_texts: Vec<&'static str>,
    proto_matrix: Option<Array2<f32>>,
}

impl Default for OnnxSemanticMatcher {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl OnnxSemanticMatcher {
    pub fn new(model_dir: Option<PathBuf>, lib_path: Option<PathBuf>) -> Self {
        let resolved_model = model_dir.unwrap_or_else(|| {
            env::var("CARLOS_NLU_MODEL_DIR")
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(default_model_dir)
        });
        let resolved_lib = lib_path.unwrap_or_else(|| {
            env::var("CARLOS_ORT_LIB")
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(default_ort_lib_path)
        });

        Self {
            model_dir: resolved_model,
            lib_path: resolved_lib,
            min_score: 0.868,
            min_margin: 0.008,
            min_ood_margin: 0.030,
            sensitive_min_score: 0.900,
            session: None,
            tokenizer: None,
            proto_labels: Vec::new(),
            proto_texts: Vec::new(),
            proto_matrix: None,
        }
    }

    pub fn is_available(&self) -> bool {
        self.model_dir.join("model_quantized.onnx").is_file()
            && self.model_dir.join("tokenizer.json").is_file()
            && self.lib_path.is_file()
    }

    pub fn is_loaded(&self) -> bool {
        self.session.is_some() && self.tokenizer.is_some() && self.proto_matrix.is_some()
    }

    /// Drop ONNX Runtime session, tokenizer, and prototype matrix to reclaim RAM after idle timeout.
    pub fn unload(&mut self) {
        self.session = None;
        self.tokenizer = None;
        self.proto_matrix = None;
    }

    pub fn ensure_loaded(&mut self) -> Result<(), String> {
        if self.is_loaded() {
            return Ok(());
        }

        let tok_path = self.model_dir.join("tokenizer.json");
        let onnx_path = self.model_dir.join("model_quantized.onnx");
        if !tok_path.is_file() || !onnx_path.is_file() {
            return Err(format!(
                "Modelo ONNX NLU no encontrado en {}",
                self.model_dir.display()
            ));
        }

        let mut tok = Tokenizer::from_file(&tok_path)
            .map_err(|e| format!("Error cargando tokenizer.json: {e}"))?;
        tok.with_truncation(Some(TruncationParams {
            max_length: 96,
            ..Default::default()
        }))
        .map_err(|e| format!("Error configurando truncation: {e}"))?;
        tok.with_padding(Some(PaddingParams {
            strategy: PaddingStrategy::BatchLongest,
            direction: PaddingDirection::Right,
            pad_id: 1,
            pad_token: "<pad>".to_string(),
            ..Default::default()
        }));

        let session = OrtRuntimeSession::load(&self.lib_path, &onnx_path)?;

        let mut labels = Vec::new();
        let mut texts = Vec::new();
        for (intent_name, phrases) in INTENT_PROTOTYPES {
            for phrase in *phrases {
                labels.push(*intent_name);
                texts.push(*phrase);
            }
        }

        let cache_path = self
            .model_dir
            .join(format!("prototypes_rs_{}.bin", prototype_hash()));

        self.tokenizer = Some(tok);
        self.session = Some(session);
        self.proto_labels = labels;
        self.proto_texts = texts;

        if let Some(mat) = load_proto_cache(&cache_path, self.proto_texts.len()) {
            self.proto_matrix = Some(mat);
            return Ok(());
        }

        let passages: Vec<String> = self
            .proto_texts
            .iter()
            .map(|t| format!("passage: {t}"))
            .collect();
        let mat = self.embed_batch(&passages)?;
        save_proto_cache(&cache_path, &mat);
        self.proto_matrix = Some(mat);
        Ok(())
    }

    fn embed_batch(&self, texts: &[String]) -> Result<Array2<f32>, String> {
        let tok = self
            .tokenizer
            .as_ref()
            .ok_or_else(|| "Tokenizer no cargado".to_string())?;
        let sess = self
            .session
            .as_ref()
            .ok_or_else(|| "Sesión ONNX no cargada".to_string())?;

        let inputs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
        let encodings = tok
            .encode_batch(inputs, true)
            .map_err(|e| format!("Error en encode_batch: {e}"))?;

        let batch_size = encodings.len();
        let seq_len = encodings.first().map(|e| e.len()).unwrap_or(0);
        if batch_size == 0 || seq_len == 0 {
            return Err("Batch vacío para embeddings".to_string());
        }

        let mut input_ids = Vec::with_capacity(batch_size * seq_len);
        let mut attention_mask = Vec::with_capacity(batch_size * seq_len);
        for enc in &encodings {
            for &id in enc.get_ids() {
                input_ids.push(id as i64);
            }
            for &m in enc.get_attention_mask() {
                attention_mask.push(m as i64);
            }
        }

        sess.run_embeddings(batch_size, seq_len, &mut input_ids, &mut attention_mask)
    }

    pub fn match_text(&mut self, text: &str) -> Result<Option<SemanticMatch>, String> {
        if !passes_lexical_guard(text) {
            return Ok(None);
        }
        self.ensure_loaded()?;

        let cleaned = strip_wake(text);
        let entity = extract_entity(&cleaned);

        let mut query_for_embed = cleaned.clone();
        if let Some((ent_kind, ref ent_params)) = entity {
            let target_raw = ent_params
                .get("target")
                .or_else(|| ent_params.get("site"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let target_word = fold_nlu(target_raw);
            if !target_word.is_empty() {
                let pat = format!(r"\b{}\b", regex::escape(&target_word));
                if let Ok(re) = Regex::new(&pat) {
                    let repl = if ent_kind == "app_open" {
                        "aplicacion"
                    } else {
                        "pagina web"
                    };
                    let masked = re.replace_all(&cleaned, repl);
                    if !masked.trim().is_empty() {
                        query_for_embed = masked.into_owned();
                    }
                }
            }
        }

        let q_batch = self.embed_batch(&[format!("query: {query_for_embed}")])?;
        let q_vec: ArrayView1<f32> = q_batch.row(0);
        let proto_mat = self
            .proto_matrix
            .as_ref()
            .ok_or_else(|| "Matriz de prototipos no cargada".to_string())?;
        let sims = proto_mat.dot(&q_vec);

        let mut best_per_label: HashMap<&'static str, (f32, &'static str)> = HashMap::new();
        for (idx, &label) in self.proto_labels.iter().enumerate() {
            if ENTITY_ACTIONS.contains(label) && entity.is_none() {
                continue;
            }
            let score = sims[idx];
            best_per_label
                .entry(label)
                .and_modify(|prev| {
                    if score > prev.0 {
                        *prev = (score, self.proto_texts[idx]);
                    }
                })
                .or_insert((score, self.proto_texts[idx]));
        }

        let ood_score = best_per_label
            .get(OOD_LABEL)
            .map(|(s, _)| *s)
            .unwrap_or(0.0);

        let mut ranked: Vec<(&'static str, f32, &'static str)> = best_per_label
            .into_iter()
            .filter(|(lbl, _)| *lbl != OOD_LABEL)
            .map(|(lbl, (sc, proto))| (lbl, sc, proto))
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let Some(&(best_label, best_score, _best_proto)) = ranked.first() else {
            return Ok(None);
        };
        let second_score = ranked.get(1).map(|item| item.1).unwrap_or(0.0);
        let margin = best_score - second_score;
        let ood_margin = best_score - ood_score;

        if ood_margin < self.min_ood_margin {
            return Ok(None);
        }

        let threshold = if SENSITIVE_ACTIONS.contains(best_label) {
            self.sensitive_min_score
        } else {
            self.min_score
        };
        if best_score < threshold || margin < self.min_margin {
            return Ok(None);
        }

        let rounded_score = (best_score * 10_000.0).round() / 10_000.0;

        if ENTITY_ACTIONS.contains(best_label) {
            let Some((ent_action, ent_params)) = entity else {
                return Ok(None);
            };
            let final_intent = if best_label == "web_open" && ent_action == "app_open" {
                "app_open"
            } else {
                ent_action
            };
            return Ok(Some(SemanticMatch {
                intent: final_intent.to_string(),
                score: rounded_score,
                params: ent_params,
            }));
        }

        if let Some((canon_action, mut params)) = default_params_for(best_label) {
            if best_label == "agenda_day" && cleaned.contains("manana") {
                params.insert("day_offset".to_string(), Value::from(1));
            }
            return Ok(Some(SemanticMatch {
                intent: canon_action.to_string(),
                score: rounded_score,
                params,
            }));
        }

        Ok(Some(SemanticMatch {
            intent: best_label.to_string(),
            score: rounded_score,
            params: Map::new(),
        }))
    }
}
