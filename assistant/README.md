# `assistant/` — Código Real Migrado de Carlos (Linux → Multiplataforma)

Esta carpeta contiene **una copia limpia del código fuente real de Carlos** (sin binarios compilados `target/`, sin cachés y **sin ningún secreto/token/credencial**), lista para evolucionar hacia el agente multi-dispositivo conectado al servidor por Tailscale y MCP (`rmcp`).

> **Importante:** Los archivos de configuración local (`~/.local/`, `~/.config/`) **no se incluyen en el repositorio**.

## Contenido de esta Carpeta

| Subcarpeta | Lenguaje | Qué incluye |
|---|---|---|
| [`carlos-rs/`](carlos-rs/) | **Rust (ed. 2024)** | Workspace de **11 crates**: `carlos-types`, `carlos-control`, `carlos-docs`, `carlos-desktop`, `carlos-nlu` (ONNX), `carlos-storage`, `carlos-audio` (VAD/STT/escucha), `carlos-ai` (router/Gemini/TTS/tools), `carlos-guard` (hook de seguridad), `carlos-uni` (OAuth/Gmail/Classroom/Calendar/Tasks/`agenda-sync`), `carlos-bin` (`carlos-ctl` y `carlosd`). |
| [`carlos-calendar-rs/`](carlos-calendar-rs/) | **Rust (ed. 2024)** | Workspace de **5 crates** optimizados: `carlos-cal-core` (JSON + Markdown, UTC−5 fijo), `carlos-cal-cli` (`carlos-cal`), `carlos-cal-sync` (Keep-Alive + ETag/304), `carlos-cal-notify` y `carlos-cal-ui` (GTK4). |
| [`browser-extension/`](browser-extension/) | **JavaScript (WebExtension)** | Extensión nativa de pestañas para Zen/Firefox (`background.js`, `manifest.json`, `carlos_tabs.json`). |
| [`bin-scripts/`](bin-scripts/) | **Bash / Python 3** | Scripts de referencia/transición de voz, escritorio y utilidades (el reemplazo nativo principal ya vive en `carlos-rs/`). |
