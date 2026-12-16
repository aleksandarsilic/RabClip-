# Architecture

This guide explains how RabClip is structured and how a task moves through the
system. The whole pipeline runs locally and needs no API keys.

## High-Level System

```text
Browser
  -> Frontend (Next.js, app router + server proxies)
  -> Backend (Rust / Axum)
  -> PostgreSQL (tasks, sources, clips, auth, settings)
  -> Worker (DB polling, inside the API by default)
  -> Rust engine (ffmpeg/ffprobe)
  -> CLIPS_DIR (served by the API)
```

Task creation is fast: the API writes a task row and returns. Clip generation
happens out of band in the worker.

## Runtime components

### Frontend

Location:

- `frontend/src/app`
- `frontend/src/components`
- `frontend/src/lib`

Responsibilities:

- Authentication UI
- Task creation, task list, and clip playback
- Share pages, ZIP downloads, and clip export presets
- Admin and hosted-plan screens
- Same-origin `/api/*` route handlers that attach the session and proxy the
  backend

Technology: Next.js, React, Tailwind CSS, Better Auth, Prisma.

### Backend API

Location:

- `backend/src/main.rs` (startup, migrations, embedded worker)
- `backend/src/api/` (routing and handlers)
- `backend/src/repositories/` (database access)
- `backend/src/worker.rs` (queue polling and rendering)

Responsibilities:

- Validate and authorize requests
- Create tasks, sources, and clip records
- Serve uploads, clip files, archives, and exports
- Stream progress with Server-Sent Events
- Provide the catalog routes (fonts, caption templates, feature flags)
- Persist settings and admin configuration

Technology: Rust, Axum, sqlx, tokio.

### Worker

Location:

- `backend/src/worker.rs`
- `backend/src/bin/worker.rs` (standalone binary)

Responsibilities:

- Claim the oldest queued task from PostgreSQL
- Mark it `processing` and publish progress
- Resolve the source (upload or `yt-dlp`)
- Call the shared Rust engine
- Write clips and metadata back to the database
- Honour cancellation and clean up partial output

The worker is database-backed, not Redis-backed, so any machine with the same
`DATABASE_URL` and `CLIPS_DIR` can render. It runs inside the API when
`RUN_WORKER=true`.

### Shared engine

Location: `rust/`

The engine has no HTTP or database code. It takes an input file (and optional
source range), analyses audio/speech, picks clip candidates, and renders them
with `ffmpeg`. `backend/src/worker.rs` maps database rows to engine options and
turns results into `generated_clips` rows.

### PostgreSQL

The source of truth for users, sessions, sources, tasks, clips, exports, share
tokens, settings, and feature flags. The API applies the SQL files in
`backend/src/migrations/sql` at startup and records them in
`schema_migrations`.

### Redis

Used for caching and health checks. It is not required for task delivery.

## Repository layout

- `backend/`: Rust API, worker, repositories, migrations
- `frontend/`: Next.js app and server-side proxies
- `rust/`: local clipping engine (also usable as a CLI)
- `mcp/`: Rust MCP server that talks to the REST API
- `docs/`: operator and developer documentation
- `docker-compose.yml`, `init.sql`, `.env.example`, `start.sh`

## Backend architecture

### Routing

`backend/src/api/mod.rs` builds one Axum router. Route groups:

- `api/tasks.rs`: task list/create/read, clips, files, share, progress
- `api/task_actions.rs`: source check, shared pages, ZIP, cancel/resume/unlock,
  settings, clip exports
- `api/upload.rs`: local uploads and upload authorization
- `api/catalog.rs`: fonts, caption templates, feature flags, B-roll status

Authentication is signed-header based (`x-rabclip-user-id`,
`x-rabclip-team-id`, `x-rabclip-ts`, `x-rabclip-signature`) or an API key.
The frontend attaches those headers in its server routes.

### Repositories

Repositories wrap typed SQL: tasks, clips, sources, users, auth, settings,
exports, and billing summary. Handlers never build tenant filters by hand; the
shared authorization helpers check owner, team membership, or admin access.

### Worker loop

1. Select one `queued` task with `FOR UPDATE SKIP LOCKED`.
2. Set `status='processing'`, clear stale progress, and delete previous clips.
3. Resolve the source file. Remote links use `yt-dlp`; if it is missing the task
   fails with a clear message.
4. Run the engine for the requested range and clip count.
5. Insert clips and mark the task `completed`.
6. If the task is cancelled while rendering, discard the output and leave the
   task cancelled.

`rabclip-worker` runs the same loop without the HTTP server.

## Task lifecycle

1. **Creation.** The frontend posts to `/api/tasks/create`; the frontend proxy
   forwards to `POST /tasks/` with a signed identity. The API stores the source
   and task settings (`tasks.source_metadata`) and returns the task id.
2. **Queueing.** The task starts as `queued` with a progress row.
3. **Processing.** The worker claims it, updates progress, and renders clips.
4. **Completion.** Clip rows and files are written, the task becomes
   `completed`, and the frontend refetches the task.
5. **Failure.** The task becomes `error` with a readable message; resume
   requeues it and regenerates all clips.

Cancellation is cooperative: status writes and clip inserts are guarded by
`status = 'processing'` so a late render cannot overwrite a cancelled task.

## Processing pipeline

1. **Input acquisition**: uploaded file under `TEMP_DIR`, or a remote link
   downloaded with `yt-dlp`.
2. **Analysis**: `ffprobe` metadata plus audio energy/silence and, when a local
   Whisper model is configured, word timestamps.
3. **Selection**: candidates are scored and trimmed to the requested length.
   Source ranges (`range_start`/`range_end`) are analysed and candidate times
   are shifted back to absolute source time.
4. **Rendering**: vertical crop, caption burn-in when transcript text exists,
   and H.264/AAC output under `CLIPS_DIR`.
5. **Persistence**: `generated_clips` stores the file path, `MM:SS` start/end,
   text, scores, and the source range used.

## Progress and realtime updates

`GET /tasks/{task_id}/progress` is a Server-Sent Events stream. It emits the
current status, percentage, and message, then keeps the connection alive while
the worker updates the task row. The frontend closes it when the task finishes.

## Data model overview

Important tables:

- `users`: auth identity, admin flag, default styling preferences
- `sources`: source type, title, original URL
- `tasks`: owner/team, status, progress, caption and font settings,
  `source_metadata` (workflow, output format, clip length, source range),
  share token and `share_enabled`
- `generated_clips`: file name/path, `MM:SS` start/end, selected text, scores,
  title/hook, on-screen order
- `clip_exports`: async export jobs and preset output paths
- `app_settings`, `feature_flags`: admin-managed runtime configuration
- Better Auth tables: `session`, `account`, `verification`

`generated_clips.task_id` cascades on task delete. A migration enforces a unique
`(task_id, clip_order)` pair.

## Storage model

Docker named volumes:

- `uploads` (input files and scratch space)
- `clips` (rendered output)
- `postgres_data`
- `redis_data`

Fonts, transitions, and the optional FX library are file-based assets mounted
from `backend/`. Clip exports and ZIP archives live under `TEMP_DIR` and are
served by the API.

## Feature coverage

Working locally:

- Uploads and remote links (when `yt-dlp` is installed)
- Source ranges, clip count and length
- Captions from SRT or a local Whisper model
- Task progress, cancel, resume, delete
- Share links, ZIP downloads, export presets
- Fonts, caption templates, feature flags
- Billing summary (informational in self-host mode)

Not ported from the Python backend:

- The frame editor and its timeline/trim/split/merge/caption edit endpoints
- Hosted social publishing, agent, teams, affiliates, and admin feedback flows
- Object storage and provider-based transcription/LLM selection

## Related reading

- [Configuration](./configuration.md)
- [Development](./development.md)
- [Local Rust engine](./rust-engine.md)
- [Render worker](./render-worker.md)
- [API Reference](./api-reference.md)
