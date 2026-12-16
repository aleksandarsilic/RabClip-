# Configuration

RabClip is configured with environment variables. The Docker stack reads the
repository-root `.env`; a local `cargo run` in `backend/` also loads
`backend/.env`. Everything needed to clip videos works with the defaults and no
API keys.

## Minimal setup

```env
SELF_HOST=true
BETTER_AUTH_SECRET=replace_this
BACKEND_AUTH_SECRET=replace_this
```

The frontend uses `BETTER_AUTH_SECRET` for sessions and signs backend requests
with `BACKEND_AUTH_SECRET`. The Rust API verifies those signatures; keep both
values identical between the frontend and backend services.

## Core runtime

| Variable | Default | Meaning |
|----------|---------|---------|
| `DATABASE_URL` | `postgresql://localhost:5432/rabclip` | PostgreSQL connection string. `postgresql+asyncpg://` and `postgresql+psycopg://` are normalized automatically. |
| `DATABASE_POOL_SIZE` | `5` | Connections per API/worker process. |
| `DATABASE_MAX_OVERFLOW` | `0` | Extra connections above the pool size. |
| `DATABASE_POOL_TIMEOUT_SECONDS` | `10` | Wait before giving up on a connection. |
| `DATABASE_POOL_RECYCLE_SECONDS` | `1800` | Recycle connections after this age; `0` disables. |
| `HOST` | `0.0.0.0` | API bind address. |
| `PORT` | `8000` | API port. |
| `REDIS_HOST` / `REDIS_PORT` | `localhost` / `6379` | Redis used for caching and the health endpoint. Redis is not the task queue. |
| `REDIS_PASSWORD` | empty | Redis password, if any. |
| `CORS_ORIGINS` | local hosts | Comma-separated allowed browser origins. |
| `TEMP_DIR` | `temp` | Uploads, archives, and export scratch space. |
| `RABCLIP_SERVICE` | `backend` | Service name used in logs. |

## Authentication

| Variable | Default | Meaning |
|----------|---------|---------|
| `BACKEND_AUTH_SECRET` | empty | HMAC secret shared with the frontend. Without it, signed requests are rejected. |
| `ALLOW_UNSIGNED_BACKEND_AUTH` | `false` | Development escape hatch; never enable in production. |
| `AUTH_SIGNATURE_TTL_SECONDS` | `300` | Maximum age of a signed request. |
| `APP_SETTINGS_ENCRYPTION_KEY` | empty | Encrypts admin-managed runtime settings. |

## Local rendering

| Variable | Default | Meaning |
|----------|---------|---------|
| `RUN_WORKER` | `true` | Run the database-polling worker inside the API process. |
| `WORKER_POLL_SECONDS` | `2` | Idle queue poll interval (1–60). |
| `RENDER_JOBS` | `4` | Concurrent renders per worker (1–32). |
| `CLIPS_DIR` | `{TEMP_DIR}/clips` | Where rendered clips are written and served from. |
| `MAX_CLIPS` | `5` | Upper bound on clips per task (1–50). |
| `DEFAULT_PROCESSING_MODE` | `fast` | `fast`, `balanced`, or `quality`. |
| `WHISPER_MODEL` | empty | Optional local Whisper model. Empty means no transcription; selection uses speech/silence analysis. |
| `WHISPER_BIN` | empty | Optional Whisper executable. |
| `WHISPER_ENGINE` | `auto` | `auto`, `cpp`, or `python`. Only used with `WHISPER_MODEL`. |
| `YT_DLP` | `yt-dlp` | Downloader for YouTube/Twitch/Kick links. Uploads do not need it. |

The worker runs wherever `RUN_WORKER=true`. A separate machine can run
`cargo run --bin rabclip-worker` against the same database and clip directory;
see [Render worker](./render-worker.md).

## Limits and plans

| Variable | Default | Meaning |
|----------|---------|---------|
| `MAX_VIDEO_DURATION` | `5400` | Maximum source length in seconds. |
| `MAX_VIDEO_UPLOAD_BYTES` | `4000000000` | Largest accepted upload. |
| `PRO_*`, `SCALE_*`, `TEAM_*` limits | see `.env.example` | Higher allowances for hosted plans. Ignored while `SELF_HOST=true`. |
| `PRO_PLAN_MINUTE_LIMIT` etc. | see `.env.example` | Monthly source-minute allowances for hosted plans. |

Set `NEXT_PUBLIC_MAX_VIDEO_UPLOAD_BYTES` to the same value as
`MAX_VIDEO_UPLOAD_BYTES` so the browser's pre-upload check matches.

## Product switches

| Variable | Default | Meaning |
|----------|---------|---------|
| `SELF_HOST` | `true` | Disables monetization, plans, and usage limits. |
| `WORKFLOWS_ACCESS` | `admins` (`all` in the local template) | Who may use server-side workflows: `all`, `admins`, or `off`. |
| `WORKFLOWS_ALLOWED_EMAILS` | empty | Extra emails allowed when access is `admins`. |
| `WORKFLOWS_PUBLIC` | empty | Workflow names anyone may run. |
| `REACTIONS_PROVIDER` | `off` | Reaction overlays are off in the key-free build. |
| `GIPHY_API_KEY` | empty | Only used when reactions are enabled. |
| `POSTHOG_PROJECT_TOKEN` / `POSTHOG_HOST` | empty / EU host | Backend analytics; off when unset. |

## Frontend variables

These are build-time values for Next.js. Rebuild the frontend after changing
them.

| Variable | Purpose |
|----------|---------|
| `NEXT_PUBLIC_APP_URL` | Public app origin. |
| `NEXT_PUBLIC_API_URL` | Browser-visible API origin. |
| `BACKEND_INTERNAL_URL` | Server-side API origin inside Docker. |
| `NEXT_PUBLIC_SELF_HOST` | Hides paid-plan UI when `true`. |
| `NEXT_PUBLIC_MAX_VIDEO_UPLOAD_BYTES` | Pre-upload size check. |
| `NEXT_PUBLIC_POSTHOG_KEY` / `NEXT_PUBLIC_POSTHOG_HOST` | Optional frontend analytics. |
| `NEXT_PUBLIC_PRO_PRICE_*`, `NEXT_PUBLIC_SCALE_PRICE_*` | Hosted price display. |

## What is not used anymore

The Rust backend does not read AssemblyAI, Soniox, OpenAI, Google, Anthropic,
OpenRouter, Ollama, Apify, Pexels, S3, or MEDIA_* variables. Provider-based
transcription, LLM clip selection, stock B-roll, and object storage were part of
the Python backend and are not part of the local build. Setting those variables
has no effect.

## Migrations

The API embeds the SQL files in `backend/src/migrations/sql` and applies them at
startup, recording each file in `schema_migrations`. A database created by the
Python backend is upgraded in place. For a brand-new database outside Docker,
apply `init.sql` first or start the API against it so the migrations run.
