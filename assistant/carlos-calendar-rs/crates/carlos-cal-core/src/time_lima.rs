//! Utilidades de fecha, hora y zona horaria `America/Lima` (UTC-5 fijo permanente).
//!
//! Perú (`America/Lima`) mantiene UTC-5 fijo durante todo el año (sin horario de verano),
//! lo que permite operar con `chrono::FixedOffset` en cero asignaciones y sin incrustar
//! la base mundial IANA (`chrono-tz`) en los binarios ligeros (`carlos-cal`, `notify`, `ui`).

use crate::error::{CalError, Result};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
#[cfg(feature = "spanish-parse")]
use regex::Regex;
#[cfg(feature = "spanish-parse")]
use std::sync::LazyLock;

/// Desplazamiento fijo de Arequipa / Lima (`UTC-5`, `-18_000` segundos).
pub const LIMA_OFFSET: FixedOffset = match FixedOffset::west_opt(5 * 3600) {
    Some(off) => off,
    None => unreachable!(),
};

/// Alias compatible de zona horaria canónica de Diego (`America/Lima`, UTC-5).
pub const LIMA_TZ: FixedOffset = LIMA_OFFSET;

/// Nombres completos de meses en español (indexados 1..=12).
pub const MONTH_NAMES_ES: [&str; 13] = [
    "",
    "Enero",
    "Febrero",
    "Marzo",
    "Abril",
    "Mayo",
    "Junio",
    "Julio",
    "Agosto",
    "Septiembre",
    "Octubre",
    "Noviembre",
    "Diciembre",
];

/// Abreviaturas de meses en español (indexadas 1..=12).
pub const MONTH_SHORT_ES: [&str; 13] = [
    "", "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
];

/// Abreviaturas de días de semana en español (`1=lun .. 7=dom`).
pub const WEEKDAY_SHORT_ES: [&str; 8] = ["", "lun", "mar", "mié", "jue", "vie", "sáb", "dom"];

/// Abreviaturas capitalizadas de días de semana (`1=Lun .. 7=Dom`).
pub const WEEKDAY_CAP_ES: [&str; 8] = ["", "Lun", "Mar", "Mié", "Jue", "Vie", "Sáb", "Dom"];

/// Fecha y hora actual en `America/Lima` (`UTC-5`).
#[must_use]
pub fn now_lima() -> DateTime<FixedOffset> {
    Utc::now().with_timezone(&LIMA_OFFSET)
}

/// Timestamp Unix actual en segundos.
#[must_use]
pub fn now_ts() -> i64 {
    Utc::now().timestamp()
}

/// Convierte un timestamp Unix a `DateTime<FixedOffset>` en `America/Lima` (`UTC-5`).
#[must_use]
pub fn from_ts_lima(ts: i64) -> Option<DateTime<FixedOffset>> {
    DateTime::<Utc>::from_timestamp(ts, 0).map(|dt| dt.with_timezone(&LIMA_OFFSET))
}

/// Cantidad de días en `(year, month)`.
#[must_use]
pub fn days_in_month(year: i32, month: u32) -> u32 {
    if !(1..=12).contains(&month) {
        return 0;
    }
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let cur = NaiveDate::from_ymd_opt(year, month, 1);
    match (cur, next) {
        (Some(c), Some(n)) => u32::try_from((n - c).num_days()).unwrap_or(0),
        _ => 0,
    }
}

/// Día de la semana ISO (`1=Lun .. 7=Dom`) para `(year, month, day)`.
#[must_use]
pub fn weekday_for_ymd(year: i32, month: u32, day: u32) -> i32 {
    NaiveDate::from_ymd_opt(year, month, day)
        .map(|d| d.weekday().number_from_monday() as i32)
        .unwrap_or(1)
}

/// Devuelve `(year, month, day, weekday_1_7)` de hoy en `America/Lima`.
#[must_use]
pub fn today_ymd() -> (i32, u32, u32, i32) {
    let dt = now_lima();
    (
        dt.year(),
        dt.month(),
        dt.day(),
        dt.weekday().number_from_monday() as i32,
    )
}

/// Devuelve `(start_ts, end_ts)` correspondientes a `00:00:00` y `23:59:59` en `America/Lima`.
#[must_use]
pub fn day_bounds(year: i32, month: u32, day: u32) -> Option<(i64, i64)> {
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let start_naive = date.and_hms_opt(0, 0, 0)?;
    let end_naive = date.and_hms_opt(23, 59, 59)?;
    let start_dt = LIMA_TZ.from_local_datetime(&start_naive).earliest()?;
    let end_dt = LIMA_TZ.from_local_datetime(&end_naive).earliest()?;
    Some((start_dt.timestamp(), end_dt.timestamp()))
}

/// Parsea `YYYY-MM-DD` validando rango `1970..=2100`.
pub fn parse_ymd(ymd: &str) -> Result<(i32, u32, u32)> {
    let trimmed = ymd.trim();
    let date = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        .map_err(|_| CalError::InvalidInput("invalid date format, expected YYYY-MM-DD".into()))?;
    if !(1970..=2100).contains(&date.year()) {
        return Err(CalError::InvalidInput(
            "year out of supported range (1970..=2100)".into(),
        ));
    }
    Ok((date.year(), date.month(), date.day()))
}

/// Parsea `HH:MM` (00:00..24:00) y devuelve minutos desde medianoche (`0..=1440`).
pub fn parse_hhmm(hhmm: &str) -> Result<i32> {
    let trimmed = hhmm.trim();
    let mut parts = trimmed.split(':');
    let (Some(hs), Some(ms), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(CalError::InvalidInput("invalid HH:MM format".into()));
    };
    let h: i32 = hs
        .parse()
        .map_err(|_| CalError::InvalidInput("invalid hour in HH:MM".into()))?;
    let m: i32 = ms
        .parse()
        .map_err(|_| CalError::InvalidInput("invalid minute in HH:MM".into()))?;
    if !(0..=24).contains(&h) || !(0..=59).contains(&m) || (h == 24 && m > 0) {
        return Err(CalError::InvalidInput("HH:MM out of range".into()));
    }
    Ok(h * 60 + m)
}

/// Parsea `'YYYY-MM-DD HH:MM[:SS]'`, `'YYYY-MM-DDTHH:MM[:SS]'` o `'YYYY-MM-DD'` en `America/Lima`.
///
/// Devuelve `(unix_ts, all_day)`.
pub fn parse_local_datetime(iso: &str) -> Result<(i64, bool)> {
    let s = iso.trim();
    if s.is_empty() {
        return Err(CalError::InvalidInput("empty datetime".into()));
    }

    let formats = [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dt%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%dt%H:%M",
    ];
    for fmt in formats {
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, fmt) {
            if !(1970..=2100).contains(&naive.year()) {
                return Err(CalError::InvalidInput("year out of range".into()));
            }
            let dt = LIMA_TZ
                .from_local_datetime(&naive)
                .earliest()
                .ok_or_else(|| CalError::InvalidInput("ambiguous local datetime".into()))?;
            return Ok((dt.timestamp(), false));
        }
    }

    if let Ok(date) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if !(1970..=2100).contains(&date.year()) {
            return Err(CalError::InvalidInput("year out of range".into()));
        }
        let naive = date
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| CalError::InvalidInput("invalid midnight".into()))?;
        let dt = LIMA_TZ
            .from_local_datetime(&naive)
            .earliest()
            .ok_or_else(|| CalError::InvalidInput("ambiguous local date".into()))?;
        return Ok((dt.timestamp(), true));
    }

    Err(CalError::InvalidInput(
        "invalid datetime, expected 'YYYY-MM-DD HH:MM' or 'YYYY-MM-DD'".into(),
    ))
}

/// Formatea un timestamp Unix en `YYYY-MM-DD HH:MM` (hora de `America/Lima`).
#[must_use]
pub fn format_ts_local(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    from_ts_lima(ts)
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// Formatea minutos desde medianoche como `HH:MM`.
#[must_use]
pub fn format_hhmm(minutes: i32) -> String {
    let clamped = minutes.clamp(0, 1440);
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}

/// Formatea hora 24h en formato 12h `HH:MM AM/PM`.
#[must_use]
pub fn format_time_12h(hour24: u32, minute: u32) -> String {
    let h12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    let ampm = if hour24 >= 12 { "PM" } else { "AM" };
    format!("{h12:02}:{minute:02} {ampm}")
}

/// Formatea minutos desde medianoche en formato 12h `HH:MM AM/PM`.
#[must_use]
pub fn format_min_12h(total_min: i32) -> String {
    let m = total_min.max(0) as u32;
    format_time_12h((m / 60) % 24, m % 60)
}

/// Formatea duración en segundos como `XhYYm` o `Ym` (sin espacio, formato Waybar).
#[must_use]
pub fn format_duration_hm_compact(sec: i64) -> String {
    let mins = sec.max(0) / 60;
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        format!("{h}h{m:02}m")
    } else {
        format!("{m}m")
    }
}

/// Formatea duración en segundos como `Xh YYm` o `Ym` (formato UI).
#[must_use]
pub fn format_duration_hm_spaced(sec: i64) -> String {
    let mins = sec.max(0) / 60;
    let h = mins / 60;
    let m = mins % 60;
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

/// Formatea duración en segundos como `HH:MM:SS`.
#[must_use]
pub fn format_duration_hms(sec: i64) -> String {
    let s = sec.max(0);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

/// Trunca una cadena UTF-8 a un máximo de `max_chars` caracteres Unicode, añadiendo `…` si se recorta.
#[must_use]
pub fn utf8_truncate(src: &str, max_chars: usize) -> String {
    let count = src.chars().count();
    if count <= max_chars {
        return src.to_string();
    }
    if max_chars < 2 {
        return src.chars().take(max_chars).collect();
    }
    let mut out: String = src.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/* ---- Parsers en español para recuerdos.md y reuniones.md ---- */

#[cfg(feature = "spanish-parse")]
static RE_DATE_ES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:(?:lunes|martes|mi[eé]rcoles|jueves|viernes|s[aá]bado|domingo)\s+)?(\d{1,2})\s+de\s+([a-záéíóúñ]+)(?:\s+de\s+(\d{4}))?",
    )
    .expect("valid RE_DATE_ES")
});

#[cfg(feature = "spanish-parse")]
static RE_DATE_ISO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{4})-(\d{2})-(\d{2})\b").expect("valid RE_DATE_ISO"));

#[cfg(feature = "spanish-parse")]
static RE_DATE_DMY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{1,2})/(\d{1,2})/(\d{4})\b").expect("valid RE_DATE_DMY"));

#[cfg(feature = "spanish-parse")]
static RE_TIME_EXPLICIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:a\s+las\s+)?(\d{1,2}):(\d{2})\s*(?:(a\.?m\.?|p\.?m\.?)|(?:de\s+la\s+(mañana|manana|tarde|noche|madrugada))|(?:hrs?\.?))?",
    )
    .expect("valid RE_TIME_EXPLICIT")
});

#[cfg(feature = "spanish-parse")]
static RE_TIME_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:a\s+las\s+)(\d{1,2})\s*(?:(a\.?m\.?|p\.?m\.?)|(?:de\s+la\s+(mañana|manana|tarde|noche|madrugada))|(?:hrs?\.?))",
    )
    .expect("valid RE_TIME_WORDS")
});

#[cfg(feature = "spanish-parse")]
fn month_from_spanish(name: &str) -> Option<u32> {
    match name.to_lowercase().as_str() {
        "enero" => Some(1),
        "febrero" => Some(2),
        "marzo" => Some(3),
        "abril" => Some(4),
        "mayo" => Some(5),
        "junio" => Some(6),
        "julio" => Some(7),
        "agosto" => Some(8),
        "septiembre" | "setiembre" => Some(9),
        "octubre" => Some(10),
        "noviembre" => Some(11),
        "diciembre" => Some(12),
        _ => None,
    }
}

#[cfg(feature = "spanish-parse")]
fn normalize_hour(
    mut hour: u32,
    minute: u32,
    ampm: Option<&str>,
    period: Option<&str>,
) -> Option<(u32, u32)> {
    if hour > 23 || minute > 59 {
        return None;
    }
    if let Some(ap_raw) = ampm {
        let ap = ap_raw.replace('.', "").to_lowercase();
        if ap == "pm" && hour < 12 {
            hour += 12;
        } else if ap == "am" && hour == 12 {
            hour = 0;
        }
    } else if let Some(p_raw) = period {
        match p_raw.to_lowercase().as_str() {
            "tarde" | "noche" if hour < 12 => hour += 12,
            "mañana" | "manana" | "madrugada" if hour == 12 => hour = 0,
            _ => {}
        }
    }
    if hour > 23 {
        return None;
    }
    Some((hour, minute))
}

/// Extrae una hora `(hh, mm)` en formato 24h desde texto en español.
#[cfg(feature = "spanish-parse")]
#[must_use]
pub fn parse_spanish_time(text: &str) -> Option<(u32, u32)> {
    if text.is_empty() {
        return None;
    }
    if let Some(caps) = RE_TIME_EXPLICIT.captures(text) {
        let h: u32 = caps.get(1)?.as_str().parse().ok()?;
        let m: u32 = caps.get(2)?.as_str().parse().ok()?;
        if let Some(res) = normalize_hour(
            h,
            m,
            caps.get(3).map(|x| x.as_str()),
            caps.get(4).map(|x| x.as_str()),
        ) {
            return Some(res);
        }
    }
    if let Some(caps) = RE_TIME_WORDS.captures(text) {
        let h: u32 = caps.get(1)?.as_str().parse().ok()?;
        if let Some(res) = normalize_hour(
            h,
            0,
            caps.get(2).map(|x| x.as_str()),
            caps.get(3).map(|x| x.as_str()),
        ) {
            return Some(res);
        }
    }
    None
}

/// Rango horario `(inicio, fin)` opcional en formato `(hora, minuto)`.
#[cfg(feature = "spanish-parse")]
pub type TimeRange = (Option<(u32, u32)>, Option<(u32, u32)>);

/// Extrae un rango horario `(inicio, fin)` desde texto en español.
#[cfg(feature = "spanish-parse")]
#[must_use]
pub fn parse_spanish_time_range(text: &str) -> TimeRange {
    if text.is_empty() {
        return (None, None);
    }
    let matches: Vec<_> = RE_TIME_EXPLICIT.captures_iter(text).collect();
    if matches.len() >= 2 {
        let parse_cap = |caps: &regex::Captures<'_>| -> Option<(u32, u32)> {
            let h: u32 = caps.get(1)?.as_str().parse().ok()?;
            let m: u32 = caps.get(2)?.as_str().parse().ok()?;
            normalize_hour(
                h,
                m,
                caps.get(3).map(|x| x.as_str()),
                caps.get(4).map(|x| x.as_str()),
            )
        };
        return (parse_cap(&matches[0]), parse_cap(&matches[1]));
    }
    (parse_spanish_time(text), None)
}

/// Extrae una fecha `(year, month, day)` desde texto en español, ISO o DD/MM/YYYY.
#[cfg(feature = "spanish-parse")]
#[must_use]
pub fn parse_spanish_date(text: &str, default_year: Option<i32>) -> Option<(i32, u32, u32)> {
    if text.is_empty() {
        return None;
    }
    let year_fallback = default_year.unwrap_or_else(|| now_lima().year());

    if let Some(caps) = RE_DATE_ES.captures(text)
        && let (Ok(day), Some(month)) = (
            caps.get(1)?.as_str().parse::<u32>(),
            month_from_spanish(caps.get(2)?.as_str()),
        ) {
            let year = caps
                .get(3)
                .and_then(|y| y.as_str().parse::<i32>().ok())
                .unwrap_or(year_fallback);
            if NaiveDate::from_ymd_opt(year, month, day).is_some() {
                return Some((year, month, day));
            }
        }

    if let Some(caps) = RE_DATE_ISO.captures(text)
        && let (Ok(year), Ok(month), Ok(day)) = (
            caps.get(1)?.as_str().parse::<i32>(),
            caps.get(2)?.as_str().parse::<u32>(),
            caps.get(3)?.as_str().parse::<u32>(),
        )
            && NaiveDate::from_ymd_opt(year, month, day).is_some() {
                return Some((year, month, day));
            }

    if let Some(caps) = RE_DATE_DMY.captures(text)
        && let (Ok(day), Ok(month), Ok(year)) = (
            caps.get(1)?.as_str().parse::<u32>(),
            caps.get(2)?.as_str().parse::<u32>(),
            caps.get(3)?.as_str().parse::<i32>(),
        )
            && NaiveDate::from_ymd_opt(year, month, day).is_some() {
                return Some((year, month, day));
            }

    None
}

/// Construye un timestamp Unix en `America/Lima` desde `(y, mo, d, hh, mm)`.
#[must_use]
pub fn lima_timestamp(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> Option<i64> {
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
    let dt = LIMA_TZ.from_local_datetime(&date.and_time(time)).earliest()?;
    Some(dt.timestamp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_local_datetime_and_all_day() {
        let (ts, all_day) = parse_local_datetime("2026-12-21 17:30").unwrap();
        assert!(!all_day);
        assert_eq!(format_ts_local(ts), "2026-12-21 17:30");

        let (ts_day, is_all_day) = parse_local_datetime("2026-12-21").unwrap();
        assert!(is_all_day);
        assert_eq!(format_ts_local(ts_day), "2026-12-21 00:00");
    }

    #[cfg(feature = "spanish-parse")]
    #[test]
    fn test_spanish_date_and_time() {
        assert_eq!(
            parse_spanish_date("lunes 21 de diciembre de 2026", None),
            Some((2026, 12, 21))
        );
        assert_eq!(parse_spanish_date("21/12/2026", None), Some((2026, 12, 21)));
        assert_eq!(parse_spanish_time("7:30 p.m."), Some((19, 30)));
        assert_eq!(parse_spanish_time("a las 8 de la noche"), Some((20, 0)));
        assert_eq!(
            parse_spanish_time_range("18:00 a 20:30"),
            (Some((18, 0)), Some((20, 30)))
        );
    }

    #[test]
    fn test_utf8_truncate() {
        assert_eq!(utf8_truncate("Compiladores", 18), "Compiladores");
        assert_eq!(utf8_truncate("Programación Funcional", 10), "Programac…");
    }
}
