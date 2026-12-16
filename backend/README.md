# Backend

The RabClip backend is a Rust service (`rabclip-backend`) built with Axum and
sqlx. It runs locally, needs no API keys, and shares the PostgreSQL database and
Redis instance with the rest of the stack.

## Requirements

- Rust stable (edition 2021)
- `ffmpeg` on `PATH` for media work
- PostgreSQL and Redis when running the full stack

```bash
# macOS
brew install ffmpeg

# Linux (Ubuntu)
sudo apt update && sudo apt install ffmpeg

# Windows (Chocolatey)
choco install ffmpeg
```

## Run

```bash
cd backend
cargo run
```

The service listens on `0.0.0.0:8000` by default. Configure it with the same
environment variables described in the repository `.env.example`, in
particular `DATABASE_URL`, `REDIS_HOST`, `REDIS_PORT`, `BACKEND_AUTH_SECRET`,
and `CORS_ORIGINS`.

## Checks

```bash
cd backend
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Or from the repository root: `make check-backend` and `make test-backend`.

## Layout

- `src/api/`: Axum router and handlers (tasks, uploads, actions, catalog)
- `src/repositories/`: typed SQL for tasks, clips, sources, users, settings
- `src/worker.rs`: database-polling render worker
- `src/bin/worker.rs`: standalone `rabclip-worker` binary
- `src/migrations/sql`: embedded PostgreSQL migrations
- `src/*.rs`: shared modules (config, auth, captions, fonts, workflows, …)
- `fonts`, `transitions`, `fx_library`: runtime assets

## What it serves

- `GET /`, `GET /health`, `GET /health/db`, `GET /health/redis`
- `GET/POST /tasks`, `GET/PATCH/DELETE /tasks/{task_id}`
- `POST /tasks/{task_id}/settings`, `cancel`, `resume`, `unlock`
- `GET /tasks/{task_id}/progress` (SSE)
- `GET /tasks/{task_id}/clips` and clip files
- `GET /tasks/{task_id}/clips/zip` and ZIP preflight
- `POST /tasks/{task_id}/clips/{clip_id}/exports` and export status/file routes
- `POST/DELETE /tasks/{task_id}/share`
- `POST /tasks/source-check`, `GET /tasks/shared/{share_token}` and its clip files
- `POST /upload`, `POST /upload/authorize`
- `GET /fonts`, `GET/DELETE /fonts/{name}`, `POST /fonts/upload`
- `GET /caption-templates`, `GET /feature-flags`, `GET /broll/status`
- `GET/POST /api-keys/` and `DELETE /api-keys/{key_id}` (signed session only;
  self-hosted accounts do not need a verified email)

The worker renders queued tasks locally with the shared `rust/` engine. It runs
inside the API when `RUN_WORKER=true`; `cargo run --bin rabclip-worker` runs it
on its own against the same database and `CLIPS_DIR`.
