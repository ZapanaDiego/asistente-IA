//! Punto de entrada CLI compatible con `carlos-universidad`.
//!
//! Expone los subcomandos de consulta y descarga de solo lectura sobre la cuenta universitaria en formato JSON y texto.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use crate::calendar::{agenda_sync, google_calendar};
use crate::classroom::{classroom, download_classroom, today_tasks};
use crate::gmail::{
    MailFilterConfig, MailQueryBuilder, both_services, download_gmail, download_gmail_message,
    estado, gmail, gmail_deep_search, gmail_important, gmail_thread, meetings, spoken_status,
    sync_mail_index, unread_count,
};
use crate::meetings_validator::{MeetingsValidatorOptions, validate_and_process_meetings};
use crate::oauth::{UniConfig, authorize, verified_token};
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchArgs {
    pub query: String,
    pub profile: String,
    pub limit: usize,
    pub days: Option<i64>,
    pub top: usize,
    pub has_attachment: bool,
    pub unread_only: bool,
    pub local_only: bool,
    pub with_body: bool,
}

pub fn parse_search_args(
    args: &[String],
    default_profile: &str,
    default_limit: usize,
    default_days: Option<i64>,
    default_top: usize,
) -> Result<SearchArgs, String> {
    let mut profile = default_profile.to_string();
    let mut limit = default_limit;
    let mut days = default_days;
    let mut top = default_top;
    let mut has_attachment = false;
    let mut unread_only = false;
    let mut local_only = false;
    let mut with_body = false;
    let mut positional: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--perfil" if i + 1 < args.len() => {
                profile = args[i + 1].clone();
                i += 2;
            }
            "--limite" if i + 1 < args.len() => {
                limit = args[i + 1]
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para --limite: {}", args[i + 1]))?;
                i += 2;
            }
            "--dias" if i + 1 < args.len() => {
                days = Some(
                    args[i + 1]
                        .parse::<i64>()
                        .map_err(|_| format!("Valor inválido para --dias: {}", args[i + 1]))?,
                );
                i += 2;
            }
            "--top" if i + 1 < args.len() => {
                top = args[i + 1]
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para --top: {}", args[i + 1]))?;
                i += 2;
            }
            "--adjuntos" => {
                has_attachment = true;
                i += 1;
            }
            "--no-leidos" => {
                unread_only = true;
                i += 1;
            }
            "--local" => {
                local_only = true;
                i += 1;
            }
            "--con-cuerpo" => {
                with_body = true;
                i += 1;
            }
            other => {
                positional.push(other.to_string());
                i += 1;
            }
        }
    }

    Ok(SearchArgs {
        query: positional.join(" ").trim().to_string(),
        profile,
        limit,
        days,
        top,
        has_attachment,
        unread_only,
        local_only,
        with_body,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadArgs {
    pub positional: Vec<String>,
    pub dest: PathBuf,
    pub limit: usize,
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/home/usuario"));
        return home.join(rest);
    }
    if raw == "~" {
        return std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/home/usuario"));
    }
    PathBuf::from(raw)
}

pub fn parse_download_args(args: &[String], default_dest: PathBuf) -> Result<DownloadArgs, String> {
    let mut dest = default_dest;
    let mut limit = 10usize;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--destino" if i + 1 < args.len() => {
                dest = expand_tilde(&args[i + 1]);
                i += 2;
            }
            "--limite" if i + 1 < args.len() => {
                limit = args[i + 1]
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para --limite: {}", args[i + 1]))?;
                i += 2;
            }
            other => {
                positional.push(other.to_string());
                i += 1;
            }
        }
    }
    Ok(DownloadArgs {
        positional,
        dest,
        limit,
    })
}

pub fn parse_reuniones_validator_args(
    args: &[String],
) -> Result<(PathBuf, MeetingsValidatorOptions), String> {
    if args.is_empty() {
        return Err(
            "Uso: carlos-reuniones FUENTES.json [--require-credits] [--presencial|--virtual] [--guardar] < EXTRACCION.json"
                .to_string(),
        );
    }
    let sources_path = PathBuf::from(&args[0]);
    let mut opts = MeetingsValidatorOptions::default();
    for flag in &args[1..] {
        match flag.as_str() {
            "--require-credits" => opts.require_credits = true,
            "--presencial" => opts.require_presencial = true,
            "--virtual" => opts.require_virtual = true,
            "--guardar" => opts.save = true,
            _ => {
                return Err(
                    "Uso: carlos-reuniones FUENTES.json [--require-credits] [--presencial|--virtual] [--guardar] < EXTRACCION.json"
                        .to_string(),
                );
            }
        }
    }
    Ok((sources_path, opts))
}

/// Public CLI dispatcher 100% compatible with `carlos-universidad` and `carlos-reuniones`.
///
/// Accepts `args` without argv[0] (or automatically strips leading `carlos-universidad` / `carlos-reuniones`
/// if present). For `carlos-reuniones` mode, either pass `["reuniones-validar", ...]` or
/// `["carlos-reuniones", "FUENTES.json", ...]`.
pub fn run_cli(args: &[String]) -> i32 {
    let cfg = UniConfig::from_env();
    run_cli_with_config(&cfg, args)
}

pub fn run_cli_with_config(cfg: &UniConfig, args: &[String]) -> i32 {
    let slice: &[String] = match args.first().map(|s| s.as_str()) {
        Some("carlos-reuniones") | Some("reuniones-validar") => {
            return run_reuniones_validator_cli(cfg, &args[1..]);
        }
        Some("carlos-universidad") => &args[1..],
        _ => args,
    };

    if slice.is_empty() || matches!(slice[0].as_str(), "ayuda" | "--help" | "-h") {
        println!(
            "Uso: carlos-universidad autorizar | estado | cursos | correos [consulta] [--perfil P] [--limite N] | \
            importantes [--dias N] [--top N] | buscar [consulta] [--perfil P] [--dias N] [--limite N] [--con-cuerpo] [--local] | \
            hilo <ID> | sincronizar-indice [--dias N] [--limite N] | reuniones | descargar {{gmail|gmail-id|classroom}} [...]"
        );
        return 0;
    }

    let command = slice[0].as_str();
    let rest = &slice[1..];

    let result: Result<Option<serde_json::Value>, (i32, String)> = (|| match command {
        "autorizar" => {
            authorize(cfg).map_err(|e| (1, e))?;
            Ok(None)
        }
        "estado" => Ok(Some(estado(cfg))),
        "cursos" => classroom(cfg, None).map(Some).map_err(|e| (1, e)),
        "calendario" => {
            let mut days_back = 14_i64;
            let mut days_ahead = 14_i64;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--dias-atras" if i + 1 < rest.len() => {
                        days_back = rest[i + 1].parse::<i64>().unwrap_or(14);
                        i += 2;
                    }
                    "--dias-adelante" if i + 1 < rest.len() => {
                        days_ahead = rest[i + 1].parse::<i64>().unwrap_or(14);
                        i += 2;
                    }
                    _ => i += 1,
                }
            }
            google_calendar(cfg, days_back, days_ahead, None)
                .map(Some)
                .map_err(|e| (1, e))
        }
        "agenda-sync" => {
            let mut days_back = 14_i64;
            let mut days_ahead = 14_i64;
            let mut include_classroom = true;
            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--dias-atras" if i + 1 < rest.len() => {
                        days_back = rest[i + 1].parse::<i64>().unwrap_or(14);
                        i += 2;
                    }
                    "--dias-adelante" if i + 1 < rest.len() => {
                        days_ahead = rest[i + 1].parse::<i64>().unwrap_or(14);
                        i += 2;
                    }
                    "--sin-classroom" => {
                        include_classroom = false;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            agenda_sync(cfg, days_back, days_ahead, include_classroom)
                .map(Some)
                .map_err(|e| (1, e))
        }
        "correos" => {
            let opts = parse_search_args(rest, "", 25, None, 15).map_err(|e| (1, e))?;
            if opts.query.is_empty() && opts.profile.is_empty() {
                let filter_cfg = MailFilterConfig::load_from_path(&cfg.mail_filters_path);
                let q = MailQueryBuilder::new(filter_cfg).build("", "limpio", Some(14), false, false);
                gmail(cfg, &q, opts.limit, None, None, false)
                    .map(Some)
                    .map_err(|e| (1, e))
            } else {
                let q = if opts.query.is_empty() {
                    "newer_than:14d"
                } else {
                    opts.query.as_str()
                };
                let prof = if opts.profile.is_empty() {
                    None
                } else {
                    Some(opts.profile.as_str())
                };
                gmail(cfg, q, opts.limit, None, prof, false)
                    .map(Some)
                    .map_err(|e| (1, e))
            }
        }
        "importantes" => {
            let opts =
                parse_search_args(rest, "universidad", 45, Some(14), 15).map_err(|e| (1, e))?;
            gmail_important(
                cfg,
                opts.days.unwrap_or(14),
                opts.limit,
                opts.top,
                &opts.profile,
                None,
            )
            .map(Some)
            .map_err(|e| (1, e))
        }
        "buscar" => {
            let opts =
                parse_search_args(rest, "universidad", 50, Some(90), 15).map_err(|e| (1, e))?;
            gmail_deep_search(
                cfg,
                &opts.query,
                &opts.profile,
                opts.days,
                opts.limit,
                opts.has_attachment,
                opts.unread_only,
                opts.local_only,
                opts.with_body,
                None,
            )
            .map(Some)
            .map_err(|e| (1, e))
        }
        "hilo" => {
            let Some(tid) = rest.first() else {
                eprintln!("Falta el ID de mensaje o hilo de Gmail.");
                return Err((2, String::new()));
            };
            gmail_thread(cfg, tid, None).map(Some).map_err(|e| (1, e))
        }
        "sincronizar-indice" => {
            let opts =
                parse_search_args(rest, "universidad", 120, Some(180), 15).map_err(|e| (1, e))?;
            sync_mail_index(cfg, opts.days.unwrap_or(180), opts.limit, &opts.profile, None)
                .map(Some)
                .map_err(|e| (1, e))
        }
        "reuniones" => {
            let modality = rest.first().map(|s| s.as_str()).unwrap_or("");
            meetings(cfg, modality, None).map(Some).map_err(|e| (1, e))
        }
        "ambos" => {
            let query = match rest.first() {
                Some(q) => q.clone(),
                None => {
                    let filter_cfg = MailFilterConfig::load_from_path(&cfg.mail_filters_path);
                    MailQueryBuilder::new(filter_cfg).build(
                        "",
                        "universidad",
                        Some(14),
                        false,
                        false,
                    )
                }
            };
            both_services(cfg, &query).map(Some).map_err(|e| (1, e))
        }
        "descargar" => {
            let Some(kind) = rest.first().map(|s| s.as_str()) else {
                eprintln!(
                    "Uso: carlos-universidad descargar {{gmail [consulta]|gmail-id <ID>|classroom [curso]}} [--limite N] [--destino DIR]"
                );
                return Err((2, String::new()));
            };
            let dl = parse_download_args(&rest[1..], cfg.download_dir.clone())
                .map_err(|e| (1, e))?;
            match kind {
                "gmail" => {
                    let q = if dl.positional.is_empty() {
                        "has:attachment newer_than:30d".to_string()
                    } else {
                        dl.positional.join(" ")
                    };
                    download_gmail(cfg, &q, dl.limit, &dl.dest, None)
                        .map(Some)
                        .map_err(|e| (1, e))
                }
                "gmail-id" => {
                    let Some(mid) = dl.positional.first() else {
                        eprintln!("Falta el ID del correo de Gmail.");
                        return Err((2, String::new()));
                    };
                    let tok = verified_token(cfg).map_err(|e| (1, e))?;
                    download_gmail_message(cfg, mid, &tok, &dl.dest)
                        .map(Some)
                        .map_err(|e| (1, e))
                }
                "classroom" => {
                    let filter = dl.positional.join(" ");
                    download_classroom(cfg, &filter, &dl.dest, None)
                        .map(Some)
                        .map_err(|e| (1, e))
                }
                _ => {
                    eprintln!("Origen desconocido para descargar. Usa: gmail | gmail-id | classroom");
                    Err((2, String::new()))
                }
            }
        }
        "estado-voz" => {
            let kind = rest.first().map(|s| s.as_str()).unwrap_or("ambos");
            let text = spoken_status(cfg, kind).map_err(|e| (1, e))?;
            println!("{text}");
            Ok(None)
        }
        "no-leidos" => {
            let count = unread_count(cfg, None).map_err(|e| (1, e))?;
            if count == 0 {
                println!("No tienes correos sin leer.");
            } else if count == 1 {
                println!("Tienes un correo sin leer.");
            } else {
                println!("Tienes {count} correos sin leer.");
            }
            Ok(None)
        }
        "hoy" => {
            let data = classroom(cfg, None).map_err(|e| (1, e))?;
            println!("{}", today_tasks(&data));
            Ok(None)
        }
        _ => {
            eprintln!("Comando desconocido. Usa: carlos-universidad ayuda");
            Err((2, String::new()))
        }
    })();

    match result {
        Ok(Some(val)) => {
            match serde_json::to_string(&val) {
                Ok(s) => println!("{s}"),
                Err(e) => {
                    eprintln!("Carlos universidad: Error serializando salida JSON: {e}");
                    return 1;
                }
            }
            0
        }
        Ok(None) => 0,
        Err((code, msg)) => {
            if !msg.is_empty() {
                eprintln!("Carlos universidad: {msg}");
            }
            code
        }
    }
}

fn run_reuniones_validator_cli(cfg: &UniConfig, args: &[String]) -> i32 {
    let (sources_path, opts) = match parse_reuniones_validator_args(args) {
        Ok(parsed) => parsed,
        Err(msg) => {
            eprintln!("No pude registrar reuniones: {msg}");
            return 1;
        }
    };
    let sources_json = match fs::read_to_string(&sources_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("No pude registrar reuniones: No pude leer {}: {e}", sources_path.display());
            return 1;
        }
    };
    let mut extracted_raw = String::new();
    if let Err(e) = io::stdin().read_to_string(&mut extracted_raw) {
        eprintln!("No pude registrar reuniones: Error leyendo stdin: {e}");
        return 1;
    }

    match validate_and_process_meetings(&sources_json, &extracted_raw, &opts, &cfg.reuniones_md_path)
    {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            0
        }
        Err(msg) => {
            eprintln!("No pude registrar reuniones: {msg}");
            1
        }
    }
}
