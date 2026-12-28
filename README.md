# Asistente IA Multi-dispositivo y Familiar

Ecosistema de asistente inteligente distribuido en tres capas separadas dentro de este mismo repositorio, conectado mediante un servidor VPS central y red privada cifrada (Tailscale).

> **Estado actual:** Fase de planificación y arquitectura (documentación completa en [`docs/`](docs/)). Aún sin código de aplicación.

---

## Estructura del Repositorio

```text
asistente-IA/
├── server/          # Código e infraestructura que correrá en el VPS (orquestador, n8n, DB, APIs)
├── assistant/       # Código del agente local para laptop y PCs de escritorio
├── mobile/          # Integración, configuración y cliente ligero para los celulares
└── docs/            # Estudio, precios de servidores, arquitectura y hoja de ruta (.md)
```

### 1. [`server/`](server/README.md) — Servidor Central (VPS)
Todo lo que vive 24/7 en la nube económica:
- Orquestador híbrido de 3 niveles (reglas deterministas `< 5 ms`, clasificador pequeño ONNX y adaptador LLM).
- Motor de personalidades y perfiles familiares multi-usuario.
- Flujos de `n8n` (WhatsApp, alertas de correo, calendario lectura/escritura).
- Base de datos de memoria curada e historial de peticiones + Docker Compose y CI/CD.

### 2. [`assistant/`](assistant/README.md) — Agente en Laptop y PCs
Todo lo que corre en cada computadora/laptop conectada por red privada:
- Servicio ligero conectado al servidor por WebSocket/HTTPS sobre Tailscale.
- Búsqueda y envío seguro de archivos hacia el servidor/celular.
- Ejecución de comandos locales autorizados por dispositivo.

### 3. [`mobile/`](mobile/README.md) — Celulares (Diego y Familia)
Todo lo necesario del lado móvil:
- Identificación de cada celular (`device_id` / número de WhatsApp) vinculado a su usuario y asistente.
- Flujos de entrada por texto/voz en WhatsApp, atajos HTTP o cliente ligero.

### 4. [`docs/`](docs/) — Documentación y Planificación
- [00 — Visión y Requisitos](docs/00-Vision-y-Requisitos.md)
- [01 — Servidores, Precios y Red Privada](docs/01-Servidores-Precios-y-Red.md)
- [02 — Arquitectura del Orquestador Híbrido](docs/02-Arquitectura-Orquestador-Hibrido.md)
- [03 — Multi-dispositivo, Familia y Transferencia de Archivos](docs/03-Multidispositivo-Familia-y-Archivos.md)
- [04 — Integraciones: n8n, WhatsApp, Correos, Calendar e IA](docs/04-Integraciones-n8n-WhatsApp-Correo-Calendar-IA.md)
- [05 — GitHub, Despliegue en Tiempo Real y Hoja de Ruta](docs/05-GitHub-Despliegue-y-Hoja-de-Ruta.md)
