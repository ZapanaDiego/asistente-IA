//! Interfaz gráfica flotante GTK4 + Layer Shell para Carlos Agenda (`carlos-cal-ui`).
//!
//! Diseño amplio (`1080 × 720`) en **modo solo lectura** sobre `agenda.json` (sin SQLite):
//! - **Hoy**: banner de Google Calendar/Classroom, resumen rápido, horario y eventos de hoy
//!   con su color real de Google Calendar, hora, badge `● EN CURSO` y descripción completa,
//!   además de tareas pendientes y anuncios recientes.
//! - **Horarios**: vista semanal navegable (Lunes a Domingo) sincronizada en solo lectura desde
//!   Google Calendar (`Entrenamiento` y calendarios activos) con color real, hora y descripción.
//! - **Tareas y Anuncios**: todas las tareas pendientes y anuncios recientes de Classroom.
//! - **Calendario**: cuadrícula mensual ampliada con puntos indicadores + detalle completo del día.
//! - **Horas**: temporizador de estudio en vivo con SwayNC No Molestar.

mod style;

use carlos_cal_core::config::home_dir;
use carlos_cal_core::time_lima::{
    MONTH_NAMES_ES, MONTH_SHORT_ES, WEEKDAY_CAP_ES, WEEKDAY_SHORT_ES, day_bounds,
    format_duration_hm_spaced, format_duration_hms, format_min_12h, format_time_12h, from_ts_lima,
    now_lima, now_ts, today_ymd, weekday_for_ymd,
};
use carlos_cal_core::{AgendaStore, Event, ScheduleBlock, Task, TaskStatus};
use chrono::{Datelike, NaiveDate, Timelike};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, CssProvider, Entry,
    EventControllerKey, Grid, Label, Orientation, PolicyType, ScrolledWindow, Stack,
    StackTransitionType, Switch,
};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use std::cell::RefCell;
use std::env;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const WEEKDAY_FULL_ES: [&str; 8] = [
    "",
    "Lunes",
    "Martes",
    "Miércoles",
    "Jueves",
    "Viernes",
    "Sábado",
    "Domingo",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TodayFilter {
    All,
    ScheduleAndEvents,
    Tasks,
    Announcements,
}

struct AppState {
    store: AgendaStore,

    // Header
    clock_label: Label,
    last_clock_text: String,
    tab_btn_today: Button,
    tab_btn_sched: Button,
    tab_btn_tasks: Button,
    tab_btn_cal: Button,
    tab_btn_hours: Button,
    sync_btn: Button,
    stack: Stack,
    sync_in_progress: bool,
    sync_done_flag: Arc<AtomicBool>,

    // Renderizado perezoso de pestañas ocultas (ahorra RAM GTK y CPU al abrir)
    dirty_today: bool,
    dirty_schedules: bool,
    dirty_tasks: bool,
    dirty_calendar: bool,

    // Tab 1: Hoy
    gcal_box: GtkBox,
    gcal_status_lbl: Option<Label>,
    gcal_sync_btn: Option<Button>,
    summary_label: Label,

    today_filter: TodayFilter,
    filter_btn_all: Button,
    filter_btn_sched: Button,
    filter_btn_tasks: Button,
    filter_btn_ann: Button,
    today_list_box: GtkBox,

    // Tab 2: Horarios (semana navegable en solo lectura desde Google Calendar)
    week_offset: i64,
    week_range_lbl: Label,
    sched_summary_lbl: Label,
    sched_list_box: GtkBox,

    // Tab 3: Tareas y Anuncios
    tasks_summary_lbl: Label,
    tasks_list_box: GtkBox,

    // Tab 4: Calendario
    cal_year: i32,
    cal_month: u32,
    sel_year: i32,
    sel_month: u32,
    sel_day: u32,
    cal_month_label: Label,
    cal_grid: Grid,
    cal_detail_title: Label,
    cal_detail_box: GtkBox,

    // Tab 5: Horas
    timer_badge: Label,
    timer_readout: Label,
    timer_label_entry: Entry,
    timer_dnd_switch: Switch,
    timer_action_btn: Button,
    stat_today_val: Label,
    stat_week_val: Label,
    timer_running: bool,
    timer_tick_active: bool,
}

type SharedState = Rc<RefCell<AppState>>;

fn spawn_detached(prog: &str, args: &[&str]) {
    let _ = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn notify_waybar() {
    spawn_detached("pkill", &["-RTMIN+11", "waybar"]);
    spawn_detached("pkill", &["-RTMIN+12", "waybar"]);
}

fn set_swaync_dnd(enable: bool) {
    spawn_detached("swaync-client", &[if enable { "--dnd-on" } else { "--dnd-off" }]);
}

fn format_ts_12h_time(ts: i64) -> String {
    from_ts_lima(ts)
        .map(|dt| format_time_12h(dt.hour(), dt.minute()))
        .unwrap_or_default()
}

fn format_ts_day_month(ts: i64) -> String {
    from_ts_lima(ts)
        .map(|dt| format!("{} {}", dt.day(), MONTH_SHORT_ES[dt.month() as usize]))
        .unwrap_or_default()
}

fn format_task_due(due_ts: Option<i64>) -> (String, &'static str) {
    let Some(ts) = due_ts else {
        return ("Sin fecha límite".into(), "cal-due-normal");
    };
    let now = now_ts();
    let diff = ts - now;
    let (ty, tmo, td, _) = today_ymd();
    let (today_start, today_end) = day_bounds(ty, tmo, td).unwrap_or((0, 0));
    let tbuf = format_ts_12h_time(ts);
    let dm = format_ts_day_month(ts);

    if diff < 0 {
        (format!("Vencida · {dm} · {tbuf}"), "cal-due-urgent")
    } else if diff <= 24 * 3600 {
        if ts >= today_start && ts <= today_end {
            (format!("Hoy · {tbuf}"), "cal-due-urgent")
        } else {
            (format!("Mañana · {tbuf}"), "cal-due-urgent")
        }
    } else if ts <= today_end + 86_400 {
        (format!("Mañana · {tbuf}"), "cal-due-soon")
    } else if diff <= 72 * 3600 {
        (format!("{dm} · {tbuf}"), "cal-due-soon")
    } else {
        (format!("{dm} · {tbuf}"), "cal-due-normal")
    }
}

fn clear_box(b: &GtkBox) {
    while let Some(child) = b.first_child() {
        b.remove(&child);
    }
}

fn clear_grid(g: &Grid) {
    while let Some(child) = g.first_child() {
        g.remove(&child);
    }
}

fn make_section_label(text: &str) -> Label {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("cal-section-title");
    lbl.set_xalign(0.0);
    lbl
}

fn make_chip(text: &str, variant_cls: &str, max_chars: i32) -> Label {
    let lbl = Label::new(Some(text));
    lbl.add_css_class("cal-chip");
    if !variant_cls.is_empty() {
        lbl.add_css_class(variant_cls);
    }
    if max_chars > 0 {
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        lbl.set_max_width_chars(max_chars);
    }
    lbl.set_valign(Align::Center);
    lbl
}

fn make_empty_card(message: &str) -> GtkBox {
    let empty = GtkBox::new(Orientation::Vertical, 4);
    empty.add_css_class("cal-empty-card");
    let lbl = Label::new(Some(message));
    lbl.add_css_class("cal-empty-title");
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    empty.append(&lbl);
    empty
}

fn update_clock(st: &mut AppState) {
    let dt = now_lima();
    let wd = dt.weekday().number_from_monday() as usize;
    let tbuf = format_time_12h(dt.hour(), dt.minute());
    let text = format!(
        "{tbuf} · {} {} {} {}",
        WEEKDAY_SHORT_ES[wd],
        dt.day(),
        MONTH_SHORT_ES[dt.month() as usize],
        dt.year()
    );
    if st.last_clock_text != text {
        st.clock_label.set_text(&text);
        st.last_clock_text = text;
    }
}

fn ensure_tab_rendered(state: &SharedState, name: &str) {
    let need = {
        let mut st = state.borrow_mut();
        match name {
            "today" => std::mem::replace(&mut st.dirty_today, false),
            "schedules" => std::mem::replace(&mut st.dirty_schedules, false),
            "tasks" => std::mem::replace(&mut st.dirty_tasks, false),
            "calendar" => std::mem::replace(&mut st.dirty_calendar, false),
            _ => false,
        }
    };
    if need {
        match name {
            "today" => refresh_today_tab(state),
            "schedules" => refresh_schedules_tab(state),
            "tasks" => refresh_tasks_tab(state),
            "calendar" => refresh_calendar_tab(state),
            _ => {}
        }
    }
}

fn switch_active_tab(state: &SharedState, name: &str) {
    {
        let st = state.borrow();
        st.stack.set_visible_child_name(name);
        st.tab_btn_today.remove_css_class("active");
        st.tab_btn_sched.remove_css_class("active");
        st.tab_btn_tasks.remove_css_class("active");
        st.tab_btn_cal.remove_css_class("active");
        st.tab_btn_hours.remove_css_class("active");
        match name {
            "today" => st.tab_btn_today.add_css_class("active"),
            "schedules" => st.tab_btn_sched.add_css_class("active"),
            "tasks" => st.tab_btn_tasks.add_css_class("active"),
            "calendar" => st.tab_btn_cal.add_css_class("active"),
            _ => st.tab_btn_hours.add_css_class("active"),
        }
    }
    if name == "hours" {
        ensure_study_timer_tick(state);
    } else {
        ensure_tab_rendered(state, name);
    }
}

/// Activa un tick de 1s ÚNICAMENTE mientras el temporizador de estudio está en curso.
/// Cuando está detenido, el consumo de wakeups por segundo cae a 0.
fn ensure_study_timer_tick(state: &SharedState) {
    let should_spawn = {
        let mut st = state.borrow_mut();
        refresh_timer_tab(&mut st);
        if st.timer_running && !st.timer_tick_active {
            st.timer_tick_active = true;
            true
        } else {
            false
        }
    };
    if should_spawn {
        let s = Rc::clone(state);
        glib::timeout_add_seconds_local(1, move || {
            let mut st = s.borrow_mut();
            refresh_timer_tab(&mut st);
            if st.timer_running {
                glib::ControlFlow::Continue
            } else {
                st.timer_tick_active = false;
                glib::ControlFlow::Break
            }
        });
    }
}

fn update_sync_indicators(st: &AppState) {
    if st.sync_in_progress {
        st.sync_btn.add_css_class("syncing");
        st.sync_btn.set_sensitive(false);
        if let Some(lbl) = &st.gcal_status_lbl {
            lbl.set_text("󰑐 Sincronizando Google Calendar y Classroom…");
            lbl.remove_css_class("synced");
            lbl.add_css_class("syncing");
        }
        if let Some(btn) = &st.gcal_sync_btn {
            btn.set_label("Sincronizando…");
            btn.set_sensitive(false);
        }
    } else {
        st.sync_btn.remove_css_class("syncing");
        st.sync_btn.set_sensitive(true);
        if let Some(btn) = &st.gcal_sync_btn {
            btn.set_label("Sincronizar");
            btn.set_sensitive(true);
        }
    }
}

fn arm_sync_watcher(state: &SharedState) {
    let s = Rc::clone(state);
    glib::timeout_add_local(Duration::from_millis(150), move || {
        let finished = {
            let mut st = s.borrow_mut();
            if !st.sync_in_progress {
                return glib::ControlFlow::Break;
            }
            if st.sync_done_flag.swap(false, Ordering::SeqCst) {
                st.sync_in_progress = false;
                true
            } else {
                false
            }
        };
        if finished {
            refresh_all(&s);
            update_sync_indicators(&s.borrow());
            notify_waybar();
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
}

fn trigger_sync_opts(state: &SharedState, if_stale_secs: Option<i64>) {
    // Si es sync automático al abrir, comprobar primero en memoria (< 1 µs) si agenda.json ya está fresco
    if let Some(min_age) = if_stale_secs
        && let Ok(updated_at) = state.borrow().store.with_data(|d| d.updated_at)
        && updated_at > 0
        && (now_ts() - updated_at) < min_age
    {
        return;
    }

    let flag = {
        let mut st = state.borrow_mut();
        if st.sync_in_progress {
            return;
        }
        st.sync_in_progress = true;
        st.sync_done_flag.store(false, Ordering::SeqCst);
        update_sync_indicators(&st);
        Arc::clone(&st.sync_done_flag)
    };

    std::thread::spawn(move || {
        if let Ok(home) = home_dir() {
            let sync_bin = home.join(".local/bin/carlos-cal-sync");
            let mut cmd = Command::new(sync_bin);
            if let Some(secs) = if_stale_secs {
                cmd.args(["--if-stale", &secs.to_string()]);
            }
            let _ = cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        flag.store(true, Ordering::SeqCst);
    });

    arm_sync_watcher(state);
}

fn trigger_sync(state: &SharedState) {
    trigger_sync_opts(state, None);
}

fn trigger_authorize_and_sync(state: &SharedState) {
    let flag = {
        let mut st = state.borrow_mut();
        if st.sync_in_progress {
            return;
        }
        st.sync_in_progress = true;
        st.sync_done_flag.store(false, Ordering::SeqCst);
        update_sync_indicators(&st);
        Arc::clone(&st.sync_done_flag)
    };

    std::thread::spawn(move || {
        if let Ok(home) = home_dir() {
            let uni_bin = home.join(".local/bin/carlos-universidad");
            let sync_bin = home.join(".local/bin/carlos-cal-sync");
            let auth_ok = Command::new(uni_bin)
                .arg("autorizar")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if auth_ok {
                let _ = Command::new(sync_bin)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
        flag.store(true, Ordering::SeqCst);
    });

    arm_sync_watcher(state);
}

/// Tarjeta en modo solo lectura para eventos y bloques de horario de Google Calendar.
/// Muestra el color exacto, la hora, si está en curso, el calendario y la descripción completa.
fn build_event_card(ev: &Event, show_date: bool, compact: bool) -> GtkBox {
    let (card_color_cls, chip_color_cls) = style::color_classes_for_hex(ev.color_hex.as_deref());
    let now = now_ts();
    let is_live = !ev.all_day
        && ev.start_ts <= now
        && ev.end_ts.unwrap_or(ev.start_ts + 1800) > now;

    let card = GtkBox::new(Orientation::Vertical, 6);
    card.add_css_class("cal-card");
    card.add_css_class(card_color_cls);

    // Fila superior: Hora destacada + Título + badge EN CURSO
    let header_row = GtkBox::new(Orientation::Horizontal, 10);

    let tbuf = if ev.all_day {
        "Todo el día".to_string()
    } else if let Some(en) = ev.end_ts.filter(|&e| e > ev.start_ts) {
        let dur = format_duration_hm_spaced(en - ev.start_ts);
        format!(
            "{} – {}  ({dur})",
            format_ts_12h_time(ev.start_ts),
            format_ts_12h_time(en)
        )
    } else {
        format_ts_12h_time(ev.start_ts)
    };
    let time_full = if show_date {
        format!("{} · {tbuf}", format_ts_day_month(ev.start_ts))
    } else {
        tbuf
    };

    let title_lbl = Label::new(Some(&ev.title));
    title_lbl.add_css_class("cal-item-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_wrap(true);
    title_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    header_row.append(&title_lbl);

    if is_live {
        header_row.append(&make_chip("● EN CURSO", "cal-chip-live", 0));
    }

    if !compact {
        let time_lbl = Label::new(Some(&time_full));
        time_lbl.add_css_class("cal-time-pill");
        time_lbl.set_xalign(1.0);
        header_row.append(&time_lbl);
    }
    card.append(&header_row);

    if compact {
        let time_lbl = Label::new(Some(&time_full));
        time_lbl.add_css_class("cal-time-pill");
        time_lbl.set_xalign(0.0);
        card.append(&time_lbl);
    }

    // Fila de chips: calendario con su colorcito + tipo + ubicación
    let meta = GtkBox::new(Orientation::Horizontal, 6);
    let cal_label = if !ev.calendar_name.is_empty() {
        format!("● {}", ev.calendar_name)
    } else if ev.is_schedule {
        "● Horario".to_string()
    } else {
        "● Google Calendar".to_string()
    };
    meta.append(&make_chip(&cal_label, chip_color_cls, 26));

    if !ev.location.is_empty() {
        meta.append(&make_chip(
            &format!("󰍎 {}", ev.location),
            "cal-chip-course",
            if compact { 18 } else { 32 },
        ));
    }
    card.append(&meta);

    // Descripción completa del evento/horario diseñado por Diego
    let desc = ev.description.trim();
    if !desc.is_empty() && desc != "This is an event reminder" {
        let desc_lbl = Label::new(Some(desc));
        desc_lbl.add_css_class("cal-item-desc");
        desc_lbl.set_xalign(0.0);
        desc_lbl.set_wrap(true);
        desc_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        desc_lbl.set_selectable(true);
        card.append(&desc_lbl);
    }

    card
}

fn build_local_schedule_card(blk: &ScheduleBlock, compact: bool) -> GtkBox {
    let card = GtkBox::new(Orientation::Vertical, 6);
    card.add_css_class("cal-card");
    card.add_css_class("gcal-c-lavender");

    let title_lbl = Label::new(Some(&blk.title));
    title_lbl.add_css_class("cal-item-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    card.append(&title_lbl);

    let dur_sec = i64::from((blk.end_min - blk.start_min).max(0)) * 60;
    let range = format!(
        "{} – {}  ({})",
        format_min_12h(blk.start_min),
        format_min_12h(blk.end_min),
        format_duration_hm_spaced(dur_sec)
    );
    let time_lbl = Label::new(Some(&range));
    time_lbl.add_css_class("cal-time-pill");
    time_lbl.set_xalign(if compact { 0.0 } else { 1.0 });

    let meta = GtkBox::new(Orientation::Horizontal, 6);
    meta.append(&make_chip(&format!("● {}", blk.category), "gcal-chip-lavender", 0));
    if !blk.location.is_empty() {
        meta.append(&make_chip(&blk.location, "cal-chip-course", 24));
    }
    if compact {
        card.append(&meta);
        card.append(&time_lbl);
    } else {
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        meta.append(&spacer);
        meta.append(&time_lbl);
        card.append(&meta);
    }
    card
}

fn build_task_card(state: &SharedState, task: &Task, compact: bool) -> GtkBox {
    let is_ann = task.is_announcement();
    let is_work = task.item_type == "trabajo";
    let now = now_ts();
    let is_urgent = !is_ann && task.due_ts.is_some_and(|d| d - now <= 24 * 3600);

    let card = GtkBox::new(Orientation::Horizontal, 12);
    card.add_css_class("cal-card");
    if is_ann {
        card.add_css_class("cal-card-announcement");
    } else if is_urgent {
        card.add_css_class("cal-card-urgent");
    } else {
        card.add_css_class("cal-card-task");
    }

    let done_btn = Button::with_label("✓");
    done_btn.add_css_class("cal-check-btn");
    done_btn.set_valign(Align::Center);
    done_btn.set_tooltip_text(Some(if is_ann {
        "Marcar anuncio como leído"
    } else {
        "Marcar como completada"
    }));
    let task_id = task.id;
    let st_clone = Rc::clone(state);
    done_btn.connect_clicked(move |_| {
        let updated = st_clone
            .borrow()
            .store
            .set_task_status(task_id, TaskStatus::Done)
            .unwrap_or(false);
        if updated {
            refresh_all(&st_clone);
            notify_waybar();
        }
    });
    card.append(&done_btn);

    let vbox = GtkBox::new(Orientation::Vertical, 6);
    vbox.set_hexpand(true);
    card.append(&vbox);

    let title_lbl = Label::new(Some(&task.title));
    title_lbl.add_css_class("cal-item-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    title_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    vbox.append(&title_lbl);

    let meta = GtkBox::new(Orientation::Horizontal, 6);
    if is_ann {
        meta.append(&make_chip("Anuncio", "cal-chip-announcement", 0));
    } else if is_work {
        meta.append(&make_chip(
            "Trabajo",
            if is_urgent { "cal-chip-urgent" } else { "cal-chip-task" },
            0,
        ));
    } else {
        meta.append(&make_chip(
            "Tarea",
            if is_urgent { "cal-chip-urgent" } else { "cal-chip-task" },
            0,
        ));
    }

    if !task.author.is_empty() {
        meta.append(&make_chip(
            &format!("󰀄 {}", task.author),
            "cal-chip-author",
            18,
        ));
    }
    if !task.course.is_empty() {
        meta.append(&make_chip(
            &task.course,
            "cal-chip-course",
            if compact { 18 } else { 30 },
        ));
    }

    let (due_buf, due_cls) = if is_ann {
        let ref_ts = task.due_ts.unwrap_or(task.updated_at);
        let text = if ref_ts > 0 {
            format!("Publicado {}", format_ts_day_month(ref_ts))
        } else {
            "Anuncio reciente".into()
        };
        (text, "cal-due-ann")
    } else {
        format_task_due(task.due_ts)
    };

    let due_lbl = Label::new(Some(&due_buf));
    due_lbl.add_css_class(due_cls);
    due_lbl.set_xalign(if compact { 0.0 } else { 1.0 });

    if compact {
        vbox.append(&meta);
        vbox.append(&due_lbl);
    } else {
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        meta.append(&spacer);
        meta.append(&due_lbl);
        vbox.append(&meta);
    }

    let note_lines: Vec<&str> = task
        .notes
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Enlace:") && !l.starts_with("https://"))
        .take(3)
        .collect();
    if !note_lines.is_empty() {
        let note_lbl = Label::new(Some(&note_lines.join(" · ")));
        note_lbl.add_css_class("cal-item-sub");
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        note_lbl.set_wrap_mode(pango::WrapMode::WordChar);
        vbox.append(&note_lbl);
    }

    card
}

fn refresh_gcal_banner(state: &SharedState) {
    let (gcal_box, syncing, api_connected, cal_names) = {
        let mut st = state.borrow_mut();
        clear_box(&st.gcal_box);
        st.gcal_status_lbl = None;
        st.gcal_sync_btn = None;
        let (api_connected, names) = st
            .store
            .with_data(|d| {
                (
                    d.calendar_api_connected,
                    d.calendars.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
                )
            })
            .unwrap_or((false, Vec::new()));
        (
            st.gcal_box.clone(),
            st.sync_in_progress,
            api_connected,
            names,
        )
    };

    if api_connected {
        let bar = GtkBox::new(Orientation::Horizontal, 10);
        bar.add_css_class("cal-gcal-bar");

        let cals_txt = if cal_names.is_empty() {
            "Google Calendar + Classroom".to_string()
        } else {
            cal_names.join(", ")
        };
        let status_lbl = Label::new(Some(&if syncing {
            "󰑐 Sincronizando Google Calendar y Classroom…".to_string()
        } else {
            format!("● Solo lectura · {cals_txt}")
        }));
        status_lbl.add_css_class("cal-sync-status");
        status_lbl.add_css_class(if syncing { "syncing" } else { "synced" });
        status_lbl.set_xalign(0.0);
        status_lbl.set_hexpand(true);
        status_lbl.set_ellipsize(pango::EllipsizeMode::End);
        bar.append(&status_lbl);

        let sync_btn = Button::with_label(if syncing {
            "Sincronizando…"
        } else {
            "Sincronizar"
        });
        sync_btn.add_css_class("cal-pill-btn");
        sync_btn.set_sensitive(!syncing);
        let st_c = Rc::clone(state);
        sync_btn.connect_clicked(move |_| trigger_sync(&st_c));
        bar.append(&sync_btn);

        gcal_box.append(&bar);

        let mut st = state.borrow_mut();
        st.gcal_status_lbl = Some(status_lbl);
        st.gcal_sync_btn = Some(sync_btn);
    } else {
        let card = GtkBox::new(Orientation::Horizontal, 12);
        card.add_css_class("cal-gcal-card");

        let info_box = GtkBox::new(Orientation::Vertical, 2);
        info_box.set_hexpand(true);
        let status_lbl = Label::new(Some(if syncing {
            "󰑐 Esperando autorización de Google Calendar…"
        } else {
            "⚠ Falta permiso solo lectura de Google Calendar (para ver Entrenamiento y colores)"
        }));
        status_lbl.add_css_class("cal-sync-status");
        status_lbl.add_css_class(if syncing { "syncing" } else { "warn" });
        status_lbl.set_xalign(0.0);
        status_lbl.set_wrap(true);
        info_box.append(&status_lbl);

        let sub = Label::new(Some(
            "Pulsa el botón para autorizar lectura en usuario@ejemplo.edu o ejecuta: carlos-universidad autorizar",
        ));
        sub.add_css_class("cal-muted");
        sub.set_xalign(0.0);
        sub.set_wrap(true);
        info_box.append(&sub);
        card.append(&info_box);

        let auth_btn = Button::with_label(if syncing {
            "Autorizando…"
        } else {
            "Autorizar Google Calendar"
        });
        auth_btn.add_css_class("cal-primary-btn");
        auth_btn.set_valign(Align::Center);
        auth_btn.set_sensitive(!syncing);
        let st_c = Rc::clone(state);
        auth_btn.connect_clicked(move |_| trigger_authorize_and_sync(&st_c));
        card.append(&auth_btn);

        gcal_box.append(&card);

        let mut st = state.borrow_mut();
        st.gcal_status_lbl = Some(status_lbl);
        st.gcal_sync_btn = Some(auth_btn);
    }
}

fn refresh_today_tab(state: &SharedState) {
    refresh_gcal_banner(state);

    let (list_box, filter, evs_today, local_sched_today, upcoming, pending_tasks, wd_today) = {
        let st = state.borrow();
        clear_box(&st.today_list_box);

        let (y, m, d, wd) = today_ymd();
        let (day_start, day_end) = day_bounds(y, m, d).unwrap_or((0, 0));
        let now = now_ts();

        let evs_today = st
            .store
            .get_events_range(day_start, day_end)
            .unwrap_or_default();
        let local_sched_today = st.store.get_schedule_for_weekday(wd).unwrap_or_default();
        let upcoming = st
            .store
            .get_events_range(day_end + 1, now + 14 * 86_400)
            .unwrap_or_default();
        let tasks = st.store.get_pending_tasks().unwrap_or_default();

        let n_tasks = tasks.iter().filter(|t| !t.is_announcement()).count();
        let n_ann = tasks.iter().filter(|t| t.is_announcement()).count();
        st.summary_label.set_text(&format!(
            "Hoy ({}): {} bloque(s)/evento(s)  ·  Próximas 2 semanas: {}  ·  {} tarea(s)  ·  {} anuncio(s)",
            WEEKDAY_FULL_ES[wd as usize],
            evs_today.len() + local_sched_today.len(),
            upcoming.len(),
            n_tasks,
            n_ann
        ));

        (
            st.today_list_box.clone(),
            st.today_filter,
            evs_today,
            local_sched_today,
            upcoming,
            tasks,
            wd,
        )
    };

    let (y, m, d, _) = today_ymd();
    let (day_start, _) = day_bounds(y, m, d).unwrap_or((0, 0));
    let show_sched = matches!(filter, TodayFilter::All | TodayFilter::ScheduleAndEvents);
    let show_tasks = matches!(filter, TodayFilter::All | TodayFilter::Tasks);
    let show_ann = matches!(filter, TodayFilter::All | TodayFilter::Announcements);

    let mut total_rendered = 0_usize;

    if show_sched {
        list_box.append(&make_section_label(&format!(
            "HORARIO Y EVENTOS DE HOY ({})",
            WEEKDAY_FULL_ES[wd_today as usize].to_uppercase()
        )));
        if evs_today.is_empty() && local_sched_today.is_empty() {
            list_box.append(&make_empty_card(
                "Sin bloques horarios ni eventos registrados hoy.",
            ));
        } else {
            for blk in &local_sched_today {
                list_box.append(&build_local_schedule_card(blk, false));
                total_rendered += 1;
            }
            for ev in &evs_today {
                list_box.append(&build_event_card(ev, false, false));
                total_rendered += 1;
            }
        }

        if !upcoming.is_empty() {
            list_box.append(&make_section_label("PRÓXIMAS 2 SEMANAS"));
            for ev in upcoming.iter().take(16) {
                list_box.append(&build_event_card(ev, true, false));
                total_rendered += 1;
            }
        }
    }

    if show_tasks || show_ann {
        let cutoff = day_start - 14 * 86_400;
        if show_tasks {
            let active_dated: Vec<&Task> = pending_tasks
                .iter()
                .filter(|t| !t.is_announcement() && t.due_ts.is_some_and(|dt| dt >= cutoff))
                .collect();
            let active_undated: Vec<&Task> = pending_tasks
                .iter()
                .filter(|t| !t.is_announcement() && t.due_ts.is_none())
                .collect();
            list_box.append(&make_section_label(&format!(
                "TAREAS Y TRABAJOS PENDIENTES ({})",
                active_dated.len() + active_undated.len()
            )));
            if active_dated.is_empty() && active_undated.is_empty() {
                list_box.append(&make_empty_card("Sin tareas pendientes vigentes."));
            } else {
                for t in active_dated.into_iter().chain(active_undated) {
                    list_box.append(&build_task_card(state, t, false));
                    total_rendered += 1;
                }
            }
        }
        if show_ann {
            let anns: Vec<&Task> = pending_tasks
                .iter()
                .filter(|t| t.is_announcement())
                .collect();
            list_box.append(&make_section_label(&format!(
                "ANUNCIOS RECIENTES ({})",
                anns.len()
            )));
            if anns.is_empty() {
                list_box.append(&make_empty_card("Sin anuncios recientes pendientes."));
            } else {
                for t in anns {
                    list_box.append(&build_task_card(state, t, false));
                    total_rendered += 1;
                }
            }
        }
    }

    let _ = total_rendered;
}

fn refresh_schedules_tab(state: &SharedState) {
    let (list_box, monday, today_date, week_evs, local_sched) = {
        let st = state.borrow();
        clear_box(&st.sched_list_box);

        let now = now_lima().date_naive();
        let this_monday = now - chrono::Duration::days(i64::from(now.weekday().num_days_from_monday()));
        let monday = this_monday + chrono::Duration::weeks(st.week_offset);
        let sunday = monday + chrono::Duration::days(6);

        let range_str = format!(
            "Semana del {} {} al {} {} {}",
            monday.day(),
            MONTH_SHORT_ES[monday.month() as usize],
            sunday.day(),
            MONTH_SHORT_ES[sunday.month() as usize],
            sunday.year()
        );
        st.week_range_lbl.set_text(&range_str);

        let (ws, _) = day_bounds(monday.year(), monday.month(), monday.day()).unwrap_or((0, 0));
        let (_, we) = day_bounds(sunday.year(), sunday.month(), sunday.day()).unwrap_or((0, 0));

        let week_evs = st.store.get_events_range(ws, we).unwrap_or_default();
        let local_sched = st.store.get_all_schedule().unwrap_or_default();
        let total_blocks = week_evs.len() + local_sched.len();
        st.sched_summary_lbl.set_text(&format!(
            "Vista semanal (solo lectura desde Google Calendar)  ·  {total_blocks} bloque(s) esta semana"
        ));

        (st.sched_list_box.clone(), monday, now, week_evs, local_sched)
    };

    for offset in 0..7_i64 {
        let date: NaiveDate = monday + chrono::Duration::days(offset);
        let wd = date.weekday().number_from_monday() as i32;
        let Some((ds, de)) = day_bounds(date.year(), date.month(), date.day()) else {
            continue;
        };

        let day_evs: Vec<&Event> = week_evs
            .iter()
            .filter(|ev| {
                (ev.start_ts >= ds && ev.start_ts <= de)
                    || ev.end_ts.is_some_and(|end| ev.start_ts <= de && end > ds)
            })
            .collect();
        let day_local: Vec<&ScheduleBlock> = local_sched
            .iter()
            .filter(|b| b.weekday == wd)
            .collect();

        let is_today_tag = if date == today_date { " · HOY" } else { "" };
        let day_title = format!(
            "{} {} de {}{is_today_tag}  ({} bloque(s))",
            WEEKDAY_FULL_ES[wd as usize],
            date.day(),
            MONTH_NAMES_ES[date.month() as usize],
            day_evs.len() + day_local.len()
        );
        let day_hdr = Label::new(Some(&day_title));
        day_hdr.add_css_class("cal-day-group-hdr");
        day_hdr.set_xalign(0.0);
        list_box.append(&day_hdr);

        if day_evs.is_empty() && day_local.is_empty() {
            list_box.append(&make_empty_card("Sin bloques programados este día."));
        } else {
            for blk in day_local {
                list_box.append(&build_local_schedule_card(blk, false));
            }
            for ev in day_evs {
                list_box.append(&build_event_card(ev, false, false));
            }
        }
    }
}

fn refresh_tasks_tab(state: &SharedState) {
    let (list_box, pending_tasks, schedule_highlights) = {
        let st = state.borrow();
        clear_box(&st.tasks_list_box);
        let tasks = st.store.get_pending_tasks().unwrap_or_default();
        let now = now_ts();
        let horizon = now + 14 * 86_400;
        let upcoming_evs = st.store.get_events_range(now - 3600, horizon).unwrap_or_default();
        // Recordatorios, entregas o avisos dentro de tu propio horario de Google Calendar
        let highlights: Vec<Event> = upcoming_evs
            .into_iter()
            .filter(|ev| {
                let low = ev.title.to_lowercase();
                low.contains("recordatorio")
                    || low.contains("prioridad")
                    || low.contains("reunión")
                    || low.contains("reunion")
                    || low.contains("postulacion")
                    || low.contains("postulación")
                    || low.contains("proyecto")
                    || !ev.is_schedule
            })
            .collect();

        let n_tasks = tasks.iter().filter(|t| !t.is_announcement()).count();
        let n_ann = tasks.iter().filter(|t| t.is_announcement()).count();
        st.tasks_summary_lbl.set_text(&format!(
            "Ventana ±2 semanas  ·  {} aviso(s) de tu horario  ·  {} tarea(s)  ·  {} anuncio(s)",
            highlights.len(),
            n_tasks,
            n_ann
        ));
        (st.tasks_list_box.clone(), tasks, highlights)
    };

    let only_tasks: Vec<&Task> = pending_tasks
        .iter()
        .filter(|t| !t.is_announcement())
        .collect();
    let only_anns: Vec<&Task> = pending_tasks
        .iter()
        .filter(|t| t.is_announcement())
        .collect();

    list_box.append(&make_section_label(&format!(
        "RECORDATORIOS Y EVENTOS DE TU HORARIO (PRÓXIMAS 2 SEMANAS · {})",
        schedule_highlights.len()
    )));
    if schedule_highlights.is_empty() {
        list_box.append(&make_empty_card(
            "Sin recordatorios ni eventos destacados en las próximas 2 semanas.",
        ));
    } else {
        for ev in &schedule_highlights {
            list_box.append(&build_event_card(ev, true, false));
        }
    }

    list_box.append(&make_section_label(&format!(
        "TAREAS Y TRABAJOS VIGENTES (±2 SEMANAS · {})",
        only_tasks.len()
    )));
    if only_tasks.is_empty() {
        list_box.append(&make_empty_card("Sin tareas vigentes en las últimas 2 semanas."));
    } else {
        for t in only_tasks {
            list_box.append(&build_task_card(state, t, false));
        }
    }

    list_box.append(&make_section_label(&format!(
        "ANUNCIOS RECIENTES (ÚLTIMAS 2 SEMANAS · {})",
        only_anns.len()
    )));
    if only_anns.is_empty() {
        list_box.append(&make_empty_card("Sin anuncios en las últimas 2 semanas."));
    } else {
        for t in only_anns {
            list_box.append(&build_task_card(state, t, false));
        }
    }
}

fn refresh_calendar_detail(state: &SharedState) {
    let (detail_box, local_sched, evs, tasks) = {
        let st = state.borrow();
        clear_box(&st.cal_detail_box);
        let wd = weekday_for_ymd(st.sel_year, st.sel_month, st.sel_day);
        let hdr = format!(
            "{} {} de {} {}",
            WEEKDAY_FULL_ES[wd as usize],
            st.sel_day,
            MONTH_NAMES_ES[st.sel_month as usize],
            st.sel_year
        );
        st.cal_detail_title.set_text(&hdr);

        let (day_start, day_end) = day_bounds(st.sel_year, st.sel_month, st.sel_day).unwrap_or((0, 0));
        let local_sched = st.store.get_schedule_for_weekday(wd).unwrap_or_default();
        let evs = st
            .store
            .get_events_range(day_start, day_end)
            .unwrap_or_default();
        let tasks = st
            .store
            .get_tasks_for_day(day_start, day_end, false)
            .unwrap_or_default();
        (st.cal_detail_box.clone(), local_sched, evs, tasks)
    };

    let sched_evs: Vec<&Event> = evs.iter().filter(|e| e.is_schedule).collect();
    let other_evs: Vec<&Event> = evs.iter().filter(|e| !e.is_schedule).collect();
    let only_tasks: Vec<&Task> = tasks.iter().filter(|t| !t.is_announcement()).collect();
    let only_anns: Vec<&Task> = tasks.iter().filter(|t| t.is_announcement()).collect();

    let mut total = 0_usize;
    if !sched_evs.is_empty() || !local_sched.is_empty() {
        detail_box.append(&make_section_label("HORARIO DEL DÍA"));
        for blk in &local_sched {
            detail_box.append(&build_local_schedule_card(blk, true));
            total += 1;
        }
        for ev in sched_evs {
            detail_box.append(&build_event_card(ev, false, true));
            total += 1;
        }
    }
    if !other_evs.is_empty() {
        detail_box.append(&make_section_label("EVENTOS"));
        for ev in other_evs {
            detail_box.append(&build_event_card(ev, false, true));
            total += 1;
        }
    }
    if !only_tasks.is_empty() {
        detail_box.append(&make_section_label("TAREAS Y ENTREGAS"));
        for t in only_tasks {
            detail_box.append(&build_task_card(state, t, true));
            total += 1;
        }
    }
    if !only_anns.is_empty() {
        detail_box.append(&make_section_label("ANUNCIOS"));
        for t in only_anns {
            detail_box.append(&build_task_card(state, t, true));
            total += 1;
        }
    }
    if total == 0 {
        detail_box.append(&make_empty_card(
            "Sin horarios, eventos, tareas ni anuncios registrados este día.",
        ));
    }
}

fn refresh_calendar_tab(state: &SharedState) {
    let (grid, cal_year, cal_month, sel_year, sel_month, sel_day, summary) = {
        let st = state.borrow();
        let mtitle = format!("{} {}", MONTH_NAMES_ES[st.cal_month as usize], st.cal_year);
        st.cal_month_label.set_text(&mtitle);
        clear_grid(&st.cal_grid);
        let summary = st.store.get_month_summary(st.cal_year, st.cal_month).ok();
        (
            st.cal_grid.clone(),
            st.cal_year,
            st.cal_month,
            st.sel_year,
            st.sel_month,
            st.sel_day,
            summary,
        )
    };

    for col in 0..7 {
        let lbl = Label::new(Some(WEEKDAY_CAP_ES[col + 1]));
        lbl.add_css_class("cal-grid-hdr");
        grid.attach(&lbl, col as i32, 0, 1, 1);
    }

    let Some(summary) = summary else {
        refresh_calendar_detail(state);
        return;
    };

    let first_wd = weekday_for_ymd(cal_year, cal_month, 1);
    let (ty, tm_cur, td, _) = today_ymd();
    let mut col = first_wd - 1;
    let mut row = 1_i32;

    for d in 1..=summary.days_in_month {
        let btn = Button::new();
        btn.add_css_class("cal-day-btn");
        if cal_year == ty && cal_month == tm_cur && d == td {
            btn.add_css_class("cal-day-today");
        }
        if cal_year == sel_year && cal_month == sel_month && d == sel_day {
            btn.add_css_class("cal-day-selected");
        }

        let cell = GtkBox::new(Orientation::Vertical, 1);
        cell.set_halign(Align::Center);
        cell.set_valign(Align::Center);

        let num_lbl = Label::new(Some(&d.to_string()));
        num_lbl.add_css_class("cal-day-num");
        cell.append(&num_lbl);

        let md = summary.days[d as usize];
        let has_sched = md.schedule_count > 0;
        let has_ev = md.event_count > 0;
        let has_task = md.task_count > 0;
        if has_sched || has_ev || has_task {
            let dots = GtkBox::new(Orientation::Horizontal, 3);
            dots.set_halign(Align::Center);
            if has_sched {
                let ds = Label::new(Some("•"));
                ds.add_css_class("cal-dot-sched");
                dots.append(&ds);
            }
            if has_ev {
                let de = Label::new(Some("•"));
                de.add_css_class("cal-dot-ev");
                dots.append(&de);
            }
            if has_task {
                let dt = Label::new(Some("•"));
                dt.add_css_class("cal-dot-task");
                dots.append(&dt);
            }
            cell.append(&dots);
        }

        btn.set_child(Some(&cell));
        let st_c = Rc::clone(state);
        btn.connect_clicked(move |_| {
            {
                let mut st = st_c.borrow_mut();
                st.sel_year = st.cal_year;
                st.sel_month = st.cal_month;
                st.sel_day = d;
            }
            refresh_calendar_tab(&st_c);
        });

        grid.attach(&btn, col, row, 1, 1);
        col += 1;
        if col >= 7 {
            col = 0;
            row += 1;
        }
    }

    refresh_calendar_detail(state);
}

fn refresh_timer_tab(st: &mut AppState) {
    let Ok(ts) = st.store.timer_status() else {
        return;
    };
    st.timer_running = ts.active;
    st.timer_readout.set_text(&format_duration_hms(if ts.active {
        ts.elapsed_sec
    } else {
        0
    }));

    if ts.active {
        let lbl = ts
            .current
            .as_ref()
            .map(|c| c.label.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Estudio");
        st.timer_badge.set_text(&format!("● EN SESIÓN · {lbl}"));
        st.timer_badge.add_css_class("running");
        st.timer_readout.add_css_class("running");
        st.timer_action_btn.set_label("■  Detener sesión");
        st.timer_action_btn.add_css_class("stop");
        st.timer_label_entry.set_sensitive(false);
    } else {
        st.timer_badge.set_text("○ LISTO PARA ENFOCARTE");
        st.timer_badge.remove_css_class("running");
        st.timer_readout.remove_css_class("running");
        st.timer_action_btn.set_label("▶  Iniciar sesión");
        st.timer_action_btn.remove_css_class("stop");
        st.timer_label_entry.set_sensitive(true);
    }

    st.stat_today_val
        .set_text(&format_duration_hm_spaced(ts.today_sec));
    st.stat_week_val
        .set_text(&format_duration_hm_spaced(ts.week_sec));
}

fn refresh_all(state: &SharedState) {
    let visible = {
        let mut st = state.borrow_mut();
        update_clock(&mut st);
        st.dirty_today = true;
        st.dirty_schedules = true;
        st.dirty_tasks = true;
        st.dirty_calendar = true;
        st.stack
            .visible_child_name()
            .map(|g| g.to_string())
            .unwrap_or_else(|| "today".to_string())
    };
    ensure_study_timer_tick(state);
    ensure_tab_rendered(state, &visible);
}

/// Lock de instancia única con toggle instantáneo por `flock` + `SIGTERM`.
enum LockResult {
    Acquired(File),
    ToggledExisting,
    Failed,
}

fn acquire_lock_or_toggle() -> LockResult {
    let pid_path = match env::var("XDG_RUNTIME_DIR") {
        Ok(rt) if !rt.is_empty() => PathBuf::from(rt).join("carlos-cal-ui.pid"),
        _ => {
            // SAFETY: getuid es siempre seguro.
            let uid = unsafe { libc::getuid() };
            PathBuf::from(format!("/tmp/carlos-cal-ui-{uid}.pid"))
        }
    };

    let Ok(file) = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&pid_path)
    else {
        return LockResult::Failed;
    };

    // SAFETY: fd válido y flags POSIX estándar.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN)
        {
            let mut buf = [0_u8; 32];
            if let Ok(n) = file.read_at(&mut buf, 0)
                && let Ok(s) = std::str::from_utf8(&buf[..n])
                && let Ok(pid) = s.trim().parse::<libc::pid_t>()
            {
                let my_pid = std::process::id() as libc::pid_t;
                if pid > 1 && pid != my_pid {
                    // SAFETY: enviamos SIGTERM al proceso de la instancia previa.
                    unsafe {
                        libc::kill(pid, libc::SIGTERM);
                    }
                }
            }
            return LockResult::ToggledExisting;
        }
        return LockResult::Failed;
    }

    let pid_line = format!("{:<15}\n", std::process::id());
    let _ = file.write_at(pid_line.as_bytes(), 0);
    LockResult::Acquired(file)
}

fn on_activate(app: &Application) {
    let Ok(store) = AgendaStore::open_default() else {
        eprintln!("carlos-cal-ui: no se pudo abrir agenda.json");
        app.quit();
        return;
    };

    let css = CssProvider::new();
    css.load_from_string(style::CARLOS_CAL_UI_CSS);
    if let Some(display) = gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(
            &display,
            &css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let window = ApplicationWindow::builder()
        .application(app)
        .title("Carlos Calendar")
        .default_width(1080)
        .default_height(720)
        .resizable(false)
        .build();

    if gtk4_layer_shell::is_supported() {
        window.init_layer_shell();
        window.set_namespace(Some("carlos-calendar"));
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, false);
        window.set_anchor(Edge::Right, false);
        window.set_anchor(Edge::Bottom, false);
        window.set_margin(Edge::Top, 36);
        window.set_keyboard_mode(KeyboardMode::OnDemand);
    }

    let key_ctrl = EventControllerKey::new();
    let app_esc = app.clone();
    key_ctrl.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape {
            app_esc.quit();
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(key_ctrl);

    let panel = GtkBox::new(Orientation::Vertical, 10);
    panel.add_css_class("cal-panel");
    window.set_child(Some(&panel));

    // Header
    let header = GtkBox::new(Orientation::Horizontal, 8);
    header.add_css_class("cal-header");

    let clock_label = Label::new(None);
    clock_label.add_css_class("cal-clock");
    clock_label.set_xalign(0.0);
    clock_label.set_hexpand(true);
    header.append(&clock_label);

    let tab_btn_today = Button::with_label("Hoy");
    let tab_btn_sched = Button::with_label("Horarios");
    let tab_btn_tasks = Button::with_label("Tareas y Anuncios");
    let tab_btn_cal = Button::with_label("Calendario");
    let tab_btn_hours = Button::with_label("Horas");
    for b in [
        &tab_btn_today,
        &tab_btn_sched,
        &tab_btn_tasks,
        &tab_btn_cal,
        &tab_btn_hours,
    ] {
        b.add_css_class("cal-tab-btn");
        header.append(b);
    }

    let sync_btn = Button::with_label("󰑐");
    sync_btn.add_css_class("cal-icon-btn");
    sync_btn.set_tooltip_text(Some("Sincronizar Google Calendar y Classroom"));
    header.append(&sync_btn);

    let close_btn = Button::with_label("✕");
    close_btn.add_css_class("cal-icon-btn");
    close_btn.add_css_class("close-btn");
    close_btn.set_tooltip_text(Some("Cerrar (Esc)"));
    let app_close = app.clone();
    close_btn.connect_clicked(move |_| app_close.quit());
    header.append(&close_btn);
    panel.append(&header);

    let stack = Stack::new();
    stack.set_transition_type(StackTransitionType::Crossfade);
    stack.set_transition_duration(120);
    stack.set_vexpand(true);

    // ---- Tab 1: Hoy ----
    let today_root = GtkBox::new(Orientation::Vertical, 10);
    let gcal_box = GtkBox::new(Orientation::Vertical, 0);
    today_root.append(&gcal_box);

    let summary_bar = GtkBox::new(Orientation::Horizontal, 8);
    summary_bar.add_css_class("cal-summary-bar");
    let summary_label = Label::new(None);
    summary_label.add_css_class("cal-summary-pill");
    summary_label.set_xalign(0.0);
    summary_label.set_hexpand(true);
    summary_bar.append(&summary_label);
    today_root.append(&summary_bar);

    let top = GtkBox::new(Orientation::Horizontal, 8);
    let filter_btn_all = Button::with_label("Todo");
    let filter_btn_sched = Button::with_label("Horario y Eventos");
    let filter_btn_tasks = Button::with_label("Tareas");
    let filter_btn_ann = Button::with_label("Anuncios");
    filter_btn_all.add_css_class("cal-filter-btn");
    filter_btn_all.add_css_class("active");
    filter_btn_sched.add_css_class("cal-filter-btn");
    filter_btn_sched.add_css_class("filter-sched");
    filter_btn_tasks.add_css_class("cal-filter-btn");
    filter_btn_ann.add_css_class("cal-filter-btn");
    filter_btn_ann.add_css_class("filter-ann");
    top.append(&filter_btn_all);
    top.append(&filter_btn_sched);
    top.append(&filter_btn_tasks);
    top.append(&filter_btn_ann);
    today_root.append(&top);

    let today_scroll = ScrolledWindow::new();
    today_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    today_scroll.set_vexpand(true);
    let today_list_box = GtkBox::new(Orientation::Vertical, 8);
    today_scroll.set_child(Some(&today_list_box));
    today_root.append(&today_scroll);

    // ---- Tab 2: Horarios (semana navegable en solo lectura) ----
    let schedules_root = GtkBox::new(Orientation::Vertical, 10);
    let week_nav = GtkBox::new(Orientation::Horizontal, 8);
    week_nav.add_css_class("cal-summary-bar");
    let week_prev_btn = Button::with_label("◀");
    week_prev_btn.add_css_class("cal-icon-btn");
    let week_range_lbl = Label::new(None);
    week_range_lbl.add_css_class("cal-month-title");
    week_range_lbl.set_hexpand(true);
    let week_next_btn = Button::with_label("▶");
    week_next_btn.add_css_class("cal-icon-btn");
    let week_today_btn = Button::with_label("Esta semana");
    week_today_btn.add_css_class("cal-pill-btn");
    week_nav.append(&week_prev_btn);
    week_nav.append(&week_range_lbl);
    week_nav.append(&week_next_btn);
    week_nav.append(&week_today_btn);
    schedules_root.append(&week_nav);

    let sched_summary_lbl = Label::new(None);
    sched_summary_lbl.add_css_class("cal-muted");
    sched_summary_lbl.set_xalign(0.0);
    schedules_root.append(&sched_summary_lbl);

    let sched_scroll = ScrolledWindow::new();
    sched_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    sched_scroll.set_vexpand(true);
    let sched_list_box = GtkBox::new(Orientation::Vertical, 8);
    sched_scroll.set_child(Some(&sched_list_box));
    schedules_root.append(&sched_scroll);

    // ---- Tab 3: Tareas y Anuncios ----
    let tasks_root = GtkBox::new(Orientation::Vertical, 10);
    let tasks_top = GtkBox::new(Orientation::Horizontal, 10);
    tasks_top.add_css_class("cal-summary-bar");
    let tasks_summary_lbl = Label::new(None);
    tasks_summary_lbl.add_css_class("cal-summary-pill");
    tasks_summary_lbl.set_xalign(0.0);
    tasks_summary_lbl.set_hexpand(true);
    tasks_top.append(&tasks_summary_lbl);
    tasks_root.append(&tasks_top);

    let tasks_scroll = ScrolledWindow::new();
    tasks_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    tasks_scroll.set_vexpand(true);
    let tasks_list_box = GtkBox::new(Orientation::Vertical, 8);
    tasks_scroll.set_child(Some(&tasks_list_box));
    tasks_root.append(&tasks_scroll);

    // ---- Tab 4: Calendario ----
    let cal_root = GtkBox::new(Orientation::Horizontal, 20);
    cal_root.set_vexpand(true);

    let cal_left = GtkBox::new(Orientation::Vertical, 12);
    cal_left.set_size_request(468, -1);

    let cal_nav = GtkBox::new(Orientation::Horizontal, 8);
    let prev_btn = Button::with_label("◀");
    prev_btn.add_css_class("cal-icon-btn");
    let cal_month_label = Label::new(None);
    cal_month_label.add_css_class("cal-month-title");
    cal_month_label.set_hexpand(true);
    let next_btn = Button::with_label("▶");
    next_btn.add_css_class("cal-icon-btn");
    let today_nav_btn = Button::with_label("Hoy");
    today_nav_btn.add_css_class("cal-pill-btn");
    cal_nav.append(&prev_btn);
    cal_nav.append(&cal_month_label);
    cal_nav.append(&next_btn);
    cal_nav.append(&today_nav_btn);
    cal_left.append(&cal_nav);

    let cal_grid = Grid::new();
    cal_grid.set_row_spacing(8);
    cal_grid.set_column_spacing(8);
    cal_grid.set_column_homogeneous(true);
    cal_left.append(&cal_grid);

    let legend = GtkBox::new(Orientation::Horizontal, 16);
    legend.add_css_class("cal-legend");
    legend.set_halign(Align::Center);
    for (cls, txt) in [
        ("cal-dot-sched", "● Horario"),
        ("cal-dot-ev", "● Evento"),
        ("cal-dot-task", "● Tarea"),
    ] {
        let l = Label::new(Some(txt));
        l.add_css_class(cls);
        legend.append(&l);
    }
    cal_left.append(&legend);
    cal_root.append(&cal_left);

    let cal_right = GtkBox::new(Orientation::Vertical, 10);
    cal_right.add_css_class("cal-detail-pane");
    cal_right.set_hexpand(true);
    cal_right.set_vexpand(true);

    let cal_detail_title = Label::new(None);
    cal_detail_title.add_css_class("cal-month-title");
    cal_detail_title.set_xalign(0.0);
    cal_right.append(&cal_detail_title);

    let cal_scroll = ScrolledWindow::new();
    cal_scroll.set_policy(PolicyType::Never, PolicyType::Automatic);
    cal_scroll.set_vexpand(true);
    let cal_detail_box = GtkBox::new(Orientation::Vertical, 8);
    cal_scroll.set_child(Some(&cal_detail_box));
    cal_right.append(&cal_scroll);
    cal_root.append(&cal_right);

    // ---- Tab 5: Horas ----
    let hours_root = GtkBox::new(Orientation::Vertical, 16);
    hours_root.set_valign(Align::Center);
    hours_root.set_vexpand(true);
    hours_root.set_margin_start(72);
    hours_root.set_margin_end(72);

    let timer_badge = Label::new(Some("○ LISTO PARA ENFOCARTE"));
    timer_badge.add_css_class("cal-timer-badge");
    timer_badge.set_halign(Align::Center);
    hours_root.append(&timer_badge);

    let timer_readout = Label::new(Some("00:00:00"));
    timer_readout.add_css_class("cal-timer-readout");
    timer_readout.set_halign(Align::Center);
    hours_root.append(&timer_readout);

    let timer_label_entry = Entry::new();
    timer_label_entry.set_placeholder_text(Some(
        "Etiqueta (ej. Compiladores, Sistemas Operativos, Estudio)",
    ));
    timer_label_entry.set_halign(Align::Center);
    timer_label_entry.set_size_request(520, -1);
    hours_root.append(&timer_label_entry);

    let dnd_row = GtkBox::new(Orientation::Horizontal, 12);
    dnd_row.set_halign(Align::Center);
    let dnd_lbl = Label::new(Some("Activar No Molestar (SwayNC) al iniciar"));
    dnd_lbl.add_css_class("cal-muted");
    let timer_dnd_switch = Switch::new();
    timer_dnd_switch.set_active(true);
    dnd_row.append(&dnd_lbl);
    dnd_row.append(&timer_dnd_switch);
    hours_root.append(&dnd_row);

    let timer_action_btn = Button::with_label("▶  Iniciar sesión");
    timer_action_btn.add_css_class("cal-timer-btn");
    timer_action_btn.set_halign(Align::Center);
    hours_root.append(&timer_action_btn);

    let stats = GtkBox::new(Orientation::Horizontal, 18);
    stats.set_homogeneous(true);
    stats.set_margin_top(10);

    let card_today = GtkBox::new(Orientation::Vertical, 4);
    card_today.add_css_class("cal-stat-card");
    let lbl_t = Label::new(Some("HOY"));
    lbl_t.add_css_class("cal-section-title");
    lbl_t.set_halign(Align::Center);
    let stat_today_val = Label::new(Some("0m"));
    stat_today_val.add_css_class("cal-stat-val");
    stat_today_val.set_halign(Align::Center);
    card_today.append(&lbl_t);
    card_today.append(&stat_today_val);

    let card_week = GtkBox::new(Orientation::Vertical, 4);
    card_week.add_css_class("cal-stat-card");
    let lbl_w = Label::new(Some("ESTA SEMANA"));
    lbl_w.add_css_class("cal-section-title");
    lbl_w.set_halign(Align::Center);
    let stat_week_val = Label::new(Some("0m"));
    stat_week_val.add_css_class("cal-stat-val");
    stat_week_val.set_halign(Align::Center);
    card_week.append(&lbl_w);
    card_week.append(&stat_week_val);

    stats.append(&card_today);
    stats.append(&card_week);
    hours_root.append(&stats);

    stack.add_named(&today_root, Some("today"));
    stack.add_named(&schedules_root, Some("schedules"));
    stack.add_named(&tasks_root, Some("tasks"));
    stack.add_named(&cal_root, Some("calendar"));
    stack.add_named(&hours_root, Some("hours"));
    panel.append(&stack);

    let (y, m, d, _) = today_ymd();
    let state: SharedState = Rc::new(RefCell::new(AppState {
        store,
        clock_label,
        last_clock_text: String::new(),
        tab_btn_today: tab_btn_today.clone(),
        tab_btn_sched: tab_btn_sched.clone(),
        tab_btn_tasks: tab_btn_tasks.clone(),
        tab_btn_cal: tab_btn_cal.clone(),
        tab_btn_hours: tab_btn_hours.clone(),
        sync_btn: sync_btn.clone(),
        stack,
        sync_in_progress: false,
        sync_done_flag: Arc::new(AtomicBool::new(false)),
        dirty_today: true,
        dirty_schedules: true,
        dirty_tasks: true,
        dirty_calendar: true,
        gcal_box,
        gcal_status_lbl: None,
        gcal_sync_btn: None,
        summary_label,
        today_filter: TodayFilter::All,
        filter_btn_all: filter_btn_all.clone(),
        filter_btn_sched: filter_btn_sched.clone(),
        filter_btn_tasks: filter_btn_tasks.clone(),
        filter_btn_ann: filter_btn_ann.clone(),
        today_list_box,
        week_offset: 0,
        week_range_lbl,
        sched_summary_lbl,
        sched_list_box,
        tasks_summary_lbl,
        tasks_list_box,
        cal_year: y,
        cal_month: m,
        sel_year: y,
        sel_month: m,
        sel_day: d,
        cal_month_label,
        cal_grid,
        cal_detail_title,
        cal_detail_box,
        timer_badge,
        timer_readout,
        timer_label_entry,
        timer_dnd_switch,
        timer_action_btn: timer_action_btn.clone(),
        stat_today_val,
        stat_week_val,
        timer_running: false,
        timer_tick_active: false,
    }));

    // Pestañas (renderizado perezoso bajo demanda) y sync manual inmediato
    for (btn, name) in [
        (&tab_btn_today, "today"),
        (&tab_btn_sched, "schedules"),
        (&tab_btn_tasks, "tasks"),
        (&tab_btn_cal, "calendar"),
        (&tab_btn_hours, "hours"),
    ] {
        let s = Rc::clone(&state);
        btn.connect_clicked(move |_| switch_active_tab(&s, name));
    }
    {
        let s = Rc::clone(&state);
        sync_btn.connect_clicked(move |_| trigger_sync(&s));
    }

    // Navegación semanal en Horarios (acotada a -2..=+2 semanas)
    {
        let s = Rc::clone(&state);
        week_prev_btn.connect_clicked(move |_| {
            {
                let mut st = s.borrow_mut();
                if st.week_offset > -2 {
                    st.week_offset -= 1;
                }
            }
            refresh_schedules_tab(&s);
        });
    }
    {
        let s = Rc::clone(&state);
        week_next_btn.connect_clicked(move |_| {
            {
                let mut st = s.borrow_mut();
                if st.week_offset < 2 {
                    st.week_offset += 1;
                }
            }
            refresh_schedules_tab(&s);
        });
    }
    {
        let s = Rc::clone(&state);
        week_today_btn.connect_clicked(move |_| {
            s.borrow_mut().week_offset = 0;
            refresh_schedules_tab(&s);
        });
    }

    // Filtros de Hoy
    for (btn, flt) in [
        (&filter_btn_all, TodayFilter::All),
        (&filter_btn_sched, TodayFilter::ScheduleAndEvents),
        (&filter_btn_tasks, TodayFilter::Tasks),
        (&filter_btn_ann, TodayFilter::Announcements),
    ] {
        let s = Rc::clone(&state);
        btn.connect_clicked(move |_| {
            {
                let mut st = s.borrow_mut();
                st.today_filter = flt;
                st.filter_btn_all.remove_css_class("active");
                st.filter_btn_sched.remove_css_class("active");
                st.filter_btn_tasks.remove_css_class("active");
                st.filter_btn_ann.remove_css_class("active");
                match flt {
                    TodayFilter::All => st.filter_btn_all.add_css_class("active"),
                    TodayFilter::ScheduleAndEvents => st.filter_btn_sched.add_css_class("active"),
                    TodayFilter::Tasks => st.filter_btn_tasks.add_css_class("active"),
                    TodayFilter::Announcements => st.filter_btn_ann.add_css_class("active"),
                }
            }
            refresh_today_tab(&s);
        });
    }

    // Navegación del calendario mensual
    {
        let s = Rc::clone(&state);
        prev_btn.connect_clicked(move |_| {
            {
                let mut st = s.borrow_mut();
                if st.cal_month == 1 {
                    st.cal_month = 12;
                    st.cal_year -= 1;
                } else {
                    st.cal_month -= 1;
                }
            }
            refresh_calendar_tab(&s);
        });
    }
    {
        let s = Rc::clone(&state);
        next_btn.connect_clicked(move |_| {
            {
                let mut st = s.borrow_mut();
                if st.cal_month == 12 {
                    st.cal_month = 1;
                    st.cal_year += 1;
                } else {
                    st.cal_month += 1;
                }
            }
            refresh_calendar_tab(&s);
        });
    }
    {
        let s = Rc::clone(&state);
        today_nav_btn.connect_clicked(move |_| {
            let (ty, tm, td, _) = today_ymd();
            {
                let mut st = s.borrow_mut();
                st.cal_year = ty;
                st.cal_month = tm;
                st.sel_year = ty;
                st.sel_month = tm;
                st.sel_day = td;
            }
            refresh_calendar_tab(&s);
        });
    }

    // Temporizador de estudio
    {
        let s = Rc::clone(&state);
        timer_action_btn.connect_clicked(move |_| {
            {
                let mut st = s.borrow_mut();
                let use_dnd = st.timer_dnd_switch.is_active();
                if st.timer_running {
                    let _ = st.store.timer_stop();
                    if use_dnd {
                        set_swaync_dnd(false);
                    }
                } else {
                    let lbl = st.timer_label_entry.text().to_string();
                    let _ = st.store.timer_start(if lbl.trim().is_empty() {
                        "Estudio"
                    } else {
                        lbl.trim()
                    });
                    if use_dnd {
                        set_swaync_dnd(true);
                    }
                }
                refresh_timer_tab(&mut st);
            }
            ensure_study_timer_tick(&s);
            notify_waybar();
        });
    }

    switch_active_tab(&state, "today");
    refresh_all(&state);

    // Tick liviano cada 15s solo para el reloj HH:MM (4 wakeups/min en vez de 240 wakeups/min)
    {
        let s = Rc::clone(&state);
        glib::timeout_add_seconds_local(15, move || {
            let mut st = s.borrow_mut();
            update_clock(&mut st);
            glib::ControlFlow::Continue
        });
    }

    let app_sig = app.clone();
    glib::unix_signal_add_local(libc::SIGTERM, move || {
        app_sig.quit();
        glib::ControlFlow::Break
    });
    let app_int = app.clone();
    glib::unix_signal_add_local(libc::SIGINT, move || {
        app_int.quit();
        glib::ControlFlow::Break
    });

    window.present();
    // Auto-sync inteligente: solo lanza red si agenda.json tiene más de 5 minutos (300 s) de antigüedad.
    // El botón manual "Sincronizar" sigue forzando actualización inmediata en cualquier momento.
    trigger_sync_opts(&state, Some(300));
}

fn main() -> ExitCode {
    let _lock_guard = match acquire_lock_or_toggle() {
        LockResult::Acquired(f) => Some(f),
        LockResult::ToggledExisting => return ExitCode::SUCCESS,
        LockResult::Failed => None,
    };

    let app = Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(on_activate);

    let status = app.run_with_args::<&str>(&[]);
    ExitCode::from(u8::try_from(status.value()).unwrap_or(0))
}
