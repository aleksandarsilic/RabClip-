# RabClip Documentation

This directory is the canonical documentation hub for RabClip.

If you are new to the project, start here:

1. Read [Setup](./setup.md) to get the app running.
2. Review [Configuration](./configuration.md) to understand environment variables and operating modes.
3. Use [App Guide](./app-guide.md) to learn the user-facing parts of the product.
4. Use [Architecture](./architecture.md) to understand how the system works end to end.
5. Use [Troubleshooting](./troubleshooting.md) when something goes wrong.

## Documentation Map

- [Setup](./setup.md)
  - Docker-first installation
  - Local Rust and frontend commands
  - First-run checklist
  - Production-minded setup notes
- [Dynamic edits](./dynamic-edits.md)
  - Legacy Python/TypeScript effect pipeline, not part of the Rust build
- [Local Rust engine](./rust-engine.md)
  - No API keys; local ffmpeg and optional Whisper/SRT captions
  - Rule-based clip selection, manifest format, and limits
- [Video workers on other machines](./render-worker.md)
  - `rabclip-worker`, shared database and clip folder, cancel/resume
- [Autoscaling render workers](./autoscaling.md) — legacy Python worker
  autoscaler, not available in the current Rust backend
- [Configuration](./configuration.md)
  - Runtime, worker, auth, and limit settings
  - Frontend build-time variables
  - Which legacy provider variables are no longer read
- [Feedback inbox](./feedback.md)
  - Legacy hosted feedback pipeline, not ported to the Rust backend
- [App Guide](./app-guide.md)
  - Main screens and routes
  - Core user workflows
  - Hosted versus self-host differences
- [Architecture](./architecture.md)
  - Frontend, Rust API, worker, PostgreSQL
  - Queue, progress, and rendering flow
  - Database model overview
- [API Reference](./api-reference.md)
  - Frontend proxy routes
  - Backend endpoints
  - Notes on auth and streaming
- [Development](./development.md)
  - Repository layout
  - Commands for each app
  - Common workflows
  - Where to modify major features
- [Troubleshooting](./troubleshooting.md)
  - Startup failures
  - Stuck tasks
  - Auth, fonts, billing, and YouTube issues
  - Performance and recovery guidance

## What RabClip Is

RabClip turns long-form videos into short vertical clips. It runs on a local,
key-free pipeline: the Rust API queues a task, a database-polling worker analyses
speech and silence with `ffmpeg`, picks the strongest moments with deterministic
rules, and renders the clips. An existing SRT or a local Whisper model adds
captions; neither is required.

The current repository snapshot includes:

- `frontend/`: the main Next.js application
- `backend/`: the Rust (Axum + sqlx) API, worker, and repositories
- `rust/`: the local, API-key-free clip engine (shared with the backend)
- `mcp/`: a Rust MCP server for the REST API
- Root-level infrastructure files such as `docker-compose.yml`, `init.sql`, `.env.example`, and `start.sh`

## Legacy Feature Docs

The backend was replaced by the Rust implementation. Docs that are not linked in
the map above (for example media storage, the frame editor, live clipping,
workflows, automatic framing, social publishing, and the creator agent) describe
the earlier Python backend and are kept for reference only. Their endpoints and
workers are not part of the current build; see [Architecture](./architecture.md)
for what is actually served.

## Recommended Reading Paths

For operators:

1. [Setup](./setup.md)
2. [Configuration](./configuration.md)
3. [Troubleshooting](./troubleshooting.md)

For developers:

1. [Development](./development.md)
2. [Architecture](./architecture.md)
3. [API Reference](./api-reference.md)

For product and support:

1. [App Guide](./app-guide.md)
2. [Troubleshooting](./troubleshooting.md)

## Existing Documentation Outside `docs/`

This new docs tree replaces the need to hunt across several markdown files, but these older documents still contain useful context:

- [`README.md`](../README.md)
- [`QUICKSTART.md`](../QUICKSTART.md)
- [`CLAUDE.md`](../CLAUDE.md)
