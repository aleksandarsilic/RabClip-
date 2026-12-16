# Development

This guide is for contributors working on RabClip locally.

## Repository Layout

- `backend/`
  - Rust API server (`src/main.rs`, `src/api`)
  - Database repositories (`src/repositories`) and embedded migrations (`src/migrations/sql`)
  - DB-polling render worker (`src/worker.rs`, standalone binary in `src/bin/worker.rs`)
  - Local media helpers and workflow logic (`src/media`, `src/workflows`)
- `frontend/`
  - Next.js App Router app, API proxies, auth and Prisma schema
- `rust/`
  - `rabclip-core`, the local no-API-key clipping CLI
  - ffmpeg analysis, optional local Whisper/SRT captions, deterministic selection, parallel renders
- `mcp/`
  - Rust MCP server that talks to the REST API
- Root files
  - `docker-compose.yml`
  - `init.sql`
  - `.env.example`
  - `start.sh`

## Main Commands

### Full stack with Docker

```bash
docker compose up -d --build
docker compose logs -f
docker compose down
```

### Frontend

```bash
cd frontend
pnpm install --frozen-lockfile
pnpm run dev
pnpm run build
pnpm run start
pnpm run lint
pnpm run typecheck
```

### Backend

Install `ffmpeg` and `ffprobe`. The Docker image includes them, plus an optional local Whisper setup. No provider key is needed.

```bash
cd backend
cargo run
```

The API listens on `http://localhost:8000` and starts the render worker too when `RUN_WORKER=true`. Run the worker on its own machine instead:

```bash
cd backend
cargo run --bin rabclip-worker
```

Both processes need the same `DATABASE_URL`, and the worker needs access to the same clip folder (`CLIPS_DIR`) and upload folder (`TEMP_DIR`) as the API.

### Rust Engine

The local Rust engine needs `ffmpeg` and `ffprobe`. Whisper is optional.

```bash
cd rust
cargo run --release -- --input ../video.mp4 --output ../rabclip-output
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
```

See [the Rust engine guide](./rust-engine.md) for transcript, Whisper, and rendering options.

## Frontend Development Notes

Important locations:

- `frontend/src/app`
  - App pages and API routes
- `frontend/src/components`
  - Reusable UI and product components
- `frontend/src/lib`
  - Auth, API helpers, backend proxy helpers, Stripe wiring
- `frontend/prisma`
  - Prisma schema and migrations, if present in your branch
- `frontend/src/generated/prisma`
  - Generated Prisma client output

### Build behavior

The frontend build runs:

```bash
prisma generate && next build
```

`postinstall` also runs Prisma generation.

### Frontend patterns

- App Router
- Mostly client-side product pages
- Better Auth sessions
- No dedicated global state library

## Backend Development Notes

Important locations:

- `backend/src/main.rs`
  - API entry point
- `backend/src/api`
  - Axum routes and shared state (`tasks.rs`, `task_actions.rs`, `upload.rs`)
- `backend/src/repositories`
  - SQLx data access
- `backend/src/worker.rs`
  - Queued-task polling and local rendering
- `backend/src/migrations.rs`
  - Embedded `schema_migrations` runner
- `backend/src/workflows`
  - Workflow options and planning logic
- `rust/src`
  - Media analysis, selection and rendering used by the worker

### Layering guideline

When possible:

- keep HTTP concerns in `backend/src/api`
- keep orchestration in the worker or workflow modules
- keep SQL and persistence in `backend/src/repositories`
- keep media rendering in `rust/` so the CLI and web app share one engine

## Database Notes

The primary database bootstrap file is:

- `init.sql`

It defines the base tables (users, auth support tables, sources, tasks, generated clips, teams, settings and Stripe tracking). A fresh Docker volume applies it automatically. On startup the API and the standalone worker apply every file in `backend/src/migrations/sql` that is not yet recorded in `schema_migrations`.

Migration rules:

- every statement must be safe to re-run, because a fresh database runs `init.sql` first and then all migrations
- do not use `;` inside comments or function bodies
- do not use `CONCURRENTLY`
- mirror important columns in `init.sql` so new installs and upgraded installs agree

The frontend also uses Prisma for auth and admin-related access patterns.

## Common Development Workflows

### Modify clip selection behavior

Primary files:

- `rust/src/selection.rs`
- `rust/src/media.rs`
- `backend/src/workflows`

Use this area when changing:

- segment selection rules
- clip count and length heuristics
- transcript scoring
- workflow planning

### Modify rendering or subtitle behavior

Primary files:

- `rust/src/render.rs`
- `rust/src/media.rs`
- `backend/src/clip_editor.rs`
- `backend/src/caption_templates.rs`
- `backend/src/font_registry.rs`

Use this area when changing:

- subtitle layout
- font rendering
- cropping
- export presets
- clip edits after generation

### Modify task orchestration

Primary files:

- `backend/src/api/tasks.rs`
- `backend/src/api/task_actions.rs`
- `backend/src/worker.rs`

Use this area when changing:

- status transitions
- background job behavior
- cancellation and resume logic
- progress reporting

### Modify uploads, fonts, transitions, or media listings

Primary files:

- `backend/src/api/upload.rs`
- `backend/src/font_registry.rs`
- `backend/fonts/`
- `backend/transitions/`

### Modify auth or user roles

Primary files:

- `frontend/src/lib/auth.ts`
- `frontend/src/app/api/auth/[...all]/route.ts`
- `backend/src/auth.rs`
- `init.sql`

### Modify billing behavior

Primary files:

- `frontend/src/app/api/billing/*`
- `frontend/src/lib/stripe.ts`
- `backend/src/billing.rs`
- `backend/src/api/tasks.rs`

### Modify the admin dashboard

Primary files:

- `frontend/src/app/admin/page.tsx`
- `backend/src/admin_auth.rs`
- `backend/src/api/tasks.rs`

## Testing and Verification

The repository uses a multi-layer automated test setup:

- Rust `cargo test` for backend and engine unit/integration coverage
- frontend `Vitest` plus Testing Library for route handlers and client UI
- frontend `Playwright` for seeded browser smoke tests against real frontend and backend processes

Primary repo-level commands:

```bash
make test
make test-backend
make test-frontend
make test-e2e
make check
make test-rust
make test-mcp
make test-ci
```

Direct app-level commands:

```bash
cd backend && cargo test --all-targets
cd rust && cargo test --all-targets
cd mcp && cargo test --all-targets
cd frontend && pnpm install --frozen-lockfile && pnpm run test:coverage
cd frontend && pnpm run test:e2e
```

### Local Test Environment

- Start PostgreSQL and Redis locally before running integration or e2e flows.
- `docker compose up -d postgres redis` is enough for database-backed frontend test runs.
- `docker compose up -d` is the simplest full-stack option when you also want manual smoke testing.

Useful backend test env vars:

```bash
DATABASE_URL=postgresql://rabclip:rabclip_password@127.0.0.1:5432/rabclip
TEST_DATABASE_URL=postgresql://rabclip:rabclip_password@127.0.0.1:5432/rabclip
REDIS_HOST=127.0.0.1
REDIS_PORT=6379
BACKEND_AUTH_SECRET=rabclip_test_secret
BETTER_AUTH_SECRET=rabclip_better_auth_test_secret
```

### Coverage and CI

- Frontend coverage thresholds are enforced during `pnpm run test:coverage`.
- GitHub Actions runs separate backend, Rust engine, MCP, frontend, and e2e jobs with Postgres and Redis service containers.
- Playwright failures retain traces, screenshots, and videos for debugging.

### Recommended Manual Smoke Test

Automated tests cover the main seams, but manual smoke testing is still useful for high-risk media flows:

1. Start the stack.
2. Sign in.
3. Upload a short video or create a task from a YouTube URL.
4. Confirm progress updates arrive.
5. Confirm clips are generated.
6. Confirm sharing, ZIP download and preset export actions work.

## Helpful Logs

```bash
docker compose logs -f backend
docker compose logs -f frontend
docker compose logs -f postgres
docker compose logs -f redis
```

## Codebase Conventions

### Backend

- Rust 2021 edition
- `rustfmt` and `clippy -D warnings` must pass
- `snake_case` for functions, modules and database columns
- Prefer `sqlx` queries and typed structs over ad-hoc string building

### Frontend

- TypeScript and React
- 2-space indentation
- `PascalCase` components
- `camelCase` variables and functions
- Use `@/*` imports where practical

## Safe Defaults for New Work

- Keep auth-sensitive browser requests behind frontend API routes
- Keep blocking media work out of Axum request handlers
- Use the worker for long-running media processing
- Keep local rendering independent of hosted providers and API keys
- Add a `CHANGELOG.md` entry for user-visible changes

## Related Reading

- [Architecture](./architecture.md)
- [API Reference](./api-reference.md)
- [Troubleshooting](./troubleshooting.md)

### Isolated UI regression checks

Run `cd frontend && pnpm exec playwright install chromium && pnpm run test:polish`
for browser checks with mocked API responses. These cover failed caption saves,
editor navigation, narrow layouts, and generation-list updates without a database.
Run `make check` before submitting changes. Full database-backed smoke tests still
use `make test-e2e`.

### Real local processing checks

`pnpm run test:local` runs the opt-in `local-workflow.spec.ts` suite. It was
written for the earlier backend's editor surface and is not runnable against the
current Rust backend. For real processing, use the Docker stack or run the
standalone engine as described in [the Rust engine guide](./rust-engine.md), then
create a task in the app and follow it to completion.
