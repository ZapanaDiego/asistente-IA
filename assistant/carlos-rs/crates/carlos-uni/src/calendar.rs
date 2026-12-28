//! Conector de solo lectura para Google Calendar API v3, Google Tasks y `agenda-sync`.
//!
//! Porta en Rust la lógica de `carlos-universidad calendario` y `agenda-sync` (ventana ±14 días,
//! colores oficiales, limpieza HTML de descripciones y ejecución concurrente junto con Classroom).
//!
//! Versión: 0.1.0 | Último modelo IA: Gemini Helium (Medium)

use crate::classroom::classroom;
use crate::oauth::{UniConfig, api_get_with_config, pages, verified_token};
use carlos_types::lima_tz;
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::OnceLock;
use std::thread;

/// Scopes opcionales de solo lectura para Google Calendar y Google Tasks.
pub const OPTIONAL_READONLY_SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/calendar.readonly",
    "https://www.googleapis.com/auth/tasks.readonly",
];

fn default_event_palette() -> HashMap<String, String> {
    [
        ("1", "#7986cb"),  // Lavanda
        ("2", "#33b679"),  // Salvia
        ("3", "#8e24aa"),  // Uva
        ("4", "#e67c73"),  // Flamenco
        ("5", "#f6bf26"),  // Banana
        ("6", "#f4511e"),  // Mandarina
        ("7", "#039be5"),  // Pavo real
        ("8", "#616161"),  // Grafito
        ("9", "#3f51b5"),  // Arándano
        ("10", "#0b8043"), // Albahaca
        ("11", "#d50000"), // Tomate
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

fn load_saved_scopes(cfg: &UniConfig) -> HashSet<String> {
    let Ok(raw) = fs::read_to_string(&cfg.token_path) else {
        return HashSet::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return HashSet::new();
    };
    val.get("scopes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Convierte descripciones HTML de Google Calendar a texto plano limpio compactando líneas vacías.
pub fn clean_calendar_description(raw: &str) -> String {
    static RE_BR: OnceLock<Regex> = OnceLock::new();
    static RE_BLOCK: OnceLock<Regex> = OnceLock::new();
    static RE_TAG: OnceLock<Regex> = OnceLock::new();

    if raw.trim().is_empty() {
        return String::new();
    }
    let re_br = RE_BR.get_or_init(|| Regex::new(r"(?i)<br\s*/?>").expect("regex br"));
    let re_block =
        RE_BLOCK.get_or_init(|| Regex::new(r"(?i)</(?:p|div|li|tr)>").expect("regex block"));
    let re_tag = RE_TAG.get_or_init(|| Regex::new(r"<[^>]+>").expect("regex tag"));

    let s1 = re_br.replace_all(raw, "\n");
    let s2 = re_block.replace_all(&s1, "\n");
    let s3 = re_tag.replace_all(&s2, "");
    let decoded = s3
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");

    let mut out = Vec::new();
    let mut prev_empty = false;
    for line in decoded.lines() {
        let trimmed = line.trim_end();
        let is_empty = trimmed.trim().is_empty();
        if is_empty && prev_empty {
            continue;
        }
        out.push(trimmed);
        prev_empty = is_empty;
    }
    out.join("\n").trim().to_string()
}

fn parse_gcal_time(obj: Option<&Value>) -> (Option<i64>, bool) {
    let Some(map) = obj.and_then(Value::as_object) else {
        return (None, false);
    };
    if let Some(dt_str) = map.get("dateTime").and_then(Value::as_str) {
        let normalized = dt_str.replace('Z', "+00:00");
        if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
            return (Some(dt.timestamp()), false);
        }
        return (None, false);
    }
    if let Some(d_str) = map.get("date").and_then(Value::as_str) {
        let day_part: String = d_str.chars().take(10).collect();
        if let Ok(date) = NaiveDate::parse_from_str(&day_part, "%Y-%m-%d")
            && let Some(naive) = date.and_hms_opt(0, 0, 0)
            && let Some(dt) = lima_tz().from_local_datetime(&naive).earliest()
        {
            return (Some(dt.timestamp()), true);
        }
        return (None, true);
    }
    (None, false)
}

fn urlencode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn safe_pages(cfg: &UniConfig, url: &str, token: &str, key: &str) -> Vec<Value> {
    pages(cfg, url, token, key).unwrap_or_default()
}

fn fetch_google_tasks(
    cfg: &UniConfig,
    token: &str,
    time_min_ts: i64,
    time_max_ts: i64,
    saved_scopes: &HashSet<String>,
) -> Vec<Value> {
    if !saved_scopes.contains("https://www.googleapis.com/auth/tasks.readonly") {
        return Vec::new();
    }
    let root = "https://tasks.googleapis.com/tasks/v1";
    let Ok(lists) = pages(cfg, &format!("{root}/users/@me/lists?maxResults=50"), token, "items")
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for lst in lists {
        let lid = lst.get("id").and_then(Value::as_str).unwrap_or("");
        if lid.is_empty() {
            continue;
        }
        let lname = lst
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Google Tasks")
            .trim();
        let url = format!(
            "{root}/lists/{}/tasks?showCompleted=false&showHidden=false&maxResults=100",
            urlencode_component(lid)
        );
        for item in safe_pages(cfg, &url, token, "items") {
            if item.get("deleted").and_then(Value::as_bool).unwrap_or(false)
                || item.get("status").and_then(Value::as_str) == Some("completed")
            {
                continue;
            }
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if title.is_empty() {
                continue;
            }
            let due_ts = item
                .get("due")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(&s.replace('Z', "+00:00")).ok())
                .map(|dt| dt.with_timezone(&lima_tz()).timestamp());
            if let Some(ts) = due_ts
                && (ts < time_min_ts || ts > time_max_ts)
            {
                continue;
            }
            let tid = item.get("id").and_then(Value::as_str).unwrap_or(title);
            out.push(json!({
                "id": format!("gtasks:{lid}:{tid}"),
                "list_name": lname,
                "title": title,
                "notes": item.get("notes").and_then(Value::as_str).unwrap_or("").trim(),
                "due_ts": due_ts,
            }));
        }
    }
    out
}

/// Consulta Google Calendar API v3 (y Google Tasks si está autorizado) en modo estricto solo lectura.
pub fn google_calendar(
    cfg: &UniConfig,
    days_back: i64,
    days_ahead: i64,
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

    let saved_scopes = load_saved_scopes(cfg);
    if !saved_scopes.is_empty()
        && !saved_scopes.contains("https://www.googleapis.com/auth/calendar.readonly")
    {
        return Err(
            "Falta el permiso de solo lectura de Google Calendar (calendar.readonly). Ejecuta: carlos-universidad autorizar".to_string(),
        );
    }

    let root = "https://www.googleapis.com/calendar/v3";
    let mut palette = default_event_palette();
    if let Ok(colors_resp) = api_get_with_config(cfg, &format!("{root}/colors"), token)
        && let Some(ev_map) = colors_resp.get("event").and_then(Value::as_object)
    {
        for (cid, entry) in ev_map {
            if let Some(bg) = entry.get("background").and_then(Value::as_str) {
                palette.insert(cid.clone(), bg.to_string());
            }
        }
    }

    let cal_items = pages(
        cfg,
        &format!(
            "{root}/users/me/calendarList?maxResults=100&fields=items(id,summary,summaryOverride,backgroundColor,primary,selected,deleted,hidden),nextPageToken"
        ),
        token,
        "items",
    )?;

    let selected: Vec<Value> = cal_items
        .into_iter()
        .filter(|c| {
            !c.get("deleted").and_then(Value::as_bool).unwrap_or(false)
                && !c.get("hidden").and_then(Value::as_bool).unwrap_or(false)
                && (c.get("selected").and_then(Value::as_bool).unwrap_or(true)
                    || c.get("primary").and_then(Value::as_bool).unwrap_or(false))
        })
        .collect();

    let now_utc = Utc::now();
    let min_dt = now_utc - Duration::days(days_back.max(1));
    let max_dt = now_utc + Duration::days(days_ahead.max(1));
    let time_min = min_dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let time_max = max_dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let ev_fields = "items(id,status,summary,description,location,start,end,colorId,recurringEventId),nextPageToken";

    let mut calendars_out = Vec::new();
    let mut events_out: Vec<(i64, String, Value)> = Vec::new();

    for cal in &selected {
        let cal_id = cal.get("id").and_then(Value::as_str).unwrap_or("");
        if cal_id.is_empty() {
            continue;
        }
        let cal_name = cal
            .get("summaryOverride")
            .and_then(Value::as_str)
            .or_else(|| cal.get("summary").and_then(Value::as_str))
            .unwrap_or(cal_id)
            .trim();
        let cal_color = cal
            .get("backgroundColor")
            .and_then(Value::as_str)
            .unwrap_or("#38bdf8")
            .trim();
        let is_primary = cal.get("primary").and_then(Value::as_bool).unwrap_or(false);

        calendars_out.push(json!({
            "id": cal_id,
            "nombre": cal_name,
            "color_hex": cal_color,
            "primario": is_primary,
        }));

        let url = format!(
            "{root}/calendars/{}/events?singleEvents=true&orderBy=startTime&timeMin={}&timeMax={}&maxResults=250&fields={}",
            urlencode_component(cal_id),
            urlencode_component(&time_min),
            urlencode_component(&time_max),
            urlencode_component(ev_fields),
        );
        for ev in safe_pages(cfg, &url, token, "items") {
            if ev.get("status").and_then(Value::as_str) == Some("cancelled") {
                continue;
            }
            let (Some(start_ts), all_day) = parse_gcal_time(ev.get("start")) else {
                continue;
            };
            let (end_ts, _) = parse_gcal_time(ev.get("end"));
            let color_id = ev
                .get("colorId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let color_hex = palette
                .get(color_id)
                .map(String::as_str)
                .unwrap_or(cal_color);
            let title = ev
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("Sin título")
                .trim()
                .to_string();
            let desc = clean_calendar_description(
                ev.get("description").and_then(Value::as_str).unwrap_or(""),
            );
            let loc = ev
                .get("location")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let fallback_id = format!("{cal_id}:{start_ts}:{title}");
            let ev_id = ev
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_id);
            let is_recurring = ev.get("recurringEventId").is_some();
            let low_name = cal_name.to_lowercase();
            let is_schedule = !all_day
                && (!is_primary
                    || is_recurring
                    || low_name.contains("entrenamiento")
                    || low_name.contains("horario"));

            events_out.push((
                start_ts,
                title.clone(),
                json!({
                    "id": format!("gcal:{cal_id}:{ev_id}"),
                    "calendar_id": cal_id,
                    "calendar_name": cal_name,
                    "title": title,
                    "description": desc,
                    "location": loc,
                    "start_ts": start_ts,
                    "end_ts": end_ts,
                    "all_day": all_day,
                    "color_id": color_id,
                    "color_hex": color_hex,
                    "is_schedule": is_schedule,
                }),
            ));
        }
    }

    events_out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let sorted_events: Vec<Value> = events_out.into_iter().map(|(_, _, v)| v).collect();
    let gtasks = fetch_google_tasks(cfg, token, min_dt.timestamp(), max_dt.timestamp(), &saved_scopes);

    Ok(json!({
        "cuenta": cfg.email,
        "calendarios": calendars_out,
        "eventos": sorted_events,
        "google_tasks": gtasks,
    }))
}

/// Ejecuta en un solo proceso concurrente Classroom + Google Calendar + Google Tasks (solo lectura).
pub fn agenda_sync(
    cfg: &UniConfig,
    days_back: i64,
    days_ahead: i64,
    include_classroom: bool,
) -> Result<Value, String> {
    let token = verified_token(cfg)?;
    let (cls_res, cal_res) = thread::scope(|s| {
        let cls_handle = if include_classroom {
            Some(s.spawn(|| classroom(cfg, Some(&token))))
        } else {
            None
        };
        let cal_handle = s.spawn(|| google_calendar(cfg, days_back, days_ahead, Some(&token)));
        let cls_out = cls_handle.map(|h| h.join().unwrap_or_else(|_| Err("Hilo de Classroom falló".into())));
        let cal_out = cal_handle.join().unwrap_or_else(|_| Err("Hilo de Calendar falló".into()));
        (cls_out, cal_out)
    });

    let mut classroom_val = Value::Null;
    let mut classroom_err = Value::Null;
    if let Some(res) = cls_res {
        match res {
            Ok(v) => classroom_val = v,
            Err(e) => classroom_err = Value::String(e),
        }
    }

    let (calendar_val, calendar_err) = match cal_res {
        Ok(v) => (v, Value::Null),
        Err(e) => (Value::Null, Value::String(e)),
    };

    Ok(json!({
        "cuenta": cfg.email,
        "classroom": classroom_val,
        "classroom_error": classroom_err,
        "calendar": calendar_val,
        "calendar_error": calendar_err,
    }))
}
