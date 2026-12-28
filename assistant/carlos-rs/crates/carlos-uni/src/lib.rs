//! Fachada de integraciones universitarias (solo lectura en Google).
//!
//! Agrupa OAuth2 PKCE, lectura de Gmail, Google Classroom, Drive y validación de reuniones con créditos extracurriculares.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

pub mod calendar;
pub mod classroom;
pub mod cli;
pub mod gmail;
pub mod meetings_validator;
pub mod oauth;

pub use cli::run_cli;

#[cfg(test)]
mod tests {
    use crate::classroom::{google_export_mime, local_deadline, today_tasks_at};
    use crate::cli::{
        parse_download_args, parse_reuniones_validator_args, parse_search_args,
        run_cli_with_config,
    };
    use crate::gmail::{
        ImportanceScorer, MailFilterConfig, MailFtsIndex, MailQueryBuilder, UniMailSummary,
        dedupe_by_thread, extract_email_address, message_details, parse_email_date_lima,
    };
    use crate::meetings_validator::{MeetingsValidatorOptions, validate_and_process_meetings_at};
    use crate::oauth::{
        SCOPES, UniConfig, api_get_with_config, base64url_decode, base64url_encode, load_client,
        pkce_s256_challenge, safe_name,
    };
    use carlos_types::lima_tz;
    use chrono::{NaiveDate, TimeZone};
    use serde_json::json;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    fn temp_test_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "carlos_uni_test_{}_{}_{}",
            tag,
            std::process::id(),
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_mail(
        id: &str,
        thread_id: &str,
        sender: &str,
        subject: &str,
        snippet: &str,
        labels: &[&str],
        attachments: &[&str],
        is_bulk: bool,
        date_ts: i64,
    ) -> UniMailSummary {
        let lbls: Vec<String> = labels.iter().map(|s| s.to_string()).collect();
        let atts: Vec<String> = attachments.iter().map(|s| s.to_string()).collect();
        UniMailSummary {
            id: id.to_string(),
            thread_id: thread_id.to_string(),
            fecha_raw: "Mon, 14 Dec 2026 15:00:00 -0500".to_string(),
            fecha_arequipa: "2026-12-14T15:00-05:00".to_string(),
            fecha_ts: date_ts,
            de: sender.to_string(),
            remitente_email: extract_email_address(sender),
            asunto: subject.to_string(),
            fragmento: snippet.to_string(),
            no_leido: lbls.iter().any(|l| l == "UNREAD"),
            importante_gmail: lbls.iter().any(|l| l == "IMPORTANT"),
            destacado: lbls.iter().any(|l| l == "STARRED"),
            etiquetas: lbls,
            tiene_adjuntos: !atts.is_empty(),
            adjuntos: atts,
            es_lista_masiva: is_bulk,
            puntaje: 0,
            motivos: Vec::new(),
            enlace: format!("https://mail.google.com/mail/u/2/#all/{id}"),
        }
    }

    #[test]
    fn test_oauth_credentials_strict_permissions_and_pkce() {
        let dir = temp_test_dir("oauth");
        let creds = dir.join("credentials.json");
        fs::write(
            &creds,
            r#"{"installed":{"client_id":"cid-123","client_secret":"sec-456"}}"#,
        )
        .unwrap();

        // Group/other readable must be rejected
        fs::set_permissions(&creds, fs::Permissions::from_mode(0o644)).unwrap();
        let err = load_client(&creds).unwrap_err();
        assert!(err.contains("chmod 600"));

        // Mode 0600 regular file owned by current user succeeds
        fs::set_permissions(&creds, fs::Permissions::from_mode(0o600)).unwrap();
        let loaded = load_client(&creds).unwrap();
        assert_eq!(loaded.client_id, "cid-123");
        assert_eq!(loaded.client_secret, "sec-456");

        // Symlink must be rejected (lstat check)
        let link = dir.join("cred_link.json");
        symlink(&creds, &link).unwrap();
        let err_link = load_client(&link).unwrap_err();
        assert!(err_link.contains("archivo regular"));

        // PKCE S256 RFC 7636 known test vector
        let challenge = pkce_s256_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk");
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");

        // All 6 scopes are strictly readonly
        assert_eq!(SCOPES.len(), 6);
        assert!(SCOPES.iter().all(|s| s.ends_with(".readonly")));
    }

    #[test]
    fn test_api_get_exponential_backoff_on_429_and_403_quota() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);

        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let n = hits_srv.fetch_add(1, Ordering::SeqCst);
                let resp = match n {
                    0 => "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow",
                    1 => "HTTP/1.1 403 Forbidden\r\nContent-Length: 17\r\nConnection: close\r\n\r\nrateLimitExceeded",
                    _ => "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                };
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let mut cfg = UniConfig::from_env();
        cfg.backoff_scale_ms = Some(5); // Fast backoff in unit test
        let url = format!("http://127.0.0.1:{port}/test");
        let res = api_get_with_config(&cfg, &url, "mock-token").unwrap();
        assert_eq!(res["ok"], json!(true));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        handle.join().unwrap();
    }

    #[test]
    fn test_html_text_and_meeting_links_extraction() {
        let html = r#"
            <html><head><style>.x{color:red}</style><script>var a=1;</script></head>
            <body>
              <p>Hola Diego, la sesi&oacute;n ser&aacute; aqu&iacute;:
                <a href="https://meet.google.com/abc-defg-hij">Unirse a Meet</a>
                o en https://us02web.zoom.us/j/1234567890.
                Tambi&eacute;n <a href="https://evil.example.com/phish">no permitido</a>
                y <a href="https://teams.microsoft.com/l/meetup-join/xyz">Teams</a>.
              </p>
            </body></html>
        "#;
        let payload = json!({
            "mimeType": "multipart/alternative",
            "parts": [
                {
                    "mimeType": "text/html",
                    "body": { "data": base64url_encode(html.as_bytes()) }
                }
            ]
        });

        let (text, links) = message_details(&payload);
        assert!(text.contains("Hola Diego, la sesión será aquí:"));
        assert!(!text.contains("var a=1"));
        assert!(!text.contains("color:red"));
        assert_eq!(
            links,
            vec![
                "https://meet.google.com/abc-defg-hij",
                "https://teams.microsoft.com/l/meetup-join/xyz",
                "https://us02web.zoom.us/j/1234567890",
            ]
        );
        assert_eq!(base64url_decode(&base64url_encode(b"hola")).unwrap(), b"hola");
    }

    #[test]
    fn test_classroom_deadline_lima_and_spoken_today_tasks() {
        // 2026-12-15 23:59 UTC -> 2026-12-15 18:59 -05:00 in America/Lima
        let task_default_time = json!({
            "dueDate": { "year": 2026, "month": 12, "day": 15 }
        });
        assert_eq!(
            local_deadline(&task_default_time).as_deref(),
            Some("2026-12-15T18:59-05:00")
        );

        // 2026-12-16 03:30 UTC -> 2026-12-15 22:30 -05:00 in America/Lima
        let task_utc_next_day = json!({
            "dueDate": { "year": 2026, "month": 12, "day": 16 },
            "dueTime": { "hours": 3, "minutes": 30 }
        });
        assert_eq!(
            local_deadline(&task_utc_next_day).as_deref(),
            Some("2026-12-15T22:30-05:00")
        );

        let now = lima_tz().with_ymd_and_hms(2026, 12, 15, 16, 0, 0).unwrap();
        let data = json!({
            "cursos": [
                {
                    "curso": "Compiladores",
                    "tareas": [
                        {
                            "titulo": "Laboratorio 4",
                            "vence_arequipa": "2026-12-15T18:59-05:00",
                            "estado_entrega": "CREATED"
                        },
                        {
                            "titulo": "Entregada",
                            "vence_arequipa": "2026-12-15T17:00-05:00",
                            "estado_entrega": "TURNED_IN"
                        }
                    ]
                }
            ]
        });
        let spoken = today_tasks_at(&data, now);
        assert!(spoken.contains("Encontré una tarea con entrega hoy"));
        assert!(spoken.contains("Laboratorio 4, de Compiladores, a las 6:59 de la tarde, hora de Arequipa."));

        assert_eq!(
            google_export_mime("application/vnd.google-apps.document"),
            Some(("application/pdf", ".pdf"))
        );
        assert_eq!(
            google_export_mime("application/vnd.google-apps.spreadsheet"),
            Some((
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                ".xlsx"
            ))
        );
    }

    #[test]
    fn test_importance_scorer_dedupe_and_fts5_diacritics() {
        let now_ts = lima_tz()
            .with_ymd_and_hms(2026, 12, 15, 7, 0, 0)
            .unwrap()
            .timestamp();
        let ts = lima_tz()
            .with_ymd_and_hms(2026, 12, 14, 15, 0, 0)
            .unwrap()
            .timestamp();

        let teacher = make_mail(
            "m1",
            "t1",
            "Nury Arosquipa <narosquipay@ulasalle.edu.pe>",
            "Re: Entrega proyecto final Compiladores",
            "Recuerda adjuntar el informe antes del plazo.",
            &["INBOX", "UNREAD", "IMPORTANT"],
            &["rubrica_final.pdf"],
            false,
            ts,
        );
        let self_reply = make_mail(
            "m2",
            "t1",
            "Diego <usuario@ejemplo.edu>",
            "Re: Entrega proyecto final Compiladores",
            "Gracias profesora, enviado.",
            &["SENT"],
            &[],
            false,
            ts,
        );
        let github_noise = make_mail(
            "m4",
            "t3",
            "GitHub <notifications@github.com>",
            "[rapid7/metasploit-framework] PR #22274",
            "Merged PR",
            &["INBOX", "UNREAD"],
            &[],
            true,
            ts,
        );

        let scorer = ImportanceScorer::new(MailFilterConfig::default());
        let ranked = scorer.rank(&[github_noise, self_reply, teacher], Some(now_ts));
        assert_eq!(ranked[0].id, "m1");
        assert!(ranked[0].puntaje >= 80);
        assert_eq!(ranked.last().unwrap().id, "m4");
        assert_eq!(ranked.last().unwrap().puntaje, 0);

        let deduped = dedupe_by_thread(&ranked);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].0.id, "m1");
        assert_eq!(deduped[0].1, 2);

        // Date conversion
        let (iso, parsed_ts) = parse_email_date_lima("Tue, 15 Dec 2026 02:13:22 -0800");
        assert_eq!(iso, "2026-12-15T05:13-05:00");
        assert!(parsed_ts > 0);

        // Query builder
        let qb = MailQueryBuilder::new(MailFilterConfig::default());
        let q = qb.build("examen final", "universidad", Some(30), true, false);
        assert!(q.contains("ulasalle.edu.pe"));
        assert!(q.contains("-from:notifications@github.com"));
        assert!(q.contains("has:attachment"));
        assert!(q.contains("newer_than:30d"));

        // FTS5 diacritic-insensitive search
        let dir = temp_test_dir("fts5");
        let idx = MailFtsIndex::new(dir.join("mail_index.db"));
        let m10 = scorer.score(
            &make_mail(
                "m10",
                "t10",
                "Incubadora Parmenia <contacto@ejemplo.edu>",
                "Resultados Open Challenge PARMENIA — evaluación",
                "Felicitaciones por la presentación del proyecto.",
                &["INBOX", "UNREAD"],
                &["resultados_evaluacion.pdf"],
                false,
                ts,
            ),
            Some(now_ts),
        );
        assert_eq!(idx.upsert_many(&[m10]).unwrap(), 1);
        let hits = idx.search("evaluacion", None, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "m10");
        assert_eq!(idx.stats()["total"], json!(1));
    }

    #[test]
    fn test_meetings_validator_and_symlink_preservation() {
        let dir = temp_test_dir("reuniones");
        let real_md = dir.join("real_reuniones.md");
        let link_md = dir.join("reuniones.md");
        fs::write(&real_md, "# Reuniones\n\n## Por asistir\n\n## Por confirmar\n").unwrap();
        symlink(&real_md, &link_md).unwrap();

        let sources = json!({
            "correos": [
                {
                    "id": "msg1",
                    "asunto": "Seminario de IA con créditos extracurriculares",
                    "contenido": "Te invitamos al seminario virtual. Otorga 0.5 créditos extracurriculares.",
                    "fragmento": "Otorga 0.5 créditos extracurriculares",
                    "enlaces_para_unirse": ["https://meet.google.com/abc-defg-hij"],
                    "enlace_correo": "https://mail.google.com/mail/u/0/#all/msg1"
                }
            ]
        })
        .to_string();

        let extracted = json!({
            "reuniones": [
                {
                    "source_id": "msg1",
                    "titulo": "Seminario de IA",
                    "modalidad": "virtual",
                    "fecha": "2026-12-20",
                    "hora": "18:00",
                    "organizador": "ULASALLE",
                    "lugar": "Virtual",
                    "enlace": "https://meet.google.com/abc-defg-hij",
                    "creditos": "confirmados",
                    "evidencia": "Otorga 0.5 créditos extracurriculares"
                },
                {
                    "source_id": "msg1",
                    "titulo": "Evento Inventado Sin Evidencia",
                    "modalidad": "virtual",
                    "fecha": "2026-12-21",
                    "hora": "19:00",
                    "creditos": "confirmados",
                    "evidencia": "esto no existe en el correo"
                }
            ]
        })
        .to_string();

        let opts = MeetingsValidatorOptions {
            require_credits: true,
            require_presencial: false,
            require_virtual: true,
            save: true,
        };
        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let lines =
            validate_and_process_meetings_at(&sources, &extracted, &opts, &link_md, today).unwrap();
        assert_eq!(lines[0], "Ya anoté la reunión en reuniones.md.");
        assert!(lines[1].contains("El enlace para unirse quedó allí"));

        // Symlink preserved and content written to target
        assert!(fs::symlink_metadata(&link_md).unwrap().file_type().is_symlink());
        let saved = fs::read_to_string(&real_md).unwrap();
        assert!(saved.contains("### Seminario de IA"));
        assert!(saved.contains("https://meet.google.com/abc-defg-hij"));
        assert!(!saved.contains("Evento Inventado Sin Evidencia"));
    }

    #[test]
    fn test_cli_parsers_and_local_search_command() {
        let s_args: Vec<String> = [
            "compiladores",
            "--perfil",
            "trabajo",
            "--dias",
            "30",
            "--limite",
            "25",
            "--adjuntos",
            "--no-leidos",
            "--con-cuerpo",
            "--local",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let parsed = parse_search_args(&s_args, "universidad", 50, Some(90), 15).unwrap();
        assert_eq!(parsed.query, "compiladores");
        assert_eq!(parsed.profile, "trabajo");
        assert_eq!(parsed.days, Some(30));
        assert_eq!(parsed.limit, 25);
        assert!(parsed.has_attachment);
        assert!(parsed.unread_only);
        assert!(parsed.with_body);
        assert!(parsed.local_only);

        let d_args: Vec<String> = ["Compiladores", "--limite", "5", "--destino", "/tmp/uni_out"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let dl = parse_download_args(&d_args, PathBuf::from("/tmp/default")).unwrap();
        assert_eq!(dl.positional, vec!["Compiladores"]);
        assert_eq!(dl.limit, 5);
        assert_eq!(dl.dest, PathBuf::from("/tmp/uni_out"));

        let r_args: Vec<String> = ["fuentes.json", "--require-credits", "--virtual", "--guardar"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (src, ropts) = parse_reuniones_validator_args(&r_args).unwrap();
        assert_eq!(src, PathBuf::from("fuentes.json"));
        assert!(ropts.require_credits && ropts.require_virtual && ropts.save);

        // Help & unknown command exit codes
        let dir = temp_test_dir("cli");
        let mut cfg = UniConfig::from_env();
        cfg.mail_index_db_path = dir.join("mail_index.db");
        assert_eq!(run_cli_with_config(&cfg, &["ayuda".into()]), 0);
        assert_eq!(
            run_cli_with_config(&cfg, &["buscar".into(), "test".into(), "--local".into()]),
            0
        );
        assert_eq!(run_cli_with_config(&cfg, &["comando-inexistente".into()]), 2);
        assert_eq!(safe_name("a/b:c*d?.pdf", "x", 50), "a_b_c_d_.pdf");
    }
}
