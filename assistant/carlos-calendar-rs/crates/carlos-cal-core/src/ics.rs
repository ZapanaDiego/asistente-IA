//! Parser nativo iCalendar (RFC 5545) con soporte de zonas horarias y expansión de `RRULE`.
//!
//! Expande reglas recurrentes (`DAILY`, `WEEKLY`, `MONTHLY`, `YEARLY`) respetando `INTERVAL`,
//! `COUNT`, `UNTIL`, `BYDAY`, `BYMONTHDAY`, `BYMONTH`, `EXDATE` y excepciones `RECURRENCE-ID`
//! dentro de una ventana configurable `[window_start, window_end]`.

use crate::time_lima::days_in_month;
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc, Weekday};
use chrono_tz::America::Lima as IanaLima;
use chrono_tz::Tz;
use regex::Regex;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const ICS_LIMA_TZ: Tz = IanaLima;

/// Evento parseado (y expandido si era recurrente) listo para persistir en SQLite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcsEvent {
    pub uid_key: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub start_ts: i64,
    pub end_ts: Option<i64>,
    pub all_day: bool,
}

static RE_UNFOLD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\r?\n[ \t]").expect("valid RE_UNFOLD"));
static RE_WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid RE_WS"));

/// Hash SHA-1 truncado a `length` caracteres hexadecimales (paridad con `carlos-cal-sync.py`).
#[must_use]
pub fn stable_hash(text: &str, length: usize) -> String {
    let lower = text.trim().to_lowercase();
    let norm = RE_WS.replace_all(&lower, " ");
    let mut hasher = Sha1::new();
    hasher.update(norm.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex.chars().take(length).collect()
}

fn unescape_ics(value: &str) -> String {
    value
        .replace("\\n", "\n")
        .replace("\\N", "\n")
        .replace("\\,", ",")
        .replace("\\;", ";")
        .replace("\\\\", "\\")
        .trim()
        .to_string()
}

fn resolve_tz(tzid: Option<&str>) -> Tz {
    let Some(raw) = tzid else {
        return ICS_LIMA_TZ;
    };
    let clean = raw.trim().trim_matches('"');
    let mapped = match clean {
        "SA Pacific Standard Time" => "America/Lima",
        "Eastern Standard Time" => "America/New_York",
        "Central Standard Time" => "America/Chicago",
        "Mountain Standard Time" => "America/Denver",
        "Pacific Standard Time" => "America/Los_Angeles",
        "SA Western Standard Time" => "America/La_Paz",
        "Argentina Standard Time" => "America/Argentina/Buenos_Aires",
        "UTC" => "UTC",
        "GMT Standard Time" => "Europe/London",
        "Romance Standard Time" => "Europe/Madrid",
        other => other,
    };
    mapped.parse::<Tz>().unwrap_or(ICS_LIMA_TZ)
}

fn parse_ics_datetime(raw_val: &str, params: &HashMap<String, String>) -> Option<(i64, bool, Tz)> {
    let val = raw_val.trim();
    let is_date = params
        .get("VALUE")
        .is_some_and(|v| v.eq_ignore_ascii_case("DATE"))
        || (val.len() == 8 && val.bytes().all(|b| b.is_ascii_digit()));

    if is_date {
        let date = NaiveDate::parse_from_str(&val[..8], "%Y%m%d").ok()?;
        let dt = ICS_LIMA_TZ
            .from_local_datetime(&date.and_hms_opt(0, 0, 0)?)
            .earliest()?;
        return Some((dt.timestamp(), true, ICS_LIMA_TZ));
    }

    if val.ends_with('Z') {
        let naive = NaiveDateTime::parse_from_str(val, "%Y%m%dT%H%M%SZ").ok()?;
        let dt_utc = DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc);
        return Some((dt_utc.with_timezone(&ICS_LIMA_TZ).timestamp(), false, ICS_LIMA_TZ));
    }

    let tz = resolve_tz(params.get("TZID").map(String::as_str));
    for fmt in ["%Y%m%dT%H%M%S", "%Y%m%dT%H%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(val, fmt) {
            let dt = tz.from_local_datetime(&naive).earliest()?;
            return Some((dt.with_timezone(&ICS_LIMA_TZ).timestamp(), false, tz));
        }
    }
    None
}

#[derive(Debug, Default)]
struct RawVEvent {
    uid: String,
    title: String,
    description: String,
    location: String,
    status: String,
    start_ts: Option<i64>,
    end_ts: Option<i64>,
    all_day: bool,
    tz: Option<Tz>,
    rrule: Option<String>,
    exdates: HashSet<i64>,
    recurrence_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug)]
struct RRule {
    freq: Freq,
    interval: u32,
    count: Option<u32>,
    until: Option<i64>,
    by_day: Vec<Weekday>,
    by_month_day: Vec<u32>,
    by_month: Vec<u32>,
}

fn parse_weekday_code(code: &str) -> Option<Weekday> {
    let suffix = code
        .trim()
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == '+' || c == '-');
    match suffix.to_ascii_uppercase().as_str() {
        "MO" => Some(Weekday::Mon),
        "TU" => Some(Weekday::Tue),
        "WE" => Some(Weekday::Wed),
        "TH" => Some(Weekday::Thu),
        "FR" => Some(Weekday::Fri),
        "SA" => Some(Weekday::Sat),
        "SU" => Some(Weekday::Sun),
        _ => None,
    }
}

fn parse_rrule(raw: &str) -> Option<RRule> {
    let mut freq = None;
    let mut interval = 1_u32;
    let mut count = None;
    let mut until = None;
    let mut by_day = Vec::new();
    let mut by_month_day = Vec::new();
    let mut by_month = Vec::new();

    for part in raw.split(';') {
        let Some((k, v)) = part.split_once('=') else {
            continue;
        };
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => {
                freq = match v.trim().to_ascii_uppercase().as_str() {
                    "DAILY" => Some(Freq::Daily),
                    "WEEKLY" => Some(Freq::Weekly),
                    "MONTHLY" => Some(Freq::Monthly),
                    "YEARLY" => Some(Freq::Yearly),
                    _ => None,
                };
            }
            "INTERVAL" => {
                if let Ok(n) = v.trim().parse::<u32>()
                    && n > 0 {
                        interval = n;
                    }
            }
            "COUNT" => {
                count = v.trim().parse::<u32>().ok().filter(|&n| n > 0);
            }
            "UNTIL" => {
                let empty = HashMap::new();
                if let Some((ts, all_day, _)) = parse_ics_datetime(v.trim(), &empty) {
                    until = Some(if all_day { ts + 86_399 } else { ts });
                }
            }
            "BYDAY" => {
                for tok in v.split(',') {
                    if let Some(wd) = parse_weekday_code(tok)
                        && !by_day.contains(&wd) {
                            by_day.push(wd);
                        }
                }
            }
            "BYMONTHDAY" => {
                for tok in v.split(',') {
                    if let Ok(d) = tok.trim().parse::<u32>()
                        && (1..=31).contains(&d) {
                            by_month_day.push(d);
                        }
                }
            }
            "BYMONTH" => {
                for tok in v.split(',') {
                    if let Ok(m) = tok.trim().parse::<u32>()
                        && (1..=12).contains(&m) {
                            by_month.push(m);
                        }
                }
            }
            _ => {}
        }
    }

    Some(RRule {
        freq: freq?,
        interval,
        count,
        until,
        by_day,
        by_month_day,
        by_month,
    })
}

fn make_local_ts(tz: Tz, date: NaiveDate, h: u32, m: u32, s: u32) -> Option<i64> {
    let naive = date.and_hms_opt(h, m, s)?;
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|dt| dt.with_timezone(&ICS_LIMA_TZ).timestamp())
}

fn expand_rrule(
    ev: &RawVEvent,
    rrule: &RRule,
    window_start: i64,
    window_end: i64,
    excluded_starts: &HashSet<i64>,
) -> Vec<i64> {
    let Some(start_ts) = ev.start_ts else {
        return Vec::new();
    };
    let tz = ev.tz.unwrap_or(ICS_LIMA_TZ);
    let Some(start_dt_utc) = DateTime::<Utc>::from_timestamp(start_ts, 0) else {
        return Vec::new();
    };
    let start_local = start_dt_utc.with_timezone(&tz);
    let base_date = start_local.date_naive();
    let (h, m, s) = (start_local.hour(), start_local.minute(), start_local.second());

    let effective_end = match rrule.until {
        Some(u) => u.min(window_end),
        None => window_end,
    };
    if start_ts > effective_end {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut emitted_total = 0_u32;
    let max_iterations = 4096_u32;

    let mut record = |ts: i64| -> bool {
        if ts < start_ts {
            return true;
        }
        if ts > effective_end {
            return false;
        }
        emitted_total += 1;
        if let Some(limit) = rrule.count
            && emitted_total > limit {
                return false;
            }
        if ts >= window_start && !ev.exdates.contains(&ts) && !excluded_starts.contains(&ts) {
            out.push(ts);
        }
        true
    };

    match rrule.freq {
        Freq::Daily => {
            let step = i64::from(rrule.interval);
            // Salto rápido si no hay COUNT y estamos muy antes de window_start
            let mut k: i64 = 0;
            if rrule.count.is_none() && start_ts < window_start {
                let days_diff = (window_start - start_ts) / 86_400;
                k = (days_diff / step).saturating_sub(1);
            }
            for _ in 0..max_iterations {
                let date = base_date + Duration::days(k * step);
                let Some(ts) = make_local_ts(tz, date, h, m, s) else {
                    break;
                };
                if !record(ts) {
                    break;
                }
                k += 1;
            }
        }
        Freq::Weekly => {
            let step_weeks = i64::from(rrule.interval);
            let mut weekdays = if rrule.by_day.is_empty() {
                vec![base_date.weekday()]
            } else {
                rrule.by_day.clone()
            };
            weekdays.sort_by_key(Weekday::number_from_monday);

            let base_monday =
                base_date - Duration::days(i64::from(base_date.weekday().num_days_from_monday()));
            let mut week_idx: i64 = 0;
            if rrule.count.is_none() && start_ts < window_start {
                let weeks_diff = (window_start - start_ts) / (7 * 86_400);
                week_idx = (weeks_diff / step_weeks).saturating_sub(1);
            }

            'outer_w: for _ in 0..max_iterations {
                let monday = base_monday + Duration::weeks(week_idx * step_weeks);
                for &wd in &weekdays {
                    let date = monday + Duration::days(i64::from(wd.num_days_from_monday()));
                    let Some(ts) = make_local_ts(tz, date, h, m, s) else {
                        continue;
                    };
                    if ts > effective_end {
                        break 'outer_w;
                    }
                    if !record(ts) {
                        break 'outer_w;
                    }
                }
                week_idx += 1;
            }
        }
        Freq::Monthly => {
            let step = i32::try_from(rrule.interval).unwrap_or(1);
            let target_days = if rrule.by_month_day.is_empty() {
                vec![base_date.day()]
            } else {
                rrule.by_month_day.clone()
            };
            let mut month_offset = 0_i32;
            'outer_m: for _ in 0..max_iterations {
                let total_months =
                    (base_date.year() * 12 + (base_date.month() as i32 - 1)) + month_offset;
                let y = total_months.div_euclid(12);
                let mo = (total_months.rem_euclid(12) + 1) as u32;
                let dim = days_in_month(y, mo);
                for &d in &target_days {
                    if d > dim {
                        continue;
                    }
                    if let Some(date) = NaiveDate::from_ymd_opt(y, mo, d)
                        && let Some(ts) = make_local_ts(tz, date, h, m, s) {
                            if ts > effective_end {
                                break 'outer_m;
                            }
                            if !record(ts) {
                                break 'outer_m;
                            }
                        }
                }
                month_offset += step;
            }
        }
        Freq::Yearly => {
            let step = i32::try_from(rrule.interval).unwrap_or(1);
            let months = if rrule.by_month.is_empty() {
                vec![base_date.month()]
            } else {
                rrule.by_month.clone()
            };
            let days_list = if rrule.by_month_day.is_empty() {
                vec![base_date.day()]
            } else {
                rrule.by_month_day.clone()
            };
            let mut y = base_date.year();
            'outer_y: for _ in 0..200 {
                for &mo in &months {
                    let dim = days_in_month(y, mo);
                    for &d in &days_list {
                        if d > dim {
                            continue;
                        }
                        if let Some(date) = NaiveDate::from_ymd_opt(y, mo, d)
                            && let Some(ts) = make_local_ts(tz, date, h, m, s) {
                                if ts > effective_end {
                                    break 'outer_y;
                                }
                                if !record(ts) {
                                    break 'outer_y;
                                }
                            }
                    }
                }
                y += step;
            }
        }
    }

    out
}

/// Parsea un texto iCalendar (`.ics`) y expande eventos recurrentes en `[window_start, window_end]`.
#[must_use]
pub fn parse_ics_events(ics_text: &str, window_start: i64, window_end: i64) -> Vec<IcsEvent> {
    let unfolded = RE_UNFOLD.replace_all(ics_text, "");
    let mut raw_events: Vec<RawVEvent> = Vec::new();
    let mut in_event = false;
    let mut cur = RawVEvent::default();

    for raw_line in unfolded.lines() {
        let line = raw_line.trim_end_matches('\r');
        let upper = line.to_ascii_uppercase();
        if upper == "BEGIN:VEVENT" {
            in_event = true;
            cur = RawVEvent::default();
            continue;
        }
        if upper == "END:VEVENT" {
            in_event = false;
            if cur.start_ts.is_some() && !cur.status.eq_ignore_ascii_case("CANCELLED") {
                raw_events.push(cur);
            }
            cur = RawVEvent::default();
            continue;
        }
        if !in_event {
            continue;
        }
        let Some((head, value)) = line.split_once(':') else {
            continue;
        };
        let mut parts = head.split(';');
        let prop = parts.next().unwrap_or("").to_ascii_uppercase();
        let mut params = HashMap::new();
        for p in parts {
            if let Some((pk, pv)) = p.split_once('=') {
                params.insert(pk.to_ascii_uppercase(), pv.to_string());
            }
        }

        match prop.as_str() {
            "UID" => cur.uid = value.trim().to_string(),
            "SUMMARY" => cur.title = unescape_ics(value),
            "DESCRIPTION" => cur.description = unescape_ics(value),
            "LOCATION" => cur.location = unescape_ics(value),
            "STATUS" => cur.status = value.trim().to_string(),
            "DTSTART" => {
                if let Some((ts, all_day, tz)) = parse_ics_datetime(value, &params) {
                    cur.start_ts = Some(ts);
                    cur.all_day = all_day;
                    cur.tz = Some(tz);
                }
            }
            "DTEND" => {
                if let Some((ts, _, _)) = parse_ics_datetime(value, &params) {
                    cur.end_ts = Some(ts);
                }
            }
            "RRULE" => cur.rrule = Some(value.trim().to_string()),
            "EXDATE" => {
                for item in value.split(',') {
                    if let Some((ts, _, _)) = parse_ics_datetime(item, &params) {
                        cur.exdates.insert(ts);
                    }
                }
            }
            "RECURRENCE-ID" => {
                if let Some((ts, _, _)) = parse_ics_datetime(value, &params) {
                    cur.recurrence_id = Some(ts);
                }
            }
            _ => {}
        }
    }

    // Recopilar excepciones RECURRENCE-ID por UID para evitar duplicar la instancia original
    let mut overrides_by_uid: HashMap<String, HashSet<i64>> = HashMap::new();
    for ev in &raw_events {
        if let Some(rec_ts) = ev.recurrence_id
            && !ev.uid.is_empty() {
                overrides_by_uid
                    .entry(ev.uid.clone())
                    .or_default()
                    .insert(rec_ts);
            }
    }

    let mut out = Vec::new();
    let empty_set = HashSet::new();

    for ev in raw_events {
        let Some(start_ts) = ev.start_ts else {
            continue;
        };
        let title = if ev.title.is_empty() {
            "Evento sin título".to_string()
        } else {
            ev.title.clone()
        };
        let duration = ev.end_ts.map(|e| (e - start_ts).max(0));

        if let Some(rrule_str) = &ev.rrule
            && let Some(rrule) = parse_rrule(rrule_str) {
                let excluded = overrides_by_uid.get(&ev.uid).unwrap_or(&empty_set);
                let occs = expand_rrule(&ev, &rrule, window_start, window_end, excluded);
                for occ_start in occs {
                    let uid_base = if ev.uid.is_empty() {
                        stable_hash(&format!("{title}|{start_ts}"), 16)
                    } else {
                        ev.uid.clone()
                    };
                    out.push(IcsEvent {
                        uid_key: format!("{uid_base}:{occ_start}"),
                        title: title.clone(),
                        description: ev.description.clone(),
                        location: ev.location.clone(),
                        start_ts: occ_start,
                        end_ts: duration.map(|d| occ_start + d),
                        all_day: ev.all_day,
                    });
                }
                continue;
            }

        let eff_end = ev.end_ts.unwrap_or(start_ts).max(start_ts);
        if eff_end < window_start || start_ts > window_end {
            continue;
        }

        let uid_key = if ev.uid.is_empty() {
            stable_hash(&format!("{title}|{start_ts}"), 16)
        } else if let Some(rec_ts) = ev.recurrence_id {
            format!("{}:{rec_ts}", ev.uid)
        } else {
            ev.uid.clone()
        };

        out.push(IcsEvent {
            uid_key,
            title,
            description: ev.description,
            location: ev.location,
            start_ts,
            end_ts: ev.end_ts,
            all_day: ev.all_day,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time_lima::{day_bounds, format_ts_local};

    #[test]
    fn test_expand_weekly_rrule_with_exdate_and_override() {
        let ics = "\
BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:gym-weekly@example.com
SUMMARY:Gimnasio
LOCATION:SmartFit
DTSTART;TZID=America/Lima:20261207T180000
DTEND;TZID=America/Lima:20261207T193000
RRULE:FREQ=WEEKLY;BYDAY=MO,WE,FR
EXDATE;TZID=America/Lima:20261211T180000
END:VEVENT
BEGIN:VEVENT
UID:gym-weekly@example.com
RECURRENCE-ID;TZID=America/Lima:20261214T180000
SUMMARY:Gimnasio (movido)
DTSTART;TZID=America/Lima:20261214T190000
DTEND;TZID=America/Lima:20261214T203000
END:VEVENT
END:VCALENDAR";

        let (ws, _) = day_bounds(2026, 12, 7).unwrap();
        let (_, we) = day_bounds(2026, 12, 16).unwrap();
        let evs = parse_ics_events(ics, ws, we);

        // Esperamos: Lun 7 (18:00), Mie 9 (18:00), [Vie 11 excluido], Lun 14 (override 19:00), Mie 16 (18:00)
        assert_eq!(evs.len(), 4);
        let formatted: Vec<(String, String)> = evs
            .iter()
            .map(|e| (format_ts_local(e.start_ts), e.title.clone()))
            .collect();
        assert!(formatted.contains(&("2026-12-07 18:00".into(), "Gimnasio".into())));
        assert!(formatted.contains(&("2026-12-09 18:00".into(), "Gimnasio".into())));
        assert!(!formatted.iter().any(|(d, _)| d.starts_with("2026-12-11")));
        assert!(formatted.contains(&("2026-12-14 19:00".into(), "Gimnasio (movido)".into())));
        assert!(formatted.contains(&("2026-12-16 18:00".into(), "Gimnasio".into())));
    }

    #[test]
    fn test_expand_daily_and_yearly_rrule() {
        let ics = "\
BEGIN:VCALENDAR
BEGIN:VEVENT
UID:cena-diaria@example.com
SUMMARY:Cenar
DTSTART;TZID=America/Lima:20261220T200000
DTEND;TZID=America/Lima:20261220T204500
RRULE:FREQ=DAILY;COUNT=3
END:VEVENT
BEGIN:VEVENT
UID:bday@example.com
SUMMARY:Cumpleaños
DTSTART;VALUE=DATE:20251221
DTEND;VALUE=DATE:20251222
RRULE:FREQ=YEARLY
END:VEVENT
END:VCALENDAR";

        let (ws, _) = day_bounds(2026, 12, 20).unwrap();
        let (_, we) = day_bounds(2026, 12, 25).unwrap();
        let evs = parse_ics_events(ics, ws, we);
        assert_eq!(evs.len(), 4); // 3 cenas + 1 cumpleaños en 2026-12-21
    }
}
