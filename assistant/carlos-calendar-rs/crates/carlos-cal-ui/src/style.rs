//! Hoja de estilos CSS incrustada para `carlos-cal-ui`.
//!
//! Define tema oscuro y clases de color mapeadas a la paleta oficial de Google Calendar para tarjetas, chips y estados en vivo.
//!
//! Versión: 1.0.0 | Último modelo IA: Gemini Helium (Medium)

/// CSS completo de Carlos Agenda (tema oscuro translúcido, solo lectura para Google Calendar).
pub const CARLOS_CAL_UI_CSS: &str = r#"
window {
    background: transparent;
    color: #f4f4f5;
    font-family: 'Inter', 'JetBrainsMono Nerd Font', 'JetBrainsMono NF', sans-serif;
    font-size: 13.5px;
}
.cal-panel {
    background-color: rgba(16, 18, 24, 0.97);
    border: 1px solid rgba(255, 255, 255, 0.11);
    border-radius: 18px;
    padding: 20px 24px;
}
.cal-header {
    padding-bottom: 14px;
    border-bottom: 1px solid rgba(255, 255, 255, 0.08);
    margin-bottom: 10px;
}
.cal-clock {
    font-size: 16px;
    font-weight: 700;
    color: #f4f4f5;
}
.cal-tab-btn {
    background: transparent;
    color: #a1a1aa;
    border: 1px solid transparent;
    border-radius: 10px;
    padding: 8px 15px;
    min-height: 32px;
    font-size: 13px;
    font-weight: 600;
    box-shadow: none;
}
.cal-tab-btn:hover {
    color: #f4f4f5;
    background-color: rgba(255, 255, 255, 0.06);
}
.cal-tab-btn.active {
    color: #38bdf8;
    background-color: rgba(56, 189, 248, 0.15);
    border-color: rgba(56, 189, 248, 0.36);
}
.cal-icon-btn {
    background: rgba(27, 31, 41, 0.92);
    color: #a1a1aa;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 10px;
    padding: 6px 12px;
    min-width: 34px;
    min-height: 32px;
    font-size: 13.5px;
    box-shadow: none;
}
.cal-icon-btn:hover {
    color: #f4f4f5;
    background-color: rgba(255, 255, 255, 0.09);
    border-color: rgba(255, 255, 255, 0.15);
}
.cal-icon-btn.close-btn:hover {
    color: #f87171;
    border-color: rgba(248, 113, 113, 0.42);
    background-color: rgba(248, 113, 113, 0.12);
}
.cal-icon-btn.syncing {
    color: #38bdf8;
    border-color: rgba(56, 189, 248, 0.45);
    background-color: rgba(56, 189, 248, 0.12);
}
.cal-section-title {
    font-size: 11.5px;
    font-weight: 700;
    letter-spacing: 1px;
    color: #94a3b8;
    margin-top: 10px;
    margin-bottom: 4px;
}
.cal-day-group-hdr {
    font-size: 12.5px;
    font-weight: 700;
    color: #7dd3fc;
    margin-top: 8px;
    margin-bottom: 2px;
}
.cal-muted {
    color: #a1a1aa;
    font-size: 12.5px;
}
.cal-summary-bar {
    background-color: rgba(24, 28, 38, 0.90);
    border: 1px solid rgba(255, 255, 255, 0.07);
    border-radius: 12px;
    padding: 8px 14px;
}
.cal-summary-pill {
    color: #d4d4d8;
    font-size: 12.5px;
    font-weight: 600;
}
.cal-gcal-bar {
    background-color: rgba(27, 31, 41, 0.88);
    border: 1px solid rgba(255, 255, 255, 0.07);
    border-radius: 12px;
    padding: 8px 14px;
}
.cal-sync-status {
    font-size: 12.5px;
    font-weight: 600;
    color: #34d399;
}
.cal-sync-status.syncing {
    color: #38bdf8;
}
.cal-sync-status.synced {
    color: #34d399;
}
.cal-sync-status.warn {
    color: #fbbf24;
}
.cal-gcal-card {
    background-color: rgba(27, 31, 41, 0.92);
    border: 1px solid rgba(251, 191, 36, 0.30);
    border-radius: 12px;
    padding: 12px 16px;
}
.cal-gcal-title {
    color: #f4f4f5;
    font-size: 13.5px;
    font-weight: 700;
}
.cal-filter-btn {
    background-color: rgba(255, 255, 255, 0.04);
    color: #a1a1aa;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 999px;
    padding: 6px 14px;
    min-height: 30px;
    font-size: 12.5px;
    font-weight: 600;
    box-shadow: none;
}
.cal-filter-btn:hover {
    color: #f4f4f5;
    background-color: rgba(255, 255, 255, 0.08);
    border-color: rgba(255, 255, 255, 0.14);
}
.cal-filter-btn.active {
    color: #38bdf8;
    background-color: rgba(56, 189, 248, 0.15);
    border-color: rgba(56, 189, 248, 0.38);
}
.cal-filter-btn.filter-ann.active {
    color: #a78bfa;
    background-color: rgba(167, 139, 250, 0.15);
    border-color: rgba(167, 139, 250, 0.38);
}
.cal-filter-btn.filter-sched.active {
    color: #34d399;
    background-color: rgba(52, 211, 153, 0.14);
    border-color: rgba(52, 211, 153, 0.38);
}
.cal-empty-card {
    background-color: rgba(27, 31, 41, 0.68);
    border: 1px solid rgba(255, 255, 255, 0.06);
    border-radius: 12px;
    padding: 16px 18px;
}
.cal-empty-title {
    color: #a1a1aa;
    font-size: 13px;
    font-weight: 600;
}
.cal-card {
    background-color: rgba(27, 31, 41, 0.92);
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 12px;
    padding: 12px 16px;
}
.cal-card-task {
    border-left: 4px solid #38bdf8;
}
.cal-card-announcement {
    border-left: 4px solid #a78bfa;
}
.cal-card-urgent {
    border-left: 4px solid #f87171;
}
.cal-card:hover {
    background-color: rgba(34, 39, 52, 0.96);
    border-top-color: rgba(255, 255, 255, 0.14);
    border-right-color: rgba(255, 255, 255, 0.14);
    border-bottom-color: rgba(255, 255, 255, 0.14);
}

/* ---- Paleta oficial de Google Calendar (borde + tinte sutil + acento) ---- */
.gcal-c-lavender  { border-left: 4px solid #7986cb; background-color: rgba(121, 134, 203, 0.12); }
.gcal-c-sage      { border-left: 4px solid #33b679; background-color: rgba(51, 182, 121, 0.12); }
.gcal-c-grape     { border-left: 4px solid #8e24aa; background-color: rgba(142, 36, 170, 0.14); }
.gcal-c-flamingo  { border-left: 4px solid #e67c73; background-color: rgba(230, 124, 115, 0.12); }
.gcal-c-banana    { border-left: 4px solid #f6bf26; background-color: rgba(246, 191, 38, 0.12); }
.gcal-c-tangerine { border-left: 4px solid #f4511e; background-color: rgba(244, 81, 30, 0.13); }
.gcal-c-peacock   { border-left: 4px solid #039be5; background-color: rgba(3, 155, 229, 0.12); }
.gcal-c-graphite  { border-left: 4px solid #9ca3af; background-color: rgba(97, 97, 97, 0.18); }
.gcal-c-blueberry { border-left: 4px solid #3f51b5; background-color: rgba(63, 81, 181, 0.14); }
.gcal-c-basil     { border-left: 4px solid #0b8043; background-color: rgba(11, 128, 67, 0.14); }
.gcal-c-tomato    { border-left: 4px solid #d50000; background-color: rgba(213, 0, 0, 0.13); }
.gcal-c-sky       { border-left: 4px solid #38bdf8; background-color: rgba(56, 189, 248, 0.11); }

.gcal-chip-lavender  { background-color: rgba(121, 134, 203, 0.22); color: #c5cae9; border: 1px solid rgba(121, 134, 203, 0.45); }
.gcal-chip-sage      { background-color: rgba(51, 182, 121, 0.20);  color: #6ee7b7; border: 1px solid rgba(51, 182, 121, 0.42); }
.gcal-chip-grape     { background-color: rgba(142, 36, 170, 0.24);  color: #e9d5ff; border: 1px solid rgba(168, 85, 247, 0.45); }
.gcal-chip-flamingo  { background-color: rgba(230, 124, 115, 0.22); color: #fecaca; border: 1px solid rgba(230, 124, 115, 0.45); }
.gcal-chip-banana    { background-color: rgba(246, 191, 38, 0.20);  color: #fde68a; border: 1px solid rgba(246, 191, 38, 0.45); }
.gcal-chip-tangerine { background-color: rgba(244, 81, 30, 0.22);   color: #fdba74; border: 1px solid rgba(244, 81, 30, 0.48); }
.gcal-chip-peacock   { background-color: rgba(3, 155, 229, 0.20);   color: #7dd3fc; border: 1px solid rgba(3, 155, 229, 0.45); }
.gcal-chip-graphite  { background-color: rgba(113, 113, 122, 0.25); color: #d4d4d8; border: 1px solid rgba(161, 161, 170, 0.40); }
.gcal-chip-blueberry { background-color: rgba(63, 81, 181, 0.24);   color: #c7d2fe; border: 1px solid rgba(99, 102, 241, 0.45); }
.gcal-chip-basil     { background-color: rgba(11, 128, 67, 0.24);   color: #86efac; border: 1px solid rgba(34, 197, 94, 0.42); }
.gcal-chip-tomato    { background-color: rgba(213, 0, 0, 0.22);     color: #fca5a5; border: 1px solid rgba(239, 68, 68, 0.45); }
.gcal-chip-sky       { background-color: rgba(56, 189, 248, 0.18);  color: #7dd3fc; border: 1px solid rgba(56, 189, 248, 0.40); }

.cal-item-title {
    color: #f4f4f5;
    font-size: 14.5px;
    font-weight: 700;
}
.cal-item-desc {
    color: #d4d4d8;
    font-size: 12.5px;
    margin-top: 2px;
}
.cal-item-sub {
    color: #a1a1aa;
    font-size: 12px;
}
.cal-chip {
    border-radius: 999px;
    padding: 2px 10px;
    font-size: 11.5px;
    font-weight: 600;
}
.cal-chip-live {
    background-color: rgba(52, 211, 153, 0.22);
    color: #34d399;
    border: 1px solid rgba(52, 211, 153, 0.55);
}
.cal-chip-task {
    background-color: rgba(56, 189, 248, 0.14);
    color: #38bdf8;
    border: 1px solid rgba(56, 189, 248, 0.28);
}
.cal-chip-announcement {
    background-color: rgba(167, 139, 250, 0.14);
    color: #a78bfa;
    border: 1px solid rgba(167, 139, 250, 0.28);
}
.cal-chip-urgent {
    background-color: rgba(248, 113, 113, 0.14);
    color: #f87171;
    border: 1px solid rgba(248, 113, 113, 0.28);
}
.cal-chip-author {
    background-color: rgba(255, 255, 255, 0.06);
    color: #d4d4d8;
    border: 1px solid rgba(255, 255, 255, 0.10);
}
.cal-chip-course {
    background-color: rgba(255, 255, 255, 0.05);
    color: #cbd5e1;
    border: 1px solid rgba(255, 255, 255, 0.09);
}
.cal-time-pill {
    color: #f4f4f5;
    font-size: 13px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
}
.cal-due-urgent {
    color: #f87171;
    font-size: 12.5px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
}
.cal-due-soon {
    color: #38bdf8;
    font-size: 12.5px;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
}
.cal-due-normal {
    color: #a1a1aa;
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
}
.cal-due-ann {
    color: #c4b5fd;
    font-size: 12.5px;
    font-variant-numeric: tabular-nums;
}
.cal-check-btn {
    background: rgba(52, 211, 153, 0.08);
    color: #34d399;
    border: 1px solid rgba(52, 211, 153, 0.30);
    border-radius: 999px;
    min-width: 30px;
    min-height: 30px;
    padding: 0px 8px;
    font-size: 12.5px;
    box-shadow: none;
}
.cal-check-btn:hover {
    background-color: rgba(52, 211, 153, 0.22);
    border-color: #34d399;
    color: #f4f4f5;
}
.cal-pill-btn {
    background: rgba(27, 31, 41, 0.92);
    color: #f4f4f5;
    border: 1px solid rgba(255, 255, 255, 0.10);
    border-radius: 10px;
    padding: 6px 14px;
    min-height: 30px;
    font-size: 12.5px;
    font-weight: 600;
    box-shadow: none;
}
.cal-pill-btn:hover {
    background-color: rgba(56, 189, 248, 0.12);
    border-color: rgba(56, 189, 248, 0.35);
    color: #38bdf8;
}
.cal-primary-btn {
    background-color: rgba(56, 189, 248, 0.16);
    color: #38bdf8;
    border: 1px solid rgba(56, 189, 248, 0.44);
    border-radius: 10px;
    padding: 6px 16px;
    min-height: 30px;
    font-size: 12.5px;
    font-weight: 700;
    box-shadow: none;
}
.cal-primary-btn:hover {
    background-color: rgba(56, 189, 248, 0.26);
    border-color: #38bdf8;
    color: #f4f4f5;
}
entry {
    background-color: rgba(14, 16, 22, 0.92);
    color: #f4f4f5;
    border: 1px solid rgba(255, 255, 255, 0.13);
    border-radius: 9px;
    padding: 6px 10px;
    min-height: 34px;
    font-size: 13px;
    caret-color: #38bdf8;
}
entry:focus-within {
    border-color: #38bdf8;
}
.cal-grid-hdr {
    color: #94a3b8;
    font-size: 11.5px;
    font-weight: 700;
    letter-spacing: 1px;
    padding: 6px 0px;
}
.cal-month-title {
    font-size: 15.5px;
    font-weight: 700;
    color: #f4f4f5;
}
.cal-day-btn {
    background: rgba(27, 31, 41, 0.58);
    color: #f4f4f5;
    border: 1px solid rgba(255, 255, 255, 0.04);
    border-radius: 11px;
    padding: 4px;
    min-width: 58px;
    min-height: 54px;
    font-size: 13.5px;
    box-shadow: none;
}
.cal-day-btn:hover {
    background-color: rgba(255, 255, 255, 0.09);
    border-color: rgba(255, 255, 255, 0.16);
}
.cal-day-today {
    background-color: rgba(56, 189, 248, 0.16);
    border-color: rgba(56, 189, 248, 0.48);
    color: #38bdf8;
}
.cal-day-selected {
    border: 1.5px solid #38bdf8;
    background-color: rgba(56, 189, 248, 0.24);
}
.cal-day-num {
    font-size: 13.5px;
    font-weight: 600;
}
.cal-dot-sched {
    color: #a78bfa;
    font-size: 11px;
}
.cal-dot-ev {
    color: #34d399;
    font-size: 11px;
}
.cal-dot-task {
    color: #38bdf8;
    font-size: 11px;
}
.cal-legend {
    background-color: rgba(24, 28, 38, 0.85);
    border: 1px solid rgba(255, 255, 255, 0.06);
    border-radius: 10px;
    padding: 7px 12px;
    margin-top: 6px;
}
.cal-detail-pane {
    background-color: rgba(24, 28, 38, 0.92);
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 14px;
    padding: 16px 18px;
}
.cal-timer-badge {
    font-size: 12px;
    font-weight: 700;
    letter-spacing: 0.8px;
    padding: 6px 16px;
    border-radius: 999px;
    background-color: rgba(27, 31, 41, 0.92);
    border: 1px solid rgba(255, 255, 255, 0.08);
    color: #a1a1aa;
}
.cal-timer-badge.running {
    background-color: rgba(52, 211, 153, 0.14);
    border-color: rgba(52, 211, 153, 0.35);
    color: #34d399;
}
.cal-timer-readout {
    font-size: 48px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
    color: #f4f4f5;
    margin: 8px 0px;
}
.cal-timer-readout.running {
    color: #38bdf8;
}
.cal-timer-btn {
    background-color: rgba(56, 189, 248, 0.14);
    color: #38bdf8;
    border: 1px solid rgba(56, 189, 248, 0.45);
    border-radius: 12px;
    padding: 11px 32px;
    min-height: 44px;
    font-size: 14px;
    font-weight: 700;
    box-shadow: none;
}
.cal-timer-btn:hover {
    background-color: rgba(56, 189, 248, 0.24);
    border-color: #38bdf8;
    color: #f4f4f5;
}
.cal-timer-btn.stop {
    background-color: rgba(248, 113, 113, 0.14);
    color: #f87171;
    border-color: rgba(248, 113, 113, 0.45);
}
.cal-timer-btn.stop:hover {
    background-color: rgba(248, 113, 113, 0.24);
    border-color: #f87171;
    color: #f4f4f5;
}
.cal-stat-card {
    background-color: rgba(27, 31, 41, 0.92);
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 12px;
    padding: 16px 24px;
}
.cal-stat-val {
    font-size: 24px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
    color: #f4f4f5;
}
switch {
    background-color: rgba(113, 113, 122, 0.35);
    border-radius: 999px;
}
switch:checked {
    background-color: #38bdf8;
}
scrollbar slider {
    background-color: rgba(255, 255, 255, 0.20);
    border-radius: 999px;
    min-width: 7px;
    min-height: 7px;
}
scrollbar slider:hover {
    background-color: rgba(255, 255, 255, 0.34);
}
"#;

/// Paleta RGB oficial de Google Calendar para mapear cualquier `color_hex` al estilo CSS más cercano.
const PALETTE: [(&str, u8, u8, u8); 12] = [
    ("lavender", 0x79, 0x86, 0xcb),
    ("sage", 0x33, 0xb6, 0x79),
    ("grape", 0x8e, 0x24, 0xaa),
    ("flamingo", 0xe6, 0x7c, 0x73),
    ("banana", 0xf6, 0xbf, 0x26),
    ("tangerine", 0xf4, 0x51, 0x1e),
    ("peacock", 0x03, 0x9b, 0xe5),
    ("graphite", 0x61, 0x61, 0x61),
    ("blueberry", 0x3f, 0x51, 0xb5),
    ("basil", 0x0b, 0x80, 0x43),
    ("tomato", 0xd5, 0x00, 0x00),
    ("sky", 0x38, 0xbd, 0xf8),
];

/// Devuelve `(card_css_class, chip_css_class)` correspondiente al color HEX más cercano en la paleta.
#[must_use]
pub fn color_classes_for_hex(hex: Option<&str>) -> (&'static str, &'static str) {
    let name = match hex.and_then(parse_hex_rgb) {
        Some((r, g, b)) => PALETTE
            .iter()
            .min_by_key(|(_, pr, pg, pb)| {
                let dr = i32::from(r) - i32::from(*pr);
                let dg = i32::from(g) - i32::from(*pg);
                let db = i32::from(b) - i32::from(*pb);
                dr * dr + dg * dg + db * db
            })
            .map_or("sky", |(n, _, _, _)| *n),
        None => "sky",
    };

    match name {
        "lavender" => ("gcal-c-lavender", "gcal-chip-lavender"),
        "sage" => ("gcal-c-sage", "gcal-chip-sage"),
        "grape" => ("gcal-c-grape", "gcal-chip-grape"),
        "flamingo" => ("gcal-c-flamingo", "gcal-chip-flamingo"),
        "banana" => ("gcal-c-banana", "gcal-chip-banana"),
        "tangerine" => ("gcal-c-tangerine", "gcal-chip-tangerine"),
        "peacock" => ("gcal-c-peacock", "gcal-chip-peacock"),
        "graphite" => ("gcal-c-graphite", "gcal-chip-graphite"),
        "blueberry" => ("gcal-c-blueberry", "gcal-chip-blueberry"),
        "basil" => ("gcal-c-basil", "gcal-chip-basil"),
        "tomato" => ("gcal-c-tomato", "gcal-chip-tomato"),
        _ => ("gcal-c-sky", "gcal-chip-sky"),
    }
}

fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}
