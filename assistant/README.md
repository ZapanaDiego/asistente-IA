# `assistant/` — Código Real Migrado de Carlos (Linux → Multiplataforma)

Esta carpeta contiene **una copia limpia del código fuente real de Carlos** (sin binarios compilados `target/`, sin cachés y **sin ningún secreto/token/credencial**), lista para evolucionar hacia el agente multi-dispositivo conectado al servidor por Tailscale y MCP (`rmcp`).

> **Importante:** Los archivos originales que corren en la laptop de Diego (`~/.local/`) **no fueron modificados ni movidos**.

## Contenido de esta Carpeta

| Subcarpeta | Lenguaje | Qué incluye |
|---|---|---|
| [`carlos-rs/`](carlos-rs/) | **Rust (ed. 2024)** | Workspace de **10 crates**: `carlos-types`, `carlos-control`, `carlos-docs`, `carlos-desktop`, `carlos-nlu` (ONNX), `carlos-storage`, `carlos-audio` (VAD/STT/escucha), `carlos-ai` (router/Gemini/TTS/tools), `carlos-uni` (OAuth/Gmail/Classroom), `carlos-bin` (`carlos-ctl` y `carlosd`). |
| [`carlos-calendar-rs/`](carlos-calendar-rs/) | **Rust (ed. 2024)** | Workspace de **5 crates** optimizados: `carlos-cal-core` (JSON + Markdown, UTC−5 fijo), `carlos-cal-cli` (`carlos-cal`), `carlos-cal-sync` (Keep-Alive + ETag/304), `carlos-cal-notify` y `carlos-cal-ui` (GTK4). |
| [`legacy-python/`](legacy-python/) | **Python 3 / JS / C** | Módulos Python de `~/.local/lib/carlos/` (incl. `core/`, `tests/` con 101 pruebas), extensión web de pestañas (`extension-pestanas/` JS) y `carlos-clock.c`. |
| [`bin-scripts/`](bin-scripts/) | **Bash / Python 3** | Scripts ejecutables de voz, escritorio y utilidades: `carlos`, `asistente-voz`, `hablar`, `carlos-pc`, `carlos-pantalla`, `carlos-documento`, `carlos-escucha-toggle`, `carlos-tabs-host`, `carlos-selftest`, `carlos-universidad`, `carlos-conversar`, `carlos-reuniones`, `carlos-memoria`, `carlos-fastfetch`. |
| [`plugin-config/`](plugin-config/) | **Markdown / JSON / Python** | Reglas de personalidad y seguridad (`AGENTS.md`), skills (`agenda`, `escritorio`, `universidad`) y el hook de seguridad `guard.py`. |

Para ver el desglose completo de **lenguajes, dependencias instaladas y cómo portar cada parte a Windows**, consulta [`../docs/07-Inventario-Dependencias-y-Portabilidad.md`](../docs/07-Inventario-Dependencias-y-Portabilidad.md).
