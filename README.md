# Asistente IA Multi-dispositivo y Multi-usuario

Ecosistema de asistente inteligente distribuido construido en **Rust** (servidor central y agente de escritorio) con cliente móvil en **Kotlin / Jetpack Compose**, mensajería vía **Telegram (`Teloxide`)** (con interfaz desacoplada `ChannelAdapter`), orquestación híbrida en 3 niveles y conexión privada mediante **MCP (`rmcp`) sobre Tailscale**.

> **Estado actual:** Implementación activa en `assistant/`, `server/` y `mobile/`.  
> **Guía técnica y reglas para IA:** consulta [`AGENTS.md.example`](AGENTS.md.example).

---

## Arquitectura Confirmada

| Capa | Tecnología | Propósito |
|---|---|---|
| **Servidor / API** | **Rust** (`Axum` + `Tokio`) | API central, coordinación, workers aislados y autenticación Bearer (`sha2` + `subtle`). |
| **Base de datos** | **SQLite (modo WAL)** vía **`SQLx`** | Almacenamiento ligero y concurrente para usuarios, dispositivos, agenda y memoria. |
| **Agente de escritorio** | **Rust Workspace** (5 crates en `assistant/`) | `assistant-core`, `assistant-memory` (BM25/Markdown), `assistant-executors`, `assistant-daemon` y `assistant-io`. |
| **Mensajería** | **Telegram (`Teloxide`)** + `ChannelAdapter` | Alertas proactivas, botones inline y transferencia de archivos (extensible a otros canales). |
| **Orquestador híbrido** | **3 niveles** | Nivel 1 determinista (`< 5 ms`, `$0`) → Nivel 2 semántico local (ONNX) → Nivel 3 LLM intercambiable. |
| **Conexión entre equipos** | **MCP (`rmcp`) sobre Tailscale** | Acceso controlado por lista blanca (`allowed_roots`) sin abrir puertos públicos. |
| **Audio / Transcripción** | **Whisper** (local / API) | Dictado rápido y transcripción diferida de audios largos. |

---

## Estructura del Repositorio

```text
asistente-IA/
├── AGENTS.md.example   # Plantilla pública de arquitectura, modelos, skills bajo demanda y MCP
├── server/             # Servidor central VPS (Axum, SQLx/SQLite WAL, Teloxide, workers)
├── assistant/          # Workspace Rust de escritorio, CLI/daemon y extensión de navegador
└── mobile/             # Cliente móvil Android (Kotlin / Jetpack Compose)
```

- [`AGENTS.md.example`](AGENTS.md.example) — Arquitectura de modelos, perfiles configurables, buenas prácticas en la nube, skills y MCP.
- [`server/README.md`](server/README.md) — Detalles del servidor central VPS.
- [`assistant/README.md`](assistant/README.md) — Detalles del agente de escritorio y crates en Rust.
- [`mobile/README.md`](mobile/README.md) — Detalles del cliente móvil.

---

## Capturas del Ecosistema

| Escritorio Linux (Hyprland + Panel de Voz) | Móvil Android (`Carlos · Enfoque`) |
| :---: | :---: |
| <img src="assets/desktop-carlos-hdmi.png" alt="Panel flotante Carlos Voz en vivo en Hyprland" width="520"/> | <img src="assets/mobile-launcher.png" alt="Launcher Android Carlos Enfoque" width="240"/> |
