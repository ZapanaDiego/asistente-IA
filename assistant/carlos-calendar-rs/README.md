# Carlos Calendar (`carlos-calendar-rs`)

Reescritura completa, idiomática y unificada de **Carlos Agenda** en **Rust (Edition 2024)**, reemplazando los módulos previos en C (`carlos-cal`, `carlos-cal-ui`) y Python (`carlos-cal-sync`, `carlos-cal-notify`) con un único workspace Cargo.

## Arquitectura del Workspace

```
carlos-calendar-rs/
├── .cargo/config.toml            # target-cpu=native
├── clippy.toml                   # Política de seguridad (0 remove_file / remove_dir / set_len)
├── Cargo.toml                    # Workspace (edition 2024, LTO thin, opt-level 3)
└── crates/
    ├── carlos-cal-core/          # Librería compartida (SQLite WAL, America/Lima, sources.toml, ICS + RRULE)
    ├── carlos-cal-cli/           # Binario `carlos-cal` (Waybar JSON, calendario Pango, CLI CRUD y timer)
    ├── carlos-cal-sync/          # Binario `carlos-cal-sync` (recuerdos.md, reuniones.md, Classroom, ICS con RRULE)
    ├── carlos-cal-notify/        # Binario `carlos-cal-notify` (alertas por bitmask y notify-send)
    └── carlos-cal-ui/            # Binario `carlos-cal-ui` (GTK4 + gtk4-layer-shell, 3 pestañas, toggle por flock)
```

## Mejoras clave respecto a la versión C + Python

1. **Expansión completa de `RRULE` en iCalendar (RFC 5545):** soporta `DAILY`, `WEEKLY` (con `BYDAY`), `MONTHLY`, `YEARLY`, `INTERVAL`, `COUNT`, `UNTIL`, `EXDATE` y excepciones `RECURRENCE-ID` en ventana móvil (`-30` a `+120` días).
2. **Corrección del refresco al completar tareas en `carlos-cal-ui`:** el botón `✓` ahora usa `Result<bool, CalError>` y refresca UI + Waybar inmediatamente.
3. **Múltiples calendarios `.ics` preservados:** guardar una URL desde la UI añade el enlace a `ics_urls` sin sobrescribir los ya configurados.
4. **Seguridad y escrituras atómicas:** `clippy.toml` prohíbe `remove_file`, `remove_dir`, `remove_dir_all` y `File::set_len` en compilación; toda persistencia de archivos usa `.tmp.<pid>` + `sync_all` + `rename`.

## Compilación y pruebas

```bash
cd /home/diego/.local/src/carlos-calendar-rs
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release --workspace
```
