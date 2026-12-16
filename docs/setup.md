# Setup

This guide covers the Docker setup, local development, and the checks to run
after first boot. Everything runs locally with no API keys: the Rust backend and
the bundled engine handle uploads, clip selection, and rendering.

## Requirements

### Required software

- Docker Desktop or Docker Engine with Compose support, or
- Rust stable plus `ffmpeg`/`ffprobe` for local development
- Node.js and pnpm for the frontend
- PostgreSQL and Redis for local development outside Docker

Nothing else is required to generate clips. Whisper and `yt-dlp` are optional:
Whisper adds captions, and `yt-dlp` downloads remote YouTube/Twitch/Kick links.

## Recommended Setup: Docker

Docker starts the frontend, Rust API with its embedded render worker,
PostgreSQL, and Redis with the expected wiring.

### 1. Clone the repository

```bash
git clone <your-repo-url>
cd rabclip
```

### 2. Create a local environment file

```bash
cp .env.example .env
```

The defaults work offline. Before sharing an install, change at least:

```env
BETTER_AUTH_SECRET=replace_this_for_real_use
BACKEND_AUTH_SECRET=replace_this_for_real_use
```

### 3. Start the stack

```bash
./start.sh
```

Manual equivalent:

```bash
docker compose up -d --build
```

### 4. Wait for services to become healthy

```bash
docker compose logs -f
docker compose ps
```

You should see these services:

- `rabclip-frontend`
- `rabclip-backend` (API plus the embedded render worker)
- `rabclip-postgres`
- `rabclip-redis`
- `rabclip-mcp` (optional MCP server, if started)

### 5. Open the application

- Frontend: `http://localhost:3107`
- Backend API: `http://localhost:8000`
- Health check: `http://localhost:8000/health`

The template sets `FRONTEND_PORT=3107`. Existing `.env` files without this
setting retain the legacy Docker host port `3001`; use `http://localhost:3001`
or add `FRONTEND_PORT=3107` and recreate the frontend. The container always
listens on `3107`.

For production, preserve the port your reverse proxy uses. Keep
`NEXT_PUBLIC_APP_URL`, `BETTER_AUTH_URL`, and `CORS_ORIGINS` set to your public
HTTPS origin. Changing `NEXT_PUBLIC_*` values for a production image requires
rebuilding the frontend.

## What Docker Starts

### Backend and worker

`rabclip-backend` is the Rust API (Axum + sqlx). Unless `RUN_WORKER=false`, it
also runs the database-polling render worker:

- Claims queued tasks from PostgreSQL.
- Downloads or copies the source, analyses it inside the Rust engine, and
  renders clips with `ffmpeg`.
- Writes clips under `CLIPS_DIR` and records them in `generated_clips`.
- Publishes progress over the task progress SSE endpoint.

To render on another machine, set `RUN_WORKER=false` there and run
`cargo run --bin rabclip-worker` with the same `DATABASE_URL` and `CLIPS_DIR`.
See [Render worker](./render-worker.md).

### CPU-only Docker builds (including Apple Silicon)

Backend images default to `linux/amd64` (`BACKEND_PLATFORM`). On Apple Silicon,
Docker runs that image under emulation; native `linux/arm64` is supported with
`BACKEND_PLATFORM=linux/arm64`. Remote-link metadata can be slower under
emulation because `yt-dlp` starts more slowly.

### Services

- `frontend`
  - Next.js application on port `3107`
  - Proxies authenticated requests to the backend
- `backend`
  - Rust API on port `8000`, plus the embedded worker
  - Provides task, upload, sharing, clip export, catalog, and settings routes
- `postgres`
  - Stores users, sessions, tasks, sources, clips, and auth state
  - The Rust API applies the embedded SQL migrations on startup
- `redis`
  - Used for caching and health checks; it is not the task queue
- `mcp` (optional)
  - Rust MCP server exposing the REST API to MCP clients

## First-Run Checklist

After the stack is up:

1. Load the homepage at `http://localhost:3107`.
2. Create an account or sign in.
3. Submit a YouTube, Twitch, or Kick URL, or upload a video file.
4. Open the task page and confirm progress updates appear.
5. Wait for clip generation to finish.
6. Open the clips list and verify playback and download work.
7. Try a share link and a ZIP download from the task page.

## Local Development Without Docker

You still need PostgreSQL and Redis running somewhere. Apply `init.sql` to a
fresh database once; the Rust API then runs its own migrations on startup.

### Backend

```bash
cd backend
cargo run
```

The API listens on `0.0.0.0:8000` and runs the worker when `RUN_WORKER=true`.
To run the worker separately:

```bash
cd backend
cargo run --bin rabclip-worker
```

### Frontend

```bash
cd frontend
pnpm install --frozen-lockfile
pnpm run dev
```

### Required local dependencies

- Rust stable (edition 2021)
- Node.js compatible with Next.js
- PostgreSQL
- Redis
- `ffmpeg` and `ffprobe` on `PATH`
- Optional: `yt-dlp` for remote links, Whisper for captions

## Data and Volumes

With Docker, RabClip stores persistent data in named volumes:

- `postgres_data`
- `redis_data`
- `uploads`
- `clips`

The backend also mounts these local directories:

- `backend/fonts`
- `backend/transitions`
- `backend/fx_library`

## Hosted Mode Versus Self-Hosted Mode

RabClip defaults to self-host mode:

```env
SELF_HOST=true
```

When `SELF_HOST=false`, monetization and hosted billing routes become active.
That mode requires additional Stripe and auth configuration. The local clipping
pipeline is the same in both modes.

## Production Setup Notes

For anything beyond local experimentation:

- Change `BETTER_AUTH_SECRET` and `BACKEND_AUTH_SECRET`
- Put the app behind HTTPS
- Set `NEXT_PUBLIC_APP_URL` to your deployed frontend origin
- Use persistent storage and backups for PostgreSQL
- Keep `CLIPS_DIR` and uploads on persistent storage
- Verify all callback URLs and origins match your deployed domain
- For hosted billing, create and verify the Stripe prices before deploy

## Useful Commands

```bash
docker compose up -d --build     # start or rebuild
docker compose logs -f           # stream logs
docker compose logs -f backend   # backend only
docker compose down              # stop
docker compose down -v           # reset containers and volumes (deletes data)
```

## Next Steps

- Review [Configuration](./configuration.md) before changing defaults
- Review [App Guide](./app-guide.md) to understand the UI and workflows
- Review [Troubleshooting](./troubleshooting.md) if tasks do not process correctly
