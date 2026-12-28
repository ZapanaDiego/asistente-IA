# `assistant/` — Agente Local MCP (`rmcp`) para Laptop y PCs

Esta carpeta contendrá el agente ligero en **Rust** que correrá en la laptop y computadoras de escritorio, conectado al servidor **exclusivamente por Tailscale** (sin abrir puertos públicos):

- Expone herramientas **MCP (`rmcp`)** con permisos estrictos de **solo lectura** sobre carpetas permitidas (`allowed_roots`).
- Busca y transfiere archivos solicitados desde el celular vía Telegram, soportando cola de espera (`file_jobs`) si el equipo está apagado.
- Recibe los resúmenes de clases transcritos desde la tablet y los deposita ordenados por curso en una carpeta autorizada.

> **Estado:** Fase de documentación (ver [`../docs/03-Multidispositivo-Familia-y-Archivos.md`](../docs/03-Multidispositivo-Familia-y-Archivos.md)).
