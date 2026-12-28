//! CLI principal ultrarrápido `carlos-ctl` (< 2 ms arranque).
//!
//! Unifica el acceso desde terminal y scripts a NLU, documentos, escritorio, almacenamiento, IA e integraciones universitarias.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_ai::gemini;
use carlos_ai::jobs::BackgroundJobRunner;
use carlos_ai::router::IntentRouter;
use carlos_ai::tts;
use carlos_audio::stt;
use carlos_desktop::executor as desktop_exec;
use carlos_desktop::tabs;
use carlos_nlu::normalizer;
use carlos_nlu::onnx_nlu::OnnxSemanticMatcher;
use carlos_nlu::rules;
use carlos_storage::agenda::{AgendaRepository, CarlosCalRepository, HandlerRegistry};
use carlos_storage::memory::ConversationMemory;
use carlos_storage::reminders;
use carlos_types::{ActionResult, CoordinationResult, IntentResult, IntentStep};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

fn query_carlosd(req: &Value) -> Option<Value> {
    // SAFETY: getuid is always safe.
    let uid = unsafe { libc::getuid() };
    let name = format!("carlosd-{uid}");
    let addr = SocketAddr::from_abstract_name(name.as_bytes()).ok()?;
    let mut stream = UnixStream::connect_addr(&addr).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let payload = serde_json::to_string(req).ok()?;
    writeln!(stream, "{payload}").ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

fn cmd_ping() -> i32 {
    match query_carlosd(&json!({ "op": "ping" })) {
        Some(v) => {
            println!("{v}");
            0
        }
        None => {
            eprintln!("carlosd no está activo.");
            1
        }
    }
}

fn cmd_control(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("Uso: carlos-ctl control <register|clear|is_cancelled|cancel|dismiss-notice> <state_dir> ...");
        return 2;
    }
    match args[0].as_str() {
        "register" => {
            if args.len() != 4 && args.len() != 5 {
                return 2;
            }
            let Ok(pid) = args[3].parse::<i32>() else { return 2 };
            let route = args.get(4).map(String::as_str).unwrap_or("agy");
            if carlos_control::register(Path::new(&args[1]), &args[2], pid, route).is_ok() {
                0
            } else {
                1
            }
        }
        "clear" => {
            if args.len() != 3 {
                return 2;
            }
            carlos_control::clear(Path::new(&args[1]), &args[2]);
            0
        }
        "is_cancelled" | "is-cancelled" => {
            if args.len() != 3 {
                return 2;
            }
            if carlos_control::is_cancelled(Path::new(&args[1]), &args[2]) { 0 } else { 1 }
        }
        "cancel" => {
            if args.len() != 2 {
                return 2;
            }
            carlos_control::cancel(Path::new(&args[1]));
            0
        }
        "dismiss-notice" | "dismiss_notice" => {
            if args.len() != 2 {
                return 2;
            }
            carlos_control::dismiss_notice(Path::new(&args[1]));
            0
        }
        _ => 2,
    }
}

fn cmd_extract(args: &[String]) -> i32 {
    if args.len() != 1 {
        eprintln!("Uso: carlos-ctl extract <archivo>");
        return 2;
    }
    match carlos_docs::extract_file(Path::new(&args[0])) {
        Ok(res) => {
            print!("{}", res.text);
            if !res.text.is_empty() && !res.text.ends_with('\n') {
                println!();
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_normalizer(args: &[String]) -> i32 {
    if args.len() == 1 && args[0] == "--prompt" {
        let courses = CarlosCalRepository::new(None, None, None)
            .get_known_courses()
            .unwrap_or_default();
        println!("{}", normalizer::build_stt_prompt(&courses));
        return 0;
    }
    if args.is_empty() {
        eprintln!("Uso: carlos-ctl normalizer [--prompt | <texto>]");
        return 2;
    }
    let text = args.join(" ");
    println!("{}", normalizer::normalize_for_routing(&text));
    0
}

fn cmd_intenciones(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut rest = args;
    if let Some(first) = rest.first() {
        if first == "--json" {
            as_json = true;
            rest = &rest[1..];
        }
    }
    if rest.is_empty() {
        return 2;
    }
    let text = rest.join(" ");
    let intent = rules::classify(&text);
    if as_json {
        println!("{}", serde_json::to_string(&intent).unwrap_or_default());
    } else {
        println!("{} {}", intent.estado, intent.accion);
    }
    0
}

fn try_semantic_nlu(text: &str) -> Option<IntentResult> {
    if std::env::var("CARLOS_ENABLE_SEMANTIC_NLU").ok().as_deref() != Some("1") {
        return None;
    }
    let m_opt = if let Some(resp) = query_carlosd(&json!({ "op": "nlu_semantic", "text": text })) {
        resp.get("match")
            .and_then(|v| serde_json::from_value::<carlos_types::SemanticMatch>(v.clone()).ok())
    } else {
        let mut matcher = OnnxSemanticMatcher::new(None, None);
        matcher.match_text(text).ok().flatten()
    };
    let m = m_opt?;
    Some(IntentResult {
        estado: "reconocida".into(),
        pasos: vec![IntentStep {
            ruta: "local".into(),
            accion: m.intent.clone(),
            params: m.params,
        }],
        aclaracion: String::new(),
        accion: m.intent,
        argumento: String::new(),
    })
}

fn dispatch_intent_local(intent: &IntentResult) -> ActionResult {
    if intent.estado == "reconocida" {
        if let Some(step) = intent.pasos.first() {
            let act = step.accion.as_str();
            if act.starts_with("agenda_") || act.starts_with("tasks_") {
                let reg = HandlerRegistry::build_default(None);
                if let Some(res) = reg.dispatch(act, &step.params) {
                    return res;
                }
            }
            if act.starts_with("reminder") || act.starts_with("focus") || act == "reminders_list" {
                return reminders::handle_reminders_action(act, &step.params);
            }
        }
    }
    desktop_exec::safe_execute(intent)
}

fn maybe_dismiss_notice(res: &mut ActionResult) {
    if !res.cerrar_notice {
        return;
    }
    let Ok(state_raw) = std::env::var("ASISTENTE_STATE") else { return };
    let state_dir = PathBuf::from(state_raw.trim());
    let notice_file = state_dir.join("notice.id");
    if let Ok(meta) = std::fs::metadata(&notice_file) {
        if meta.len() > 0 {
            res.notice_dismissed = carlos_control::dismiss_notice(&state_dir);
        }
    }
}

fn cmd_acciones(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut rest = args;
    if let Some(first) = rest.first() {
        if first == "--json" {
            as_json = true;
            rest = &rest[1..];
        }
    }
    if rest.is_empty() {
        return 2;
    }
    let text = rest.join(" ");
    let mut intent = rules::classify(&text);
    if intent.estado == "desconocida" {
        if let Some(sem) = try_semantic_nlu(&text) {
            intent = sem;
        } else {
            return 3;
        }
    }
    let mut result = dispatch_intent_local(&intent);
    maybe_dismiss_notice(&mut result);
    if as_json {
        println!("{}", serde_json::to_string(&result).unwrap_or_default());
    } else {
        println!("{}", result.estado);
        if !result.mensaje_voz.is_empty() {
            println!("{}", result.mensaje_voz);
        }
    }
    0
}

fn cmd_router(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut rest = args;
    if let Some(first) = rest.first() {
        if first == "--json" {
            as_json = true;
            rest = &rest[1..];
        }
    }
    if rest.is_empty() {
        return 2;
    }
    let courses = CarlosCalRepository::new(None, None, None)
            .get_known_courses()
            .unwrap_or_default();
    let router = if courses.is_empty() {
        IntentRouter::default()
    } else {
        IntentRouter::new(courses)
    };
    let decision = router.route(&rest.join(" "));
    if as_json {
        println!("{}", serde_json::to_string(&decision).unwrap_or_default());
    } else {
        println!("{}", decision.route);
    }
    0
}

fn cmd_coordinator(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut no_semantic = false;
    let mut words = Vec::new();
    for a in args {
        match a.as_str() {
            "--json" => as_json = true,
            "--no-semantic" => no_semantic = true,
            _ => words.push(a.clone()),
        }
    }
    if words.is_empty() {
        return 2;
    }
    let text = words.join(" ");
    let normalized = normalizer::normalize_for_routing(&text);
    let mut intent = rules::classify(&normalized);
    if intent.estado == "desconocida" && !no_semantic {
        if let Some(sem) = try_semantic_nlu(&normalized) {
            intent = sem;
        }
    }
    let coord = if intent.estado != "desconocida" {
        let act = dispatch_intent_local(&intent);
        CoordinationResult {
            status: act.estado,
            message: act.mensaje_voz,
            route: "local".into(),
            job_id: String::new(),
        }
    } else {
        let dec = IntentRouter::default().route(&normalized);
        CoordinationResult {
            status: "delegar".into(),
            message: String::new(),
            route: dec.route,
            job_id: String::new(),
        }
    };
    if as_json {
        println!("{}", serde_json::to_string(&coord).unwrap_or_default());
    } else {
        println!("{} {}", coord.status, coord.route);
    }
    0
}

fn cmd_jobs(args: &[String]) -> i32 {
    let runner = BackgroundJobRunner::new();
    if args.len() == 3 && args[0] == "run-worker" {
        return match runner.run_worker(Path::new(&args[1]), &args[2]) {
            Ok(rec) if rec.status == "completed" => 0,
            _ => 1,
        };
    }
    if args.len() == 2 && args[0] == "status" {
        println!("{}", runner.format_status(Path::new(&args[1])));
        return 0;
    }
    if args.len() >= 3 && args[0] == "start" {
        let state_dir = Path::new(&args[1]);
        let prompt = args[2..].join(" ");
        let needs_drive = std::env::var("CARLOS_JOB_NEEDS_DRIVE").ok().as_deref() == Some("1");
        match runner.start_job(state_dir, &prompt, "", needs_drive, false) {
            Ok(rec) => {
                println!("{}", serde_json::to_string(&rec).unwrap_or_default());
                return if rec.status == "failed" { 1 } else { 0 };
            }
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    }
    2
}

fn cmd_stt(args: &[String]) -> i32 {
    let mut as_json = false;
    let mut auto_hybrid: Option<bool> = None;
    let mut url: Option<String> = None;
    let mut model: Option<PathBuf> = None;
    let mut prompt = stt::DEFAULT_PROMPT.to_string();
    let mut wav_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => as_json = true,
            "--hybrid" => auto_hybrid = Some(true),
            "--no-hybrid" => auto_hybrid = Some(false),
            "--url" if i + 1 < args.len() => {
                i += 1;
                url = Some(args[i].clone());
            }
            "--model" if i + 1 < args.len() => {
                i += 1;
                model = Some(PathBuf::from(&args[i]));
            }
            "--prompt" if i + 1 < args.len() => {
                i += 1;
                prompt = args[i].clone();
            }
            other if !other.starts_with('-') && wav_path.is_none() => {
                wav_path = Some(PathBuf::from(other));
            }
            _ => return 2,
        }
        i += 1;
    }

    let Some(wav) = wav_path else { return 2 };
    let t0 = Instant::now();
    match stt::transcribe_file(&wav, url.as_deref(), model.as_deref(), &prompt, auto_hybrid) {
        Ok((text, backend)) => {
            let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
            if as_json {
                println!("{}", json!({ "text": text, "backend": backend, "elapsed_ms": elapsed_ms }));
            } else {
                println!("{text}");
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn cmd_gemini() -> i32 {
    let mut raw = String::new();
    if io::stdin().read_to_string(&mut raw).is_err() {
        return 1;
    }
    let Ok(val) = serde_json::from_str::<Value>(&raw) else { return 1 };
    let prompt = val.get("prompt").and_then(Value::as_str).unwrap_or("");
    let context = val.get("context").and_then(Value::as_str).unwrap_or("");
    let state_dir = std::env::var("CARLOS_STATE_DIR").ok().map(PathBuf::from);
    let req_id = std::env::var("CARLOS_REQ_ID").ok();
    let spoken = std::env::var("CARLOS_GEMINI_PHRASES").ok().as_deref() == Some("1");

    match gemini::stream_agy_phrases(
        prompt,
        context,
        state_dir.as_deref(),
        req_id.as_deref(),
        |phrase| {
            if spoken {
                println!("{phrase}");
            } else {
                print!("{phrase} ");
            }
            let _ = io::stdout().flush();
        },
    ) {
        Ok(_) => 0,
        Err(code) => code,
    }
}

fn cmd_memoria(args: &[String]) -> i32 {
    let mem = ConversationMemory::new(None);
    match mem.run_cli(args) {
        Ok(out) => {
            if !out.is_empty() {
                println!("{out}");
            }
            0
        }
        Err((code, msg)) => {
            if !msg.is_empty() {
                eprintln!("{msg}");
            }
            code
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Uso: carlos-ctl <control|extract|normalizer|intenciones|acciones|router|coordinator|jobs|stt|gemini|memoria|tabs-host|universidad|reuniones|tts-clean|ping> ...");
        return ExitCode::from(2);
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    let code = match sub {
        "ping" => cmd_ping(),
        "control" => cmd_control(rest),
        "extract" => cmd_extract(rest),
        "normalizer" => cmd_normalizer(rest),
        "intenciones" => cmd_intenciones(rest),
        "acciones" => cmd_acciones(rest),
        "router" => cmd_router(rest),
        "coordinator" => cmd_coordinator(rest),
        "jobs" => cmd_jobs(rest),
        "stt" => cmd_stt(rest),
        "gemini" => cmd_gemini(),
        "memoria" => cmd_memoria(rest),
        "tabs-host" => if tabs::serve_native_host(None).is_ok() { 0 } else { 1 },
        "universidad" => carlos_uni::cli::run_cli(rest),
        "reuniones" => {
            let mut full = vec!["reuniones-validar".to_string()];
            full.extend_from_slice(rest);
            carlos_uni::cli::run_cli(&full)
        }
        "tts-clean" => {
            println!("{}", tts::filter_text_for_speech(&rest.join(" ")));
            0
        }
        _ => {
            eprintln!("carlos-ctl: subcomando desconocido: {sub}");
            2
        }
    };
    ExitCode::from(code as u8)
}
