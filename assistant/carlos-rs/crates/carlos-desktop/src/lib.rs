//! Fachada del subsistema de escritorio de Carlos.
//!
//! Expone el cliente IPC de Hyprland/Wayland, el puente de pestañas del navegador y los ejecutores locales de acciones sobre el escritorio Linux.
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

pub mod executor;
pub mod hypr;
pub mod tabs;

pub use executor::{
    execute, load_config, safe_execute, AppEntry, AppsConfig, DesktopExecutor, DynamicAppResolver,
    HyprBackend, MediaBackend, RealHyprBackend, RealMediaBackend, StorageStepHandler,
    BRIGHTNESS_MIN_PCT, KITTY_FORBIDDEN_ACTIONS, SHORTCUT_ACTIONS, SHORTCUT_PROFILES,
};
pub use hypr::{
    clear_dry_dispatch_log, get_dry_dispatch_log, hypr_dispatch, hypr_env, hypr_eval,
    hypr_exec_detached, hypr_json, is_dry_dispatch, lua_quote, parse_hypr_event_line,
    record_dry_dispatch, resolve_hyprland_signature, resolve_runtime_dir, resolve_wayland_display,
    validate_address, HyprEvent, HyprEventReader,
};
pub use tabs::{
    activate_by_name, focus_browser_window_hypr, instance_socket_path, list_all_tabs, read_frame,
    request_socket, resolve_tabs_dir, select_tabs, serve_native_host, verify_peer, write_frame,
    MAX_FRAME,
};

#[cfg(test)]
mod tests {
    use super::*;
    use carlos_types::{IntentResult, IntentStep};
    use serde_json::{json, Map, Value};
    use std::collections::{HashMap, VecDeque};
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    /// Global test lock to serialize tests that mutate `CARLOS_DRY_DISPATCH` / dry log.
    fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn enable_dry() {
        // SAFETY: serialized via `test_lock()` in unit tests.
        unsafe {
            std::env::set_var("CARLOS_DRY_DISPATCH", "1");
        }
        clear_dry_dispatch_log();
    }

    fn unique_tmp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}_{}_{}",
            std::process::id(),
            carlos_types::monotonic_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    struct MockHyprBackend {
        active_queue: Mutex<VecDeque<Result<Map<String, Value>, String>>>,
        clients_val: Vec<Value>,
        active_ws: Map<String, Value>,
    }

    impl MockHyprBackend {
        fn with_active_sequence(seq: Vec<Result<Map<String, Value>, String>>) -> Self {
            let mut ws = Map::new();
            ws.insert("id".into(), json!(2));
            ws.insert("name".into(), json!("2"));
            Self {
                active_queue: Mutex::new(seq.into()),
                clients_val: Vec::new(),
                active_ws: ws,
            }
        }
    }

    impl HyprBackend for MockHyprBackend {
        fn active_window(&self) -> Result<Map<String, Value>, String> {
            let mut q = self.active_queue.lock().unwrap();
            if q.len() > 1 {
                q.pop_front().unwrap()
            } else if let Some(front) = q.front() {
                front.clone()
            } else {
                Err("No hay ventana activa.".into())
            }
        }

        fn clients(&self) -> Result<Vec<Value>, String> {
            Ok(self.clients_val.clone())
        }

        fn active_workspace(&self) -> Result<Map<String, Value>, String> {
            Ok(self.active_ws.clone())
        }
    }

    struct MockMediaBackend {
        players: Vec<String>,
        info: HashMap<String, (String, HashMap<String, bool>)>,
    }

    impl MediaBackend for MockMediaBackend {
        fn list_players(&self) -> Vec<String> {
            self.players.clone()
        }

        fn player_status_and_caps(&self, player: &str) -> (String, HashMap<String, bool>) {
            self.info
                .get(player)
                .cloned()
                .unwrap_or_else(|| (String::new(), HashMap::new()))
        }
    }

    fn all_caps_true() -> HashMap<String, bool> {
        [
            ("CanPlay", true),
            ("CanPause", true),
            ("CanGoNext", true),
            ("CanGoPrevious", true),
            ("CanSeek", true),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
    }

    fn step_intent(ruta: &str, accion: &str, params: Value) -> IntentResult {
        IntentResult {
            estado: "reconocida".into(),
            pasos: vec![IntentStep {
                ruta: ruta.into(),
                accion: accion.into(),
                params: params.as_object().cloned().unwrap_or_default(),
            }],
            aclaracion: String::new(),
            accion: accion.into(),
            argumento: String::new(),
        }
    }

    #[test]
    fn test_lua_quote_and_validate_address() {
        assert_eq!(lua_quote("hola").unwrap(), "\"hola\"");
        assert_eq!(
            lua_quote("a\\b\"c\nd\re\tf").unwrap(),
            "\"a\\\\b\\\"c\\nd\\re\\tf\""
        );
        assert_eq!(lua_quote("\x01\x1f\x7f").unwrap(), "\"\\001\\031\\127\"");
        assert!(lua_quote("abc\0def").is_err());

        assert_eq!(validate_address("0x55a1f0").unwrap(), "0x55a1f0");
        assert!(validate_address("55a1f0").is_err());
        assert!(validate_address("0x").is_err());
        assert!(validate_address("0xZZZ").is_err());
    }

    #[test]
    fn test_hypr_unix_socket_ipc_and_event_reader() {
        let _g = test_lock();
        enable_dry();

        let runtime = unique_tmp_dir("carlos_hypr_mock");
        let sig = "mock_sig_123";
        let sig_dir = runtime.join("hypr").join(sig);
        fs::create_dir_all(&sig_dir).unwrap();

        let sock_path = sig_dir.join(".socket.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 256];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                let _ = stream.write_all(br#"{"id":3,"name":"3"}"#);
            }
        });

        let t0 = Instant::now();
        let ws = hypr::hypr_json_at("activeworkspace", Some(&runtime)).unwrap();
        let elapsed_us = t0.elapsed().as_micros();
        srv.join().unwrap();
        assert_eq!(ws["id"], 3);
        assert!(elapsed_us < 50_000, "mock IPC took {elapsed_us}us");

        // Test `.socket2.sock` non-blocking event reader
        let sock2_path = sig_dir.join(".socket2.sock");
        let listener2 = UnixListener::bind(&sock2_path).unwrap();
        let srv2 = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener2.accept() {
                let _ = stream.write_all(
                    b"activewindowv2>>55a1\nworkspacev2>>2,2\nopenwindow>>55b2,2,kitty,Terminal\nclosewindow>>55a1\n",
                );
                thread::sleep(Duration::from_millis(50));
            }
        });

        let mut reader = HyprEventReader::connect_path(&sock2_path).unwrap();
        let mut collected = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(1);
        while collected.len() < 4 && Instant::now() < deadline {
            collected.extend(reader.poll_events().unwrap());
            thread::sleep(Duration::from_millis(5));
        }
        srv2.join().unwrap();

        assert_eq!(
            collected,
            vec![
                HyprEvent::ActiveWindowV2 {
                    address: "0x55a1".into()
                },
                HyprEvent::WorkspaceV2 {
                    id: "2".into(),
                    name: "2".into()
                },
                HyprEvent::OpenWindow {
                    address: "0x55b2".into(),
                    workspace: "2".into(),
                    class: "kitty".into(),
                    title: "Terminal".into()
                },
                HyprEvent::CloseWindow {
                    address: "0x55a1".into()
                },
            ]
        );
    }

    #[test]
    fn test_shortcuts_kitty_forbidden_and_profiles() {
        let _g = test_lock();
        enable_dry();

        let kitty_win = json!({"address": "0x55a1", "class": "kitty", "initialClass": "kitty"})
            .as_object()
            .unwrap()
            .clone();
        let exec = DesktopExecutor::new()
            .with_config(AppsConfig::default())
            .with_hypr_backend(Arc::new(MockHyprBackend::with_active_sequence(vec![Ok(
                kitty_win,
            )])));

        let res_close = exec.execute(&step_intent("local", "tab_close", json!({}))).unwrap();
        assert_eq!(res_close.estado, "aclarar");
        assert!(res_close.detalle_log.contains("shortcut_blocked:kitty:tab_close"));
        assert!(get_dry_dispatch_log().is_empty());

        let res_reload = exec.execute(&step_intent("local", "reload", json!({}))).unwrap();
        assert_eq!(res_reload.estado, "aclarar");
        assert!(get_dry_dispatch_log().is_empty());

        let res_next = exec.execute(&step_intent("local", "tab_next", json!({}))).unwrap();
        assert_eq!(res_next.estado, "enviada");
        assert_eq!(res_next.mensaje_voz, "");
        let log = get_dry_dispatch_log();
        assert_eq!(log.len(), 1);
        let expr = log[0]["lua_expr"].as_str().unwrap();
        assert!(expr.contains("mods = \"CTRL SHIFT\""));
        assert!(expr.contains("key = \"Right\""));

        // Browser tab_index 9 and scroll_edge
        clear_dry_dispatch_log();
        let zen_win = json!({"address": "0xaa01", "class": "zen", "initialClass": "zen"})
            .as_object()
            .unwrap()
            .clone();
        let exec_zen = DesktopExecutor::new()
            .with_config(AppsConfig::default())
            .with_hypr_backend(Arc::new(MockHyprBackend::with_active_sequence(vec![Ok(
                zen_win,
            )])));
        let res_t9 = exec_zen
            .execute(&step_intent("local", "tab_index", json!({"index": 9})))
            .unwrap();
        assert_eq!(res_t9.estado, "enviada");
        assert!(get_dry_dispatch_log()[0]["lua_expr"]
            .as_str()
            .unwrap()
            .contains("key = \"9\""));

        clear_dry_dispatch_log();
        let res_top = exec_zen
            .execute(&step_intent("local", "scroll_top", json!({})))
            .unwrap();
        assert_eq!(res_top.estado, "enviada");
        assert!(get_dry_dispatch_log()[0]["lua_expr"]
            .as_str()
            .unwrap()
            .contains("key = \"Home\""));
    }

    #[test]
    fn test_focus_race_aborts_shortcut_close_and_move() {
        let _g = test_lock();
        enable_dry();

        let w1 = json!({"address": "0x1111", "class": "zen"})
            .as_object()
            .unwrap()
            .clone();
        let w2 = json!({"address": "0x2222", "class": "kitty"})
            .as_object()
            .unwrap()
            .clone();

        let exec_sc = DesktopExecutor::new()
            .with_config(AppsConfig::default())
            .with_hypr_backend(Arc::new(MockHyprBackend::with_active_sequence(vec![
                Ok(w1.clone()),
                Ok(w2.clone()),
            ])));
        let r1 = exec_sc.execute(&step_intent("local", "tab_close", json!({}))).unwrap();
        assert_eq!(r1.estado, "aclarar");
        assert!(r1.detalle_log.contains("shortcut_race"));
        assert!(get_dry_dispatch_log().is_empty());

        let exec_cl = DesktopExecutor::new()
            .with_config(AppsConfig::default())
            .with_hypr_backend(Arc::new(MockHyprBackend::with_active_sequence(vec![
                Ok(w1.clone()),
                Ok(w2.clone()),
            ])));
        let r2 = exec_cl.execute(&step_intent("local", "window_close", json!({}))).unwrap();
        assert_eq!(r2.estado, "aclarar");
        assert!(r2.detalle_log.contains("window_close_race"));
        assert!(get_dry_dispatch_log().is_empty());

        let exec_mv = DesktopExecutor::new()
            .with_config(AppsConfig::default())
            .with_hypr_backend(Arc::new(MockHyprBackend::with_active_sequence(vec![
                Ok(w1),
                Ok(w2),
            ])));
        let r3 = exec_mv
            .execute(&step_intent("local", "window_move_ws", json!({"workspace": 2})))
            .unwrap();
        assert_eq!(r3.estado, "aclarar");
        assert!(r3.detalle_log.contains("window_move_race"));
        assert!(get_dry_dispatch_log().is_empty());
    }

    #[test]
    fn test_media_volume_brightness_battery_clock_and_control() {
        let _g = test_lock();
        enable_dry();

        // Media: 0 players
        let exec_m0 = DesktopExecutor::new().with_media_backend(Arc::new(MockMediaBackend {
            players: vec![],
            info: HashMap::new(),
        }));
        let r0 = exec_m0
            .execute(&step_intent("local", "media_pause", json!({})))
            .unwrap();
        assert_eq!(r0.estado, "aclarar");
        assert_eq!(r0.detalle_log, "media:0_players");

        // Media: 2 players, 1 playing -> pauses only the playing one
        let mut info = HashMap::new();
        info.insert("spotify".into(), ("Playing".into(), all_caps_true()));
        info.insert("firefox.instance1".into(), ("Paused".into(), all_caps_true()));
        let exec_m1 = DesktopExecutor::new().with_media_backend(Arc::new(MockMediaBackend {
            players: vec!["spotify".into(), "firefox.instance1".into()],
            info,
        }));
        let r1 = exec_m1
            .execute(&step_intent("local", "media_pause", json!({})))
            .unwrap();
        assert_eq!(r1.estado, "enviada");
        assert_eq!(
            get_dry_dispatch_log()[0]["argv"],
            json!(["playerctl", "-p", "spotify", "pause"])
        );

        // Volume: always @DEFAULT_AUDIO_SINK@, never @DEFAULT_AUDIO_SOURCE@
        clear_dry_dispatch_log();
        let rv = executor::handle_volume("volume_step", json!({"delta_pct": 10}).as_object().unwrap())
            .unwrap();
        assert_eq!(rv.estado, "enviada");
        assert!(rv.detalle_log.contains("@DEFAULT_AUDIO_SINK@ 10%+"));
        assert!(!rv.detalle_log.contains("@DEFAULT_AUDIO_SOURCE@"));

        // Brightness: floor >= 5%
        clear_dry_dispatch_log();
        let rb = executor::handle_brightness("brightness_set", json!({"percent": 1}).as_object().unwrap())
            .unwrap();
        assert_eq!(rb.estado, "enviada");
        assert!(rb.detalle_log.contains("-n 5% set 5%"));

        // Clock (America/Lima)
        let rc_time = executor::handle_clock("time_now");
        assert_eq!(rc_time.estado, "confirmada");
        assert!(!rc_time.mensaje_voz.is_empty());
        let rc_date = executor::handle_clock("date_now");
        assert_eq!(rc_date.estado, "confirmada");
        assert!(rc_date.mensaje_voz.starts_with("Hoy es "));

        // Battery (mocked sysfs)
        let pdir = unique_tmp_dir("carlos_bat_mock");
        let bat0 = pdir.join("BAT0");
        fs::create_dir_all(&bat0).unwrap();
        fs::write(bat0.join("capacity"), "87\n").unwrap();
        fs::write(bat0.join("status"), "Discharging\n").unwrap();
        let rbat = executor::handle_battery(Some(&pdir)).unwrap();
        assert_eq!(rbat.estado, "confirmada");
        assert!(rbat.mensaje_voz.contains("87 por ciento y se está descargando."));

        // Control
        let rid = executor::handle_control("identity", &Map::new()).unwrap();
        assert_eq!(rid.mensaje_voz, "Soy Carlos.");
        let rls = executor::handle_control("listen_status", &Map::new()).unwrap();
        assert_eq!(rls.mensaje_voz, "Sí, te escucho.");
    }

    #[test]
    fn test_tabs_native_messaging_protocol_and_activate_by_name() {
        let _g = test_lock();
        enable_dry();

        let tabs_dir = unique_tmp_dir("carlos_tabs_test");

        // 1 dead socket (bound and dropped, never listening)
        let dead_path = tabs_dir.join("999999.sock");
        {
            let _dead = UnixListener::bind(&dead_path).unwrap();
        }

        let sock1_path = tabs_dir.join("1001.sock");
        let listener1 = UnixListener::bind(&sock1_path).unwrap();
        fs::set_permissions(&sock1_path, fs::Permissions::from_mode(0o600)).unwrap();

        let activated = Arc::new(Mutex::new(Vec::<Map<String, Value>>::new()));
        let activated_srv = Arc::clone(&activated);

        let srv1 = thread::spawn(move || {
            let _ = listener1.set_nonblocking(false);
            // Handle 3 requests: list (list_all_tabs), list (ambiguous), list (gmail), activate (gmail)
            for _ in 0..4 {
                let Ok((mut peer, _)) = listener1.accept() else {
                    break;
                };
                verify_peer(&peer).unwrap();
                let req = read_frame(&mut peer).unwrap();
                let op = req.get("operation").and_then(Value::as_str).unwrap_or("");
                if op == "list" {
                    let resp = json!({
                        "tabs": [
                            {"id": 1, "windowId": 10, "title": "Recibidos - Gmail", "url_host": "mail.google.com", "active": false, "incognito": false},
                            {"id": 2, "windowId": 10, "title": "Secreto Gmail", "url_host": "mail.google.com", "active": false, "incognito": true},
                            {"id": 3, "windowId": 10, "title": "Proyecto Compiladores - GitHub", "url_host": "github.com", "active": true, "incognito": false},
                            {"id": 4, "windowId": 10, "title": "Issues - GitHub", "url_host": "github.com", "active": false, "incognito": false}
                        ]
                    });
                    write_frame(&mut peer, resp.as_object().unwrap()).unwrap();
                } else if op == "activate" {
                    activated_srv.lock().unwrap().push(req.clone());
                    let resp = json!({"active": true, "browser_title": req["title"]});
                    write_frame(&mut peer, resp.as_object().unwrap()).unwrap();
                }
            }
        });

        let all = list_all_tabs(Some(&tabs_dir)).unwrap();
        assert_eq!(all.len(), 4);

        // Ambiguous GitHub (2 visible matches)
        let (st_amb, msg_amb) =
            tabs::activate_by_name_with_clients("github", Some(&tabs_dir), || None).unwrap();
        assert_eq!(st_amb, "aclarar");
        assert!(msg_amb.to_lowercase().contains("varias pestañas"));

        // Unique Gmail match (incognito excluded) + Hyprland focus
        let fake_clients = vec![json!({
            "address": "0xaa11",
            "class": "zen",
            "title": "Recibidos - Gmail — Zen Browser",
            "mapped": true
        })];
        let (st_ok, msg_ok) =
            tabs::activate_by_name_with_clients("gmail", Some(&tabs_dir), move || {
                Some(fake_clients)
            })
            .unwrap();
        srv1.join().unwrap();

        assert_eq!(st_ok, "confirmada");
        assert_eq!(msg_ok, "");
        assert_eq!(activated.lock().unwrap().len(), 1);
        assert_eq!(activated.lock().unwrap()[0]["tabId"], 1);
        let log = get_dry_dispatch_log();
        assert_eq!(log.len(), 1);
        assert!(log[0]["lua_expr"]
            .as_str()
            .unwrap()
            .contains("address:0xaa11"));
    }
}
