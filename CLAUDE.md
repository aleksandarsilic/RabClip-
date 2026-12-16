# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

> **Backend status:** the Python backend has been replaced by a Rust backend
> (`backend/`). Sections below that mention FastAPI, `uv`, ARQ, `src/api/routes`,
> Python worker modules, AssemblyAI, Apify, Pexels, or provider API keys describe
> the earlier Python backend and are kept only as historical context. For the
> current stack, use `AGENTS.md`, `docs/architecture.md`, and
> `docs/configuration.md`. The frontend (Next.js), its hosted features, pricing,
> and the iOS integration are unchanged.

## Public repository: no private data

**This repository is public.** Everything written to it or about it is world-readable and cached forever: PR titles and bodies, commit messages, branch names, code comments, tests and fixtures, `CHANGELOG.md` entries, issues, and review comments. None of it may contain:

- Monitoring issue IDs or URLs (PostHog, Axiom, Sentry, or any other tool), or links into any internal dashboard.
- Task, job, user, account, Stripe, customer, subscription, invoice, or charge IDs (including `cus_`, `sub_`, `in_`, `ch_`, `pi_`, `re_` ids and UUIDs that belong to real records).
- Emails, names, usernames, IP addresses, hostnames, or server names (render workers, cloud machines, and the like).
- Internal URLs or filesystem paths that reveal private data.
- Secrets of any kind.
- Raw log excerpts, stack traces, or screenshots that contain any of the above.

How to write instead:
- Describe incidents generically: "one YouTube task failed three times", "about 20 users were affected on 17 Nov", "a render worker lost its database connection".
- Tests and fixtures use synthetic IDs and `example.com` addresses, never values copied from production.
- Before opening or updating a PR, re-read the title, body, and every commit message for the items above. Fix the commit before pushing: history on a public repo cannot be taken back.
- Investigation notes that need real IDs stay outside the repo (private chat, the operator's notes).

## Project Overview

RabClip is an open-source alternative to OpusClip — an AI-powered video clipping tool that transforms long-form content into viral short clips. Licensed under the RabClip Noncommercial Source License (v1.1: noncommercial use plus monetized use by individual creators; companies, agencies, client work and paid hosting need written permission). Keep the copies in `backend/` and `mcp/` in sync with the root `LICENSE` for packaging.

## Development Commands

### Docker (recommended)

```bash
docker compose up -d              # Start frontend, backend, PostgreSQL, Redis
docker compose up -d --build      # Rebuild after changes
docker compose logs -f backend    # Debug the API and embedded worker
docker compose down               # Stop all services
```

Services: Frontend (:3107), Backend API (:8000, with the DB-polling render worker), PostgreSQL (:5432), Redis (:6379, caching/health only). The optional `mcp`, `bgutil`, and `vector` services sit behind compose profiles.

### Backend (local)

Rust (Axum + sqlx). Needs `cargo`, running PostgreSQL and Redis, plus `ffmpeg`/`ffprobe`.

```bash
cd backend
cargo run                          # API; runs the worker when RUN_WORKER=true
cargo run --bin rabclip-worker    # standalone render worker
```

### Frontend (local)

```bash
cd frontend
pnpm install --frozen-lockfile
pnpm run dev          # Dev server with Turbopack
pnpm run build        # Prisma generate + Next.js build
pnpm run lint
```

### Tests

```bash
cd backend && cargo test --all-targets          # API, repositories, worker (needs Postgres)
cd backend && cargo clippy --all-targets -- -D warnings
cd rust && cargo test --all-targets             # local engine
cd mcp && cargo test --all-targets
cd frontend && pnpm run test                    # vitest; pnpm run lint && pnpm run typecheck
```

## Architecture

### System Overview

```
User → Frontend (Next.js) ── signed headers ──→ Backend API (Rust/Axum)
                                                     ↓
                                              PostgreSQL (queue + state)
                                                     ↓
                                     DB-polling worker (in the API by default)
                                                     ↓
                                     Rust engine (ffmpeg) → CLIPS_DIR
```

Task creation returns immediately. Video processing happens asynchronously in the worker, which claims queued rows with `FOR UPDATE SKIP LOCKED`. The frontend uses SSE for real-time progress.

### Backend: Rust layout

```
src/api/            → HTTP handlers (tasks, task_actions, upload, catalog, mod)
src/repositories/   → typed SQL (tasks, clips, sources, users, auth, exports)
src/worker.rs       → DB-polling render loop; src/bin/worker.rs is the standalone binary
src/migrations/     → embedded SQL applied at startup (schema_migrations)
src/media/, src/workflows/ → local helpers and the highlights workflow
```

**Key patterns:**
- All DB access goes through repositories built on `sqlx` typed queries.
- Rendering shells out to `ffmpeg`/`ffprobe` through the shared `rust/` engine.
- Progress is stored on the task row and streamed over SSE; there is no Redis queue.
- Task status flow: `queued → processing → completed/error/cancelled`.
- A worker on another machine needs the same `DATABASE_URL` and `CLIPS_DIR`; state lives in PostgreSQL and on the shared clip folder, not `TEMP_DIR`.

### Video Processing Pipeline

1. **Input** → uploaded file under `TEMP_DIR`, or a remote link downloaded with `yt-dlp`
2. **Analysis** → `ffprobe` metadata plus audio energy/silence; optional local Whisper word timestamps
3. **Selection** → scored candidates trimmed to the requested length; source ranges are analysed and times shifted back to absolute source time
4. **Clip Generation** → ffmpeg renders vertical crops with optional burned-in captions under `CLIPS_DIR`
5. **Storage** → `generated_clips` rows (file path, `MM:SS` start/end, text, scores) in PostgreSQL

### Frontend Architecture

- **Next.js 15** with App Router, React 19, TailwindCSS v4
- **ShadCN UI** (New York style, stone base color, Radix primitives)
- **Better Auth** with Prisma adapter for email/password auth
- **No global state library** — React hooks only (`useState`, `useEffect`, `useSession`)
- All pages use `"use client"` — SSR is minimal
- Prisma client generated to `frontend/src/generated/prisma/` (custom output path)
- Build: `prisma generate && next build` (Prisma generate runs on both build and postinstall)

**Auth flow:** Frontend calls Better Auth → session cookie → passes `user_id` header to backend API

### Database

PostgreSQL 15. Schema in `init.sql`. Mixed naming conventions:
- `tasks`, `sources`, `generated_clips` → snake_case
- `session`, `account`, `verification`, `users` → camelCase (Better Auth)
- UUIDs stored as VARCHAR(36)
- Auto-update triggers on `updated_at`/`updatedAt` columns

## Key Backend Files

| File | Purpose |
|------|---------|
| `src/main.rs` | Startup, embedded migrations, optional embedded worker |
| `src/bin/worker.rs` | Standalone `rabclip-worker` binary |
| `src/api/mod.rs` | Axum router and shared state |
| `src/api/tasks.rs` | Task create/list/read, clips, files, share, SSE progress |
| `src/api/task_actions.rs` | Source check, shared pages, ZIP, cancel/resume/unlock, settings, exports |
| `src/api/upload.rs` | `/upload` and `/upload/authorize` (local storage) |
| `src/api/catalog.rs` | Fonts, caption templates, feature flags, B-roll status |
| `src/api/admin_auth.rs`, `src/auth.rs` | Signed-header/API-key auth and admin checks |
| `src/worker.rs` | DB-polling queue claim, engine invocation, clip persistence |
| `src/repositories/` | `sqlx` access to tasks, clips, sources, users, exports |
| `src/migrations/` + `src/migrations/sql/` | Embedded schema migrations |
| `src/runtime_settings.rs` | AES-GCM encrypted admin runtime settings |
| `src/clip_editor.rs` | Export preset ffmpeg command building |
| `src/workflows/` | Workflow contracts and the local highlights workflow |
| `../rust/src/pipeline.rs` | Shared no-API-key clip engine used by the worker and CLI |

## API Endpoints (implemented in `backend/src/api/`)

**Task lifecycle:**
- `POST /tasks/` — Create task from an upload or remote link; stores settings in `tasks.source_metadata`
- `POST /tasks/source-check` — Probe a pasted link (needs `yt-dlp`); 422 `SOURCE_IS_LIVE`/`VIDEO_DURATION_UNAVAILABLE`/`SOURCE_UNAVAILABLE`
- `GET /tasks/workflows` — What the local build can make (highlights only for now)
- `GET /feature-flags` — Feature flags evaluated for the caller and platform
- `GET /tasks/` — List user tasks with `limit`/`offset`
- `GET /tasks/{id}` — Get task with clips
- `GET /tasks/{id}/progress` — SSE real-time progress stream
- `POST /tasks/{id}/cancel` — Cancel processing
- `POST /tasks/{id}/resume` — Requeue a cancelled/errored task
- `DELETE /tasks/{id}` — Delete task
- `POST /tasks/{id}/settings` — Update styling settings (does not re-render existing clips)

**Clips and sharing:**
- `GET /tasks/{id}/clips` — List clips
- `GET /tasks/{id}/clips/{clip_id}/file` — Stream a clip file
- `POST /tasks/{id}/clips/{clip_id}/exports` — Async export preset job; poll `GET .../exports/{export_id}`
- `GET /tasks/{id}/clips/zip/preflight`, `GET /tasks/{id}/clips/zip` — ZIP preflight and download (served locally)
- `GET /shared/tasks/{token}` and shared clip file — Read-only share pages
- `POST /tasks/{id}/unlock` — Unlock a preview task

**Media and catalogs:**
- `GET /fonts`, `GET|DELETE /fonts/{font_name}`, `POST /fonts/upload`
- `GET /caption-templates?include=fx`, `GET /feature-flags`, `GET /broll/status`
- `POST /upload`, `POST /upload/authorize` — Local upload flow
- `GET /tasks/{id}/clips/{clip_id}/file` — Serve generated clips

The frame editor (trim/split/merge/captions), dynamic edits, live sessions, social
publishing, feedback, teams, affiliates, and hosted billing routes are not
implemented by the Rust backend yet. The frontend may still render their screens.

**API keys (programmatic access):**
- `GET /api-keys/` — List the user's API keys (metadata only)
- `POST /api-keys/` — Create a key (plaintext `sk_...` returned exactly once)
- `DELETE /api-keys/{key_id}` — Revoke a key

API keys authenticate `/tasks/*`, `/fonts` and `/upload` directly via
`Authorization: Bearer sk_...` or `x-api-key`. Resolution lives in
`backend/src/auth.rs` (API key → DB lookup, else the frontend's HMAC-signed
session headers). Only the SHA-256 hash is stored (`api_keys` table). The
frontend manages keys at `/settings/api-keys`.

## Plans & billing

Hosted plans are **Pro** ($9.99/mo, $99.90/yr) and **Creator** ($24.99/mo, $249.90/yr).
Creator's internal plan id is still `scale` (DB `users.plan`, Stripe metadata,
RevenueCat `...scale.monthly/annual` product IDs); only the display name changed.

- **Metered in minutes of source video** per month (`PRO_/SCALE_PLAN_MINUTE_LIMIT`,
  600/1500). `tasks.source_duration_seconds` is recorded at task creation (YouTube
  preflight, ffprobe for uploads) and `BillingService` sums started minutes.
  Yearly subscriptions still reset monthly (`_usage_window`).
- **Per-video length:** Pro 120 min, Creator/Team 180 min, for every source (YouTube, Twitch,
  Kick, uploads) via `max_youtube_video_duration_for_plan` (`PRO_/SCALE_/TEAM_YOUTUBE_MAX_VIDEO_DURATION`;
  the names predate uploads following them). No active plan or self-hosting: `MAX_VIDEO_DURATION` (90 min).
- **Resolution:** Pro gets 720p via a final `cap_video_short_side` pass on generated
  clips and editor renders; Creator gets 1080p. Pro subscribers from before the
  change have `users.legacy_hd` (backfilled once) and keep 1080p until they cancel.
  Admins can grant or remove it per user in the `/admin` Users panel (searchable by
  email/name; `PATCH /api/admin/users/{id}/legacy-hd`).
  720p plans also *download* remote links at 720p (`reduced_media_limits` → a
  yt-dlp height cap), and their `processing_cache` key gets a `|q720` suffix so a 1080p
  request never reuses a 720p source. Full-quality keys are unchanged. The durable
  `youtube-cache/<video_id>` full file records its height (`full_height`, one file per
  height) and is reused only at or above the requested cap; sections always use the global cap.
- **Scheduling** social posts requires Creator (`can_schedule_posts`); publishing
  immediately works on Pro.
- **Annual** checkout: `interval: "year"` uses `STRIPE_PRO_/SCALE_ANNUAL_PRICE_ID`.
- **Stripe prices (2026-10):** new subscribers get new prices (lookup keys `pro_monthly_2026_10`,
  `pro_yearly_2026_10`, `creator_monthly_2026_10`, `creator_yearly_2026_10`). The earlier Pro price stays
  for existing subscribers via `STRIPE_PRO_LEGACY_PRICE_IDS`; the webhook maps it to Pro and sets
  `legacy_hd`, so dropping it from that list would downgrade those subscribers on their next renewal.

## Creator (affiliate) program

Creators apply at `/settings/creator-program` (public pitch page: `/affiliate`).
Admins approve/decline/revoke in the `/admin` "Creator Program" panel. Logic
lives in `frontend/src/server/affiliates.ts`; applications are the `affiliates`
table (one per user, `slug` cleared on decline).

- **Approve** creates Stripe promotion code `SLUG` on the shared coupon
  `STRIPE_CREATOR_COUPON_ID` (default `creator-20-3mo`, 20% off for 3 months) and
  grants Pro with `subscription_provider = "affiliate"` (Stripe/Apple webhooks
  never clobber it with a non-paid state).
- **Checkout** applies the coupon from a typed/remembered code (`body.code`) or the
  signup `user_acquisition.ref`. The browser remembers validated `?ref=` codes
  (`lib/creator-code.ts`).
- **Emails** go through the backend `POST /account/affiliate-email` (SES): new
  applications to every `is_admin` user, decisions to the applicant.
- **iOS:** creators' free Pro reaches the app through the billing summary
  (`subscription_provider: "affiliate"`). The audience discount on iPhone is an
  App Store offer code: custom codes on the Pro subscription's "Creator offer"
  (20% off for 3 months), added by hand in App Store Connect; admins then mark
  "App Store code added" and the creator page shows `appStoreRedeemUrl(code)`.
  The app's paywall opens Apple's redeem sheet ("Have a creator code?").
- **Commission:** only for creators living in a Stripe payout country (US, UK, CA, CH, EEA; asked on the
  application, `affiliates.country`, `ZZ` = elsewhere: they keep free Pro and their code). 30% of what a referred customer pays on the web (after discount, without tax) for
  their first 12 months, held 30 days (`lib/creator-commission.ts`). Checkout stores `creator_code` on
  the subscription; `invoice.paid` writes `affiliate_commissions` rows, `charge.refunded` and disputes
  write negative ones, all idempotent by Stripe ID (`server/affiliate-commissions.ts`). Creators connect
  a Stripe Connect Express account on the US account (the checkout account) from their creator page,
  commission is kept in USD and one 12-month window per customer; admins pay everyone once a month from
  `/admin` (`server/affiliate-payouts.ts`, one Transfer per creator, payout ID as idempotency key and
  transfer group). Setup and operations: `docs/creator-program.md`.

## Pull requests

Every PR with a visible change includes a screenshot of the feature, and a short video (inline GIF, plus the
`.mp4` link when needed) whenever the change can be recorded. Capture it from the running app with demo data,
push the media to an orphan `pr-assets/<branch-name>` branch, and embed it via `raw.githubusercontent.com`.
Backend-only PRs say there is nothing visual. Full rules: "Screenshots and video in PRs" in `AGENTS.md`.

## Feature tours

When a change gives existing users something new to find, add a tour: an entry in
`frontend/src/lib/feature-tours.ts`, `data-tour` on its target, and text in
`frontend/messages/*/tours.json`. Explain the feature, don't just point at it. Rules and steps: `docs/feature-tours.md`.

## Environment Variables

The local build needs no provider keys. Runtime config lives in the repository-root
`.env` (Docker) or `backend/.env` (local `cargo run`). See `backend/src/config.rs`
for the authoritative list and `docs/configuration.md` for descriptions.

```bash
DATABASE_URL=postgresql://localhost:5432/rabclip  # postgresql+asyncpg:// is normalized
REDIS_HOST=localhost                 # Caching and /health/redis only, not the queue
REDIS_PORT=6379
TEMP_DIR=/app/uploads                # Uploads, archives, export scratch
CLIPS_DIR=/app/clips                 # Rendered clips served by the API
RUN_WORKER=true                      # Run the DB-polling worker inside the API
WORKER_POLL_SECONDS=2
RENDER_JOBS=4
MAX_CLIPS=5
WHISPER_MODEL=                       # Optional local Whisper model; empty skips transcription
WHISPER_BIN=                         # Optional Whisper executable
YT_DLP=yt-dlp                        # Remote-link downloader; uploads do not need it
BETTER_AUTH_SECRET=...               # Frontend auth secret
BACKEND_AUTH_SECRET=...              # Shared HMAC secret for signed backend requests
APP_SETTINGS_ENCRYPTION_KEY=         # Encrypts admin runtime settings
SELF_HOST=true                       # Disables hosted billing/plan limits
WORKFLOWS_ACCESS=all                 # all | admins | off
```

Provider variables from the Python backend (AssemblyAI, Soniox, OpenAI, Google,
Anthropic, OpenRouter, Ollama, Apify, Pexels, S3, `MEDIA_*`) are no longer read.

## Feature flags

`feature_flags` table (key, `web_enabled`, `ios_enabled`, `admins_bypass`, description, `updated_by`):
switch a feature per platform without a deploy, in the `/admin` "Feature Flags" panel
(`/api/admin/feature-flags/[key]`, written with Prisma). `backend/src/feature_flags.rs` reads them with a
short in-process cache; a missing row or unreadable table falls back to the defaults (off, admins bypass).

> The `social`, `dynamic_edits`, and `live_clipping` gates below still drive the
> frontend, but the Rust backend does not serve those feature routes yet.

- **Platform:** `x-rabclip-client: ios` from the iOS app (`AuthInterceptor`), forwarded by the web proxies
  (`backendTraceHeaders` in `server/backend-api.ts`); anything else, API keys and MCP included, is web.
- **On** = the platform column, or the caller is an admin and `admins_bypass` is set.
- `GET /feature-flags` (proxied at `/api/feature-flags`) returns the evaluated booleans for the caller.
- **`workflows`:** seeded off on web and iOS (admins bypass) until the iOS build with workflows is approved.
  It sits on top of `WORKFLOWS_ACCESS`: both must allow. Off hides workflows in `GET /tasks/workflows` for that
  platform and makes create/resume with a workflow 403 `WORKFLOW_NOT_AVAILABLE` before any charge.
- **`tiktok_publishing`:** seeded off on web and iOS, no admin bypass, until TikTok audits the app's Direct Post
  access (unaudited, TikTok rejects posts from public accounts). Off, `/social/providers` reports TikTok `configured: false,
  paused: true` (the web shows a short notice; iOS hides it) and connect/options/publish/retry return 503. Self-hosters
  with their own audited TikTok app turn it on in /admin.
- **`instagram_publishing`:** seeded off on web and iOS (admins bypass) until Meta App Review approves Instagram Reels
  publishing. Off, `/social/providers` reports Instagram `configured: false` (Coming soon on web; hidden on iOS) and
  connect/options/publish/retry return 503 for non-admins, while admins can connect and publish test Reels.
- **`dynamic_edits`:** seeded off on web and iOS (admins bypass). Off, requests that turn effects on (active
  `edit_style` or an FX caption template) get 403 `DYNAMIC_EDITS_NOT_AVAILABLE` before any charge; stored FX clips keep working.
- **`live_clipping`:** seeded off on web and iOS (admins bypass); on for both in production since 2026-12-01, after the YouTube DVR canary. Gates live links
  on `POST /tasks/` (off: refused as before) and the session cron. The plan gate is `can_clip_live` (Creator/Team,
  self-host) in the billing summary. Pricing lists it with `NEXT_PUBLIC_LIVE_CLIPPING=on` (the Docker build default).
- Adding a flag: seed it in a migration (and `init.sql`), add its default to the compiled defaults, and check it with
  the helper in `backend/src/feature_flags.rs`.

## Common Workflows

### Adding fonts

Drop `.ttf`/`.otf` files into `backend/fonts/`; they appear through `GET /fonts`. User uploads go to `backend/fonts/users` via the Docker bind mount. Transition clips belong in `backend/transitions/`, but the Rust backend does not serve a transitions endpoint yet.

### Changing clip selection

Clip selection lives in `rust/src/selection.rs` (scoring and trimming) and `rust/src/pipeline.rs` (analysis and render orchestration). The backend worker maps task settings to engine options in `backend/src/worker.rs`; keep deterministic behaviour there rather than adding a model call.

### Adding a task setting

1. Accept it on task create in `backend/src/api/tasks.rs` and store it in `tasks.source_metadata`.
2. Read it in `backend/src/worker.rs` and map it to `rabclip_core::cli::Options`.
3. Mirror the field in `frontend/src/lib` types and the task create payload.

### Video processing constraints

- Output: 9:16 vertical, H.264/AAC, even pixel dimensions
- Clip `start_time`/`end_time` are stored as `MM:SS`
- Source ranges are analysed in-range and candidate times shifted back to absolute source time
- Captions are burned only when transcript text exists (SRT or local Whisper)
- Optional caption styling is applied at render time; changing settings does not re-render existing clips

### Legacy editor and hosted features

The frame editor, dynamic edits, B-roll, live clipping, social publishing,
creator agent, onboarding experiment, teams, affiliates, and hosted feedback were
implemented in the Python backend and are not ported. Their frontend screens and
docs remain for reference; do not assume their backend routes exist.

## Observability

Errors and analytics go to self-hosted PostHog (`https://ph.rabclip.com`, project "RabClip", id `1`;
history before 2026-11-24 is in EU cloud project `314504`); logs go to
Axiom (dataset `rabclip-prod`). Everything is off unless tokens are set. Details in
`docs/observability.md`.

- **Backend/worker:** the Rust API emits structured `tracing` logs with the request
  trace id; it does not send PostHog events yet. The Python `observability.py` and
  its backend event list are gone.
- **Web:** `posthog-js` in `instrumentation-client.ts` (analytics, replay, exceptions) via the
  `/ingest` rewrite; `instrumentation.ts` reports server errors. `lib/trace-fetch.ts` tags
  every `/api/*` call with `x-trace-id`, which the proxies forward to the backend.
- **Correlation:** an exception's `trace_id` property matches `trace_id` in Axiom logs
  (worker jobs: `task-<id>`); the PostHog distinct id is the Better Auth user id everywhere.
- **Logs:** the `vector` service (`observability/vector.yaml`, compose profile `axiom`)
  ships `rabclip-*` container logs and the host nginx's RabClip logs.

## iOS App

A native iOS app ships on the App Store
(https://apps.apple.com/us/app/rabclip/id6784760040, app id `6784760040`). Its
source lives outside this repo. It talks to the hosted API and bills through
RevenueCat, which is what `frontend/src/app/api/billing/revenuecat-webhook/`
serves; App Store subscribers are blocked from Stripe checkout/portal by the
"managed through the App Store" guard in the billing routes. The www references
the app via `APP_STORE_ID`/`APP_STORE_URL` in `frontend/src/lib/site.ts`
(Smart App Banner meta, JSON-LD `MobileApplication`, hero badge, footer link).

## YouTube Downloads

Remote links are downloaded by the worker with `yt-dlp` (`YT_DLP`, default
`yt-dlp`). There is no Apify or proxy-provider path in the Rust build. If
`yt-dlp` is missing, old, or blocked, the task fails with a clear error and
uploads are unaffected. See `docs/troubleshooting.md` for the common failures.

## MCP Server

`mcp/` is a standalone Rust [MCP](https://modelcontextprotocol.io) server
(`rabclip-mcp`, stdio by default; HTTP with `RABCLIP_MCP_TRANSPORT=http`) that
exposes RabClip to MCP clients (Claude Desktop/Code, Cursor, …). It is a thin
client over the REST API.

- **Default target:** the hosted API `https://api.rabclip.com`. Override with
  `RABCLIP_API_URL` for self-hosting (e.g. `http://localhost:8000`).
- **Auth:** a per-user API key in `RABCLIP_API_KEY` (see API keys above).
  Self-hosters may instead use `RABCLIP_USER_ID` (+ `RABCLIP_AUTH_SECRET` when
  signing is enforced).
- **Tools:** create/list/get/wait/cancel/resume/delete tasks, list workflows,
  list/download/export clips, and public discovery (templates, fonts).
- Run with `cd mcp && cargo run --release`. Details in `mcp/README.md`.
