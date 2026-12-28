# `server/` — Servidor Central VPS (Rust + Axum + SQLx MySQL + Teloxide)

Esta carpeta contendrá el crate principal que correrá 24/7 en el VPS (Hetzner 4 GB RAM):

- **API y coordinador (`Axum` + `Tokio`).**
- **Base de datos central (`MySQL 8.x` vía `SQLx`)** como única fuente de verdad (Google Calendar será solo espejo visual).
- **Adaptadores de mensajería (`ChannelAdapter`):** `Telegram` (`Teloxide`) como canal principal desde el día 1 y espacio preparado para añadir `WhatsApp` en el futuro.
- **Orquestador híbrido de 3 niveles (sin `n8n`):** reglas exactas `< 5 ms` → clasificador local `ort` ONNX (`0.80` lectura / `0.92` escritura) → LLM en la nube.
- **Workers en segundo plano:** radar de puntos extracurriculares con **worker LLM aislado sin herramientas** (anti *prompt injection*), cola de transcripción diferida de clases (Groq Whisper / Gemini Audio) y sincronización espejo a Calendar.

> **Estado:** Fase de documentación (ver [`../docs/`](../docs/)).
