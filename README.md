# Asistente IA Multi-dispositivo y Familiar

Ecosistema de asistente inteligente distribuido construido en **Rust (Cargo Workspace)** sobre un servidor VPS económico con **MySQL**, **Telegram (`Teloxide`)** como canal principal (desacoplado para agregar **WhatsApp** después), clasificador semántico local **`ort` (ONNX)** y conexión privada mediante **MCP (`rmcp`) sobre Tailscale**.

> **Estado actual:** Fase de diseño y documentación completa (sin código de aplicación todavía).  
> **Última actualización de arquitectura:** 28 de diciembre de 2026 (`America/Lima`).

---

## Decisiones de Arquitectura Confirmadas

| Capa | Tecnología Elegida | Propósito |
|---|---|---|
| **Lenguaje principal** | **Rust** (Cargo Workspace único) | Bajo consumo de RAM, velocidad en ms y reutilización de `carlos-rs` / `carlos-calendar-rs`. |
| **Servidor / API** | **Axum** + **Tokio** | API central, webhooks y coordinación de tareas. |
| **Base de datos** | **MySQL 8.x** vía **`SQLx`** | Única fuente de verdad estructurada (Google Calendar funciona como espejo). |
| **Mensajería** | **Telegram (`Teloxide`)** principal + interfaz `ChannelAdapter` | Alertas proactivas gratis, archivos grandes y botones inline; listo para sumar **WhatsApp** más adelante. |
| **Orquestador híbrido** | **3 niveles nativos en Rust** (sin `n8n`) | Reglas `< 5 ms` → `ort` ONNX (`0.80` lectura / `0.92` escritura) → LLM en la nube. |
| **Conexión entre equipos** | **MCP (`rmcp`) sobre Tailscale** | Acceso de solo lectura a archivos autorizados sin abrir puertos públicos. |
| **Transcripción de clases** | **Groq Whisper / Gemini Audio API** | Procesamiento diferido de audios largos desde la tablet (`whisper-rs` solo como fallback opcional). |

---

## Estructura del Repositorio

```text
asistente-IA/
├── server/          # Servidor central VPS (Axum, SQLx/SQLite, Teloxide, ort ONNX, integraciones)
├── assistant/       # Agente ligero MCP (rmcp) para laptop y computadoras de escritorio
└── mobile/          # Cliente/grabador para tablet Android (Termux/Rust) y accesos desde celulares
```

- [`server/README.md`](server/README.md) — Qué vivirá en el servidor VPS.
- [`assistant/README.md`](assistant/README.md) — Qué correrá en la laptop y PCs de escritorio.
- [`mobile/README.md`](mobile/README.md) — Qué correrá en celulares y tablet.
