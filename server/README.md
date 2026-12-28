# `server/` — Código e Infraestructura del Servidor Central (VPS)

Esta carpeta contendrá exclusivamente todo lo que se ejecutará 24/7 en el servidor VPS alquilado:

- `orchestrator/`: Router Nivel 1 (reglas rápidas), Nivel 2 (clasificador pequeño ONNX de intención y dificultad) y Nivel 3 (adaptador LLM con personalidades).
- `personas/`: Perfiles JSON/YAML de cada asistente (ej. Carlos para Diego y perfiles familiares).
- `integrations/`: Conectores de solo servidor (correos multi-cuenta, Google Calendar lectura/escritura como historial, relay temporal de archivos).
- `n8n/`: Flujos exportados en JSON para WhatsApp y automatizaciones.
- `deploy/`: `docker-compose.yml`, límites de RAM/CPU y configuración de despliegue continuo por SSH desde GitHub.

> **Estado:** Pendiente de implementación (ver [`../docs/01-Servidores-Precios-y-Red.md`](../docs/01-Servidores-Precios-y-Red.md) y [`../docs/02-Arquitectura-Orquestador-Hibrido.md`](../docs/02-Arquitectura-Orquestador-Hibrido.md)).
