//! Binario CLI `carlos-cal` para Waybar y gestión local.
//!
//! Genera salidas JSON de `waybar-clock` y `waybar-status`, consulta agenda/mes, gestiona tareas y controla el temporizador de estudio.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

use carlos_cal_core::time_lima::{
    MONTH_NAMES_ES, MONTH_SHORT_ES, day_bounds, days_in_month, format_duration_hm_compact,
    format_hhmm, format_time_12h, format_ts_local, from_ts_lima, now_lima, now_ts, parse_hhmm,
    parse_local_datetime, parse_ymd, today_ymd, utf8_truncate, weekday_for_ymd,
};
use carlos_cal_core::{CalDb, NewEvent, NewTask, TaskStatus, write_atomic};
use chrono::{Datelike, Timelike};
use serde_json::{Value, json};
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

const WDAY_SHORT_SUN0: [&str; 7] = ["dom", "lun", "mar", "mié", "jue", "vie", "sáb"];

fn print_json(val: &Value) {
    println!("{val}");
}

fn print_error_json(msg: &str) -> ExitCode {
    print_json(&json!({ "ok": false, "error": msg }));
    ExitCode::from(1)
}

fn pango_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn clock_alt_flag_path() -> PathBuf {
    if let Ok(rt) = env::var("XDG_RUNTIME_DIR")
        && !rt.is_empty() {
            return PathBuf::from(rt).join("carlos-clock-alt");
        }
    PathBuf::from("/tmp/carlos-clock-alt")
}

fn clock_alt_is_enabled() -> bool {
    fs::read_to_string(clock_alt_flag_path())
        .map(|s| s.starts_with('1'))
        .unwrap_or(false)
}

fn cmd_waybar_clock_toggle() -> ExitCode {
    let next = if clock_alt_is_enabled() { "0\n" } else { "1\n" };
    let _ = write_atomic(&clock_alt_flag_path(), next.as_bytes());
    let _ = Command::new("pkill")
        .args(["-RTMIN+11", "waybar"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    ExitCode::SUCCESS
}

fn cmd_init(db: &CalDb) -> ExitCode {
    print_json(&json!({
        "ok": true,
        "db_path": db.path().display().to_string(),
    }));
    ExitCode::SUCCESS
}

#[derive(Debug, Clone)]
struct DayItem {
    start_ts: i64,
    end_ts: i64,
    all_day: bool,
    is_task: bool,
    title: String,
}

fn collect_day_items(
    db: &CalDb,
    weekday: i32,
    day_start: i64,
    day_end: i64,
    include_tasks: bool,
) -> carlos_cal_core::Result<Vec<DayItem>> {
    let sched = db.get_schedule_for_weekday(weekday)?;
    let evs = db.get_events_range(day_start, day_end)?;
    let mut items = Vec::with_capacity(sched.len() + evs.len());

    for b in sched {
        items.push(DayItem {
            start_ts: day_start + i64::from(b.start_min) * 60,
            end_ts: day_start + i64::from(b.end_min) * 60,
            all_day: false,
            is_task: false,
            title: b.title,
        });
    }
    for e in evs {
        items.push(DayItem {
            start_ts: e.start_ts,
            end_ts: e.end_ts.unwrap_or(0),
            all_day: e.all_day,
            is_task: false,
            title: e.title,
        });
    }
    if include_tasks {
        let tasks = db.get_tasks_for_day(day_start, day_end, false)?;
        for t in tasks {
            if t.is_done() {
                continue;
            }
            let due = t.due_ts.unwrap_or(0);
            items.push(DayItem {
                start_ts: due,
                end_ts: due,
                all_day: false,
                is_task: true,
                title: t.title,
            });
        }
    }

    items.sort_by_key(|it| (it.start_ts, it.is_task));
    Ok(items)
}

fn cmd_waybar_status(db: &CalDb) -> ExitCode {
    let timer = match db.timer_status() {
        Ok(t) => t,
        Err(e) => return print_error_json(&e.to_string()),
    };

    let (y, mo, d, wd) = today_ymd();
    let Some((day_start, day_end)) = day_bounds(y, mo, d) else {
        return print_error_json("failed to compute day bounds");
    };
    let now = now_ts();

    let items = match collect_day_items(db, wd, day_start, day_end, true) {
        Ok(v) => v,
        Err(e) => return print_error_json(&e.to_string()),
    };

    let mut text = String::new();
    let mut css_class = "idle";

    if timer.active {
        let dur = format_duration_hm_compact(timer.elapsed_sec);
        text = format!("\u{f13ab} {dur}");
        css_class = "timer-active";
    } else {
        // 1) Evento/horario actualmente en curso
        let active_item = items.iter().find(|it| {
            if it.is_task || it.all_day {
                return false;
            }
            let eff_end = if it.end_ts > it.start_ts {
                it.end_ts
            } else {
                it.start_ts + 1800
            };
            it.start_ts <= now && eff_end > now
        });

        if let Some(chosen) = active_item {
            let short = utf8_truncate(&chosen.title, 18);
            text = format!("\u{f00f0} {short} en curso");
            css_class = "upcoming";
        } else {
            // 2) Próximo evento/horario en <= 90 minutos
            let upcoming = items.iter().find(|it| {
                if it.is_task || it.all_day {
                    return false;
                }
                let delta = it.start_ts - now;
                delta > 0 && delta <= 90 * 60
            });
            if let Some(chosen) = upcoming {
                let short = utf8_truncate(&chosen.title, 18);
                let rem_min = ((chosen.start_ts - now + 59) / 60).max(1);
                text = format!("\u{f00f0} {short} {rem_min}m");
                css_class = "upcoming";
            }
        }
    }

    let mut tooltip = String::new();
    if let Some(cur) = &timer.current {
        let dur = format_duration_hm_compact(timer.elapsed_sec);
        tooltip.push_str(&format!("Estudiando: {} ({dur})\n", cur.label));
    }

    let mut shown = 0_u32;
    for it in &items {
        if shown >= 3 {
            break;
        }
        let eff_end = if it.end_ts > it.start_ts {
            it.end_ts
        } else {
            it.start_ts + 1800
        };
        if !it.all_day && !it.is_task && eff_end < now {
            continue;
        }
        if it.all_day {
            tooltip.push_str(&format!("Todo el día  {}\n", it.title));
        } else if let Some(dt) = from_ts_lima(it.start_ts) {
            if it.is_task {
                tooltip.push_str(&format!(
                    "{:02}:{:02}  [Tarea] {}\n",
                    dt.hour(),
                    dt.minute(),
                    it.title
                ));
            } else {
                tooltip.push_str(&format!(
                    "{:02}:{:02}  {}\n",
                    dt.hour(),
                    dt.minute(),
                    it.title
                ));
            }
        }
        shown += 1;
    }

    if shown == 0 {
        tooltip.push_str("Sin eventos próximos hoy\n");
    }
    tooltip.push_str(&format!(
        "Estudio hoy: {}",
        format_duration_hm_compact(timer.today_sec)
    ));

    print_json(&json!({
        "text": text,
        "tooltip": tooltip,
        "class": css_class,
    }));
    ExitCode::SUCCESS
}

fn cmd_waybar_clock(db: &CalDb, force_alt: bool) -> ExitCode {
    let dt_now = now_lima();
    let cur_y = dt_now.year();
    let cur_mo = dt_now.month();
    let cur_d = dt_now.day();
    let cur_wd = dt_now.weekday().number_from_monday() as i32;
    let wday_sun0 = dt_now.weekday().num_days_from_sunday() as usize;
    let alt_mode = force_alt || clock_alt_is_enabled();

    let time_12h = format_time_12h(dt_now.hour(), dt_now.minute());
    let text = if alt_mode {
        format!(
            "{time_12h}  \u{f00ed} {} {:02}·{:02}·{:02}",
            WDAY_SHORT_SUN0[wday_sun0],
            cur_d,
            cur_mo,
            cur_y % 100
        )
    } else {
        time_12h
    };

    let (prev_y, prev_mo) = if cur_mo == 1 {
        (cur_y - 1, 12)
    } else {
        (cur_y, cur_mo - 1)
    };
    let (next_y, next_mo) = if cur_mo == 12 {
        (cur_y + 1, 1)
    } else {
        (cur_y, cur_mo + 1)
    };
    let ym = [(prev_y, prev_mo), (cur_y, cur_mo), (next_y, next_mo)];

    let mut sums = Vec::with_capacity(3);
    let mut first_wd = [0_i32; 3];
    let mut max_rows = 0_i32;

    for (m, &(yy, mm)) in ym.iter().enumerate() {
        let sum = db.get_month_summary(yy, mm).unwrap_or_else(|_| {
            carlos_cal_core::MonthSummary {
                year: yy,
                month: mm,
                days_in_month: days_in_month(yy, mm),
                days: [carlos_cal_core::MonthDay::default(); 32],
            }
        });
        let fwd = weekday_for_ymd(yy, mm, 1) - 1; // 0=Mon..6=Sun
        let rows = (fwd + sum.days_in_month as i32 + 6) / 7;
        first_wd[m] = fwd;
        if rows > max_rows {
            max_rows = rows;
        }
        sums.push(sum);
    }

    let mut sb = String::with_capacity(4096);
    sb.push_str("<span font_desc='JetBrainsMono Nerd Font 11'>");

    // Fila 1: encabezados de 3 meses (22 caracteres visibles c/u)
    for (m, &(yy, mm)) in ym.iter().enumerate() {
        if m > 0 {
            sb.push_str("  ");
        }
        let title = format!("{} {yy}", MONTH_NAMES_ES[mm as usize]);
        let tlen = title.chars().count();
        let pad_l = 22_usize.saturating_sub(tlen) / 2;
        let pad_r = 22_usize.saturating_sub(tlen + pad_l);
        let color = if m == 1 { "#f4f4f5" } else { "#a1a1aa" };
        sb.push_str(&format!(
            "<span color='{color}' weight='bold'>{}{title}{}</span>",
            " ".repeat(pad_l),
            " ".repeat(pad_r)
        ));
    }
    sb.push('\n');

    // Fila 2: días de la semana
    for m in 0..3 {
        if m > 0 {
            sb.push_str("  ");
        }
        sb.push_str("<span color='#71717a'> Lu Ma Mi Ju Vi Sa Do </span>");
    }
    sb.push('\n');

    // Filas del calendario
    for r in 0..max_rows {
        for m in 0..3 {
            if m > 0 {
                sb.push_str("  ");
            }
            let mut day_at = [0_u32; 7];
            let mut is_today = [false; 7];
            for c in 0..7 {
                let d = r * 7 + c as i32 - first_wd[m] + 1;
                if d >= 1 && d <= sums[m].days_in_month as i32 {
                    let du = d as u32;
                    day_at[c] = du;
                    is_today[c] = m == 1 && du == cur_d;
                }
            }
            for c in 0..7 {
                if c == 0 {
                    if !is_today[0] {
                        sb.push(' ');
                    }
                } else if !is_today[c - 1] && !is_today[c] {
                    sb.push(' ');
                }

                if day_at[c] == 0 {
                    sb.push_str("  ");
                } else if is_today[c] {
                    sb.push_str(&format!(
                        "<span background='#38bdf8' color='#0f121c' weight='bold'> {:2} </span>",
                        day_at[c]
                    ));
                } else if sums[m].days[day_at[c] as usize].event_count > 0
                    || sums[m].days[day_at[c] as usize].schedule_count > 0
                {
                    sb.push_str(&format!(
                        "<span color='#7dd3fc' weight='bold'>{:2}</span>",
                        day_at[c]
                    ));
                } else {
                    sb.push_str(&format!("<span color='#d4d4d8'>{:2}</span>", day_at[c]));
                }
            }
            if !is_today[6] {
                sb.push(' ');
            }
        }
        sb.push('\n');
    }

    sb.push_str("<span color='#3f3f46'>");
    sb.push_str(&"─".repeat(70));
    sb.push_str("</span>\n");

    // Pie de página: hasta 2 eventos hoy o próximo futuro
    if let Some((day_start, day_end)) = day_bounds(cur_y, cur_mo, cur_d) {
        let today_items = collect_day_items(db, cur_wd, day_start, day_end, false).unwrap_or_default();
        if !today_items.is_empty() {
            for (idx, it) in today_items.iter().take(2).enumerate() {
                if idx > 0 {
                    sb.push('\n');
                }
                let short = utf8_truncate(&it.title, 44);
                sb.push_str("<span color='#7dd3fc' weight='bold'>Hoy</span> <span color='#71717a'>·</span> ");
                if it.all_day {
                    sb.push_str("<span color='#a1a1aa'>Todo el día</span> <span color='#71717a'>·</span> <span color='#e4e4e7'>");
                } else if let Some(dt) = from_ts_lima(it.start_ts) {
                    let hm12 = format_time_12h(dt.hour(), dt.minute());
                    sb.push_str(&format!(
                        "<span color='#a1a1aa'>{hm12}</span> <span color='#71717a'>·</span> <span color='#e4e4e7'>"
                    ));
                } else {
                    sb.push_str("<span color='#e4e4e7'>");
                }
                sb.push_str(&pango_escape(&short));
                sb.push_str("</span>");
            }
        } else {
            let future = db
                .get_events_range(day_end + 1, day_end + 365 * 86_400)
                .unwrap_or_default();
            if let Some(next_ev) = future.iter().find(|e| e.start_ts > day_end) {
                let short = utf8_truncate(&next_ev.title, 36);
                let when_buf = if let Some(dt) = from_ts_lima(next_ev.start_ts) {
                    if next_ev.all_day {
                        format!("{:02} {}", dt.day(), MONTH_SHORT_ES[dt.month() as usize])
                    } else {
                        let hm12 = format_time_12h(dt.hour(), dt.minute());
                        format!(
                            "{:02} {} {hm12}",
                            dt.day(),
                            MONTH_SHORT_ES[dt.month() as usize]
                        )
                    }
                } else {
                    String::new()
                };
                sb.push_str("<span color='#a1a1aa'>Próximo:</span> <span color='#e4e4e7'>");
                sb.push_str(&pango_escape(&short));
                sb.push_str(&format!(
                    "</span> <span color='#71717a'>·</span> <span color='#7dd3fc'>{when_buf}</span>"
                ));
            } else {
                sb.push_str("<span color='#71717a'>Sin eventos próximos · Doble clic para abrir agenda</span>");
            }
        }
    }

    sb.push_str("</span>");

    print_json(&json!({
        "text": text,
        "alt": if alt_mode { "alt" } else { "default" },
        "tooltip": sb,
        "class": "clock",
    }));
    ExitCode::SUCCESS
}

fn cmd_agenda(db: &CalDb, date_arg: Option<&str>) -> ExitCode {
    let (y, mo, d, wd) = match date_arg {
        Some(s) if !s.is_empty() => match parse_ymd(s) {
            Ok((yy, mm, dd)) => (yy, mm, dd, weekday_for_ymd(yy, mm, dd)),
            Err(e) => return print_error_json(&e.to_string()),
        },
        _ => today_ymd(),
    };

    let Some((day_start, day_end)) = day_bounds(y, mo, d) else {
        return print_error_json("invalid date bounds");
    };

    let (sched, evs, tasks) = match (
        db.get_schedule_for_weekday(wd),
        db.get_events_range(day_start, day_end),
        db.get_tasks_for_day(day_start, day_end, true),
    ) {
        (Ok(s), Ok(e), Ok(t)) => (s, e, t),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
            return print_error_json(&e.to_string());
        }
    };

    let sched_json: Vec<Value> = sched
        .into_iter()
        .map(|b| {
            json!({
                "id": b.id,
                "weekday": b.weekday,
                "start_min": b.start_min,
                "end_min": b.end_min,
                "start": format_hhmm(b.start_min),
                "end": format_hhmm(b.end_min),
                "title": b.title,
                "location": b.location,
                "category": b.category,
            })
        })
        .collect();

    let evs_json: Vec<Value> = evs
        .into_iter()
        .map(|e| {
            let end_val = e.end_ts.map(Value::from).unwrap_or(Value::Null);
            let end_str = e
                .end_ts
                .map(|ts| Value::String(format_ts_local(ts)))
                .unwrap_or(Value::Null);
            json!({
                "id": e.id,
                "source": e.source,
                "title": e.title,
                "description": e.description,
                "start_ts": e.start_ts,
                "start": format_ts_local(e.start_ts),
                "end_ts": end_val,
                "end": end_str,
                "all_day": e.all_day,
                "category": e.category,
                "location": e.location,
                "calendar_name": e.calendar_name,
                "color_hex": e.color_hex,
                "is_schedule": e.is_schedule,
            })
        })
        .collect();

    let tasks_json: Vec<Value> = tasks
        .into_iter()
        .map(|t| {
            let due_val = t.due_ts.map(Value::from).unwrap_or(Value::Null);
            let due_str = t
                .due_ts
                .map(|ts| Value::String(format_ts_local(ts)))
                .unwrap_or(Value::Null);
            json!({
                "id": t.id,
                "source": t.source,
                "title": t.title,
                "course": t.course,
                "due_ts": due_val,
                "due": due_str,
                "status": t.status,
                "priority": t.priority,
                "notes": t.notes,
            })
        })
        .collect();

    print_json(&json!({
        "date": format!("{y:04}-{mo:02}-{d:02}"),
        "weekday": wd,
        "schedule": sched_json,
        "events": evs_json,
        "tasks": tasks_json,
    }));
    ExitCode::SUCCESS
}

fn cmd_month(db: &CalDb, args: &[String]) -> ExitCode {
    if args.len() < 2 {
        return print_error_json("usage: carlos-cal month <YYYY> <MM>");
    }
    let (Ok(year), Ok(month)) = (args[0].parse::<i32>(), args[1].parse::<u32>()) else {
        return print_error_json("invalid year or month");
    };
    let sum = match db.get_month_summary(year, month) {
        Ok(s) => s,
        Err(e) => return print_error_json(&e.to_string()),
    };

    let days_json: Vec<Value> = (1..=sum.days_in_month)
        .filter_map(|d| {
            let md = sum.days[d as usize];
            if md.event_count > 0 || md.task_count > 0 || md.schedule_count > 0 {
                Some(json!({
                    "day": d,
                    "events": md.event_count,
                    "tasks": md.task_count,
                    "schedule": md.schedule_count,
                }))
            } else {
                None
            }
        })
        .collect();

    print_json(&json!({
        "year": sum.year,
        "month": sum.month,
        "days_in_month": sum.days_in_month,
        "days": days_json,
    }));
    ExitCode::SUCCESS
}

fn cmd_add_event(db: &CalDb, args: &[String]) -> ExitCode {
    if args.len() < 2 {
        return print_error_json(
            "usage: carlos-cal add-event <title> <start_iso> [end_iso] [category] [location]",
        );
    }
    let title = &args[0];
    let start_iso = &args[1];
    let end_iso = args.get(2).map(String::as_str);
    let category = args.get(3).map(String::as_str).unwrap_or("general");
    let location = args.get(4).map(String::as_str).unwrap_or("");

    let (start_ts, all_day) = match parse_local_datetime(start_iso) {
        Ok(v) => v,
        Err(_) => {
            return print_error_json(
                "invalid start_iso, expected 'YYYY-MM-DD HH:MM' or 'YYYY-MM-DD'",
            );
        }
    };
    let end_ts = match end_iso {
        Some(s) if !s.is_empty() && s != "-" => match parse_local_datetime(s) {
            Ok((ts, _)) => Some(ts),
            Err(_) => {
                return print_error_json(
                    "invalid end_iso, expected 'YYYY-MM-DD HH:MM' or 'YYYY-MM-DD'",
                );
            }
        },
        _ => None,
    };

    match db.upsert_event(&NewEvent {
        external_id: None,
        source: "local",
        title,
        description: "",
        start_ts,
        end_ts,
        all_day,
        category,
        location,
        calendar_name: "Local",
        color_hex: None,
        is_schedule: false,
    }) {
        Ok(id) => {
            print_json(&json!({
                "ok": true,
                "id": id,
                "start_ts": start_ts,
                "end_ts": end_ts,
            }));
            ExitCode::SUCCESS
        }
        Err(e) => print_error_json(&e.to_string()),
    }
}

fn cmd_add_schedule(db: &CalDb, args: &[String]) -> ExitCode {
    if args.len() < 4 {
        return print_error_json(
            "usage: carlos-cal add-schedule <weekday 1..7> <HH:MM> <HH:MM> <title> [location] [category]",
        );
    }
    let Ok(weekday) = args[0].parse::<i32>() else {
        return print_error_json("weekday must be 1..7 (1=Mon..7=Sun)");
    };
    let (Ok(start_min), Ok(end_min)) = (parse_hhmm(&args[1]), parse_hhmm(&args[2])) else {
        return print_error_json("invalid HH:MM range");
    };
    if end_min <= start_min {
        return print_error_json("invalid HH:MM range");
    }
    let title = &args[3];
    let location = args.get(4).map(String::as_str).unwrap_or("");
    let category = args.get(5).map(String::as_str).unwrap_or("clase");

    match db.add_schedule(weekday, start_min, end_min, title, location, category) {
        Ok(id) => {
            print_json(&json!({ "ok": true, "id": id }));
            ExitCode::SUCCESS
        }
        Err(e) => print_error_json(&e.to_string()),
    }
}

fn cmd_add_task(db: &CalDb, args: &[String]) -> ExitCode {
    if args.is_empty() {
        return print_error_json("usage: carlos-cal add-task <title> [due_iso] [course]");
    }
    let title = &args[0];
    let due_iso = args.get(1).map(String::as_str);
    let course = args.get(2).map(String::as_str).unwrap_or("");

    let due_ts = match due_iso {
        Some(s) if !s.is_empty() && s != "-" => match parse_local_datetime(s) {
            Ok((ts, _)) => Some(ts),
            Err(_) => {
                return print_error_json(
                    "invalid due_iso, expected 'YYYY-MM-DD HH:MM' or 'YYYY-MM-DD'",
                );
            }
        },
        _ => None,
    };

    match db.upsert_task(&NewTask {
        external_id: None,
        source: "local",
        title,
        course,
        due_ts,
        status: TaskStatus::Pending,
        priority: 1,
        notes: "",
        item_type: "tarea",
        author: "Tú",
        preserve_done: false,
    }) {
        Ok(id) => {
            print_json(&json!({ "ok": true, "id": id }));
            ExitCode::SUCCESS
        }
        Err(e) => print_error_json(&e.to_string()),
    }
}

fn cmd_done_task(db: &CalDb, args: &[String]) -> ExitCode {
    let Some(id_str) = args.first() else {
        return print_error_json("usage: carlos-cal done-task <id>");
    };
    let Ok(id) = id_str.parse::<i64>() else {
        return print_error_json("invalid task id");
    };
    match db.set_task_status(id, TaskStatus::Done) {
        Ok(true) => {
            print_json(&json!({ "ok": true, "id": id, "status": "done" }));
            ExitCode::SUCCESS
        }
        Ok(false) => print_error_json("task id not found"),
        Err(e) => print_error_json(&e.to_string()),
    }
}

fn cmd_timer(db: &CalDb, args: &[String]) -> ExitCode {
    let Some(sub) = args.first().map(String::as_str) else {
        return print_error_json("usage: carlos-cal timer <start [label] | stop | status>");
    };

    match sub {
        "start" => {
            let label = args
                .get(1)
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Estudio");
            match db.timer_start(label) {
                Ok(id) => {
                    print_json(&json!({ "ok": true, "id": id, "label": label }));
                    ExitCode::SUCCESS
                }
                Err(e) => print_error_json(&e.to_string()),
            }
        }
        "stop" => match db.timer_stop() {
            Ok(Some(sess)) => {
                print_json(&json!({
                    "ok": true,
                    "stopped": true,
                    "id": sess.id,
                    "label": sess.label,
                    "duration_sec": sess.duration_sec,
                }));
                ExitCode::SUCCESS
            }
            Ok(None) => {
                print_json(&json!({ "ok": true, "stopped": false }));
                ExitCode::SUCCESS
            }
            Err(e) => print_error_json(&e.to_string()),
        },
        "status" => match db.timer_status() {
            Ok(st) => {
                if let Some(cur) = st.current {
                    print_json(&json!({
                        "active": true,
                        "id": cur.id,
                        "label": cur.label,
                        "start_ts": cur.start_ts,
                        "elapsed_sec": st.elapsed_sec,
                        "today_sec": st.today_sec,
                        "week_sec": st.week_sec,
                    }));
                } else {
                    print_json(&json!({
                        "active": false,
                        "id": Value::Null,
                        "label": Value::Null,
                        "start_ts": Value::Null,
                        "elapsed_sec": 0,
                        "today_sec": st.today_sec,
                        "week_sec": st.week_sec,
                    }));
                }
                ExitCode::SUCCESS
            }
            Err(e) => print_error_json(&e.to_string()),
        },
        _ => print_error_json("unknown timer subcommand, expected start|stop|status"),
    }
}

fn print_usage() {
    eprintln!(
        "Usage: carlos-cal <command> [args...]\n\
         Commands:\n  \
           init\n  \
           waybar-status\n  \
           waybar-clock [--alt]\n  \
           waybar-clock-toggle\n  \
           agenda [YYYY-MM-DD]\n  \
           month <YYYY> <MM>\n  \
           add-event <title> <start_iso> [end_iso] [category] [location]\n  \
           add-schedule <weekday 1..7> <HH:MM> <HH:MM> <title> [location] [category]\n  \
           add-task <title> [due_iso] [course]\n  \
           done-task <id>\n  \
           timer <start [label] | stop | status>"
    );
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return ExitCode::from(1);
    };

    if cmd == "-h" || cmd == "--help" {
        print_usage();
        return ExitCode::SUCCESS;
    }
    if cmd == "waybar-clock-toggle" {
        return cmd_waybar_clock_toggle();
    }

    let db = match CalDb::open_default() {
        Ok(d) => d,
        Err(e) => return print_error_json(&format!("failed to open sqlite database: {e}")),
    };

    let rest = &args[1..];
    match cmd {
        "init" => cmd_init(&db),
        "waybar-status" => cmd_waybar_status(&db),
        "waybar-clock" => {
            let force_alt = rest.first().is_some_and(|a| a == "--alt");
            cmd_waybar_clock(&db, force_alt)
        }
        "agenda" => cmd_agenda(&db, rest.first().map(String::as_str)),
        "month" => cmd_month(&db, rest),
        "add-event" => cmd_add_event(&db, rest),
        "add-schedule" => cmd_add_schedule(&db, rest),
        "add-task" => cmd_add_task(&db, rest),
        "done-task" => cmd_done_task(&db, rest),
        "timer" => cmd_timer(&db, rest),
        _ => print_error_json("unknown command"),
    }
}
