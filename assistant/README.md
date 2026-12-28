# `assistant/` — Agente Local para Laptop y Computadoras

Esta carpeta contendrá exclusivamente el código ligero que correrá en la laptop y las computadoras de escritorio conectadas al servidor:

- Conexión persistente y cifrada hacia el VPS vía **Tailscale** (WebSocket / HTTPS).
- Registro e identidad del equipo (`laptop-diego`, `pc-casa`, etc.) y reporte de estado en línea.
- Buscador y emisor seguro de archivos desde rutas permitidas (`allowed_roots`) cuando se solicite un archivo desde el celular.
- Ejecutor de comandos locales predeterminados (abrir URLs/pestañas, control de sesión o integración con el asistente local).

> **Estado:** Pendiente de implementación (ver [`../docs/03-Multidispositivo-Familia-y-Archivos.md`](../docs/03-Multidispositivo-Familia-y-Archivos.md)).
