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
├── server/          # Servidor central VPS (Axum, SQLx/MySQL, Teloxide, ort ONNX, integraciones)
├── assistant/       # Agente ligero MCP (rmcp) para laptop y computadoras de escritorio
├── mobile/          # Cliente/grabador para tablet Android (Termux/Rust) y accesos desde celulares
└── docs/            # Planificación técnica, arquitectura, seguridad, tablet y referencias (.md)
```

- [`server/README.md`](server/README.md) — Qué vivirá en el servidor VPS.
- [`assistant/README.md`](assistant/README.md) — Qué correrá en la laptop y PCs de escritorio.
- [`mobile/README.md`](mobile/README.md) — Qué correrá en celulares y futura tablet universitaria.

### Documentación Completa (`docs/`)
- [00 — Visión, Requisitos y Decisiones](docs/00-Vision-y-Requisitos.md)
- [01 — Servidores, Precios, MySQL y Red Tailscale](docs/01-Servidores-Precios-y-Red.md)
- [02 — Arquitectura del Orquestador Híbrido (3 Niveles)](docs/02-Arquitectura-Orquestador-Hibrido.md)
- [03 — Multi-dispositivo, Familia, MCP y Archivos](docs/03-Multidispositivo-Familia-y-Archivos.md)
- [04 — Integraciones: Telegram, WhatsApp Futuro, Correos, Calendar e IA](docs/04-Integraciones-n8n-WhatsApp-Correo-Calendar-IA.md)
- [05 — GitHub, Workspace Rust, Despliegue y Hoja de Ruta](docs/05-GitHub-Despliegue-y-Hoja-de-Ruta.md)
- [06 — Casos Reales, Tablet Universitaria y Referencias](docs/06-Casos-Reales-Tablet-y-Referencias.md)
- [07 — Inventario de Código, Dependencias y Portabilidad (Windows / Otros SO)](docs/07-Inventario-Dependencias-y-Portabilidad.md)
- [08 — Modularización 100 % Rust y Ejecutor LLM Intercambiable](docs/08-Modularizacion-Rust-y-Ejecutor-LLM.md)
