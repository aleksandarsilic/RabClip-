# RabClip Quick Start Guide

RabClip turns long videos into short vertical clips. The whole processing path
runs locally: no API keys, no paid transcription, and no language-model provider.

You can either run the standalone Rust engine on a file, or run the full web app
with Docker.

## Option 1: The Local Engine (No Web App)

The `rust/` directory contains the clipping engine used by the web app. It needs
Rust, `ffmpeg`, and `ffprobe`; Whisper and SRT captions are optional.

```bash
cd rust
cargo run --release -- --input ../video.mp4 --output ../rabclip-output
```

See [`rust/README.md`](rust/README.md) for clip length, source ranges, captions,
and parallel render options.

## Option 2: The Docker Web App

### Prerequisites

1. **Docker Desktop** installed and running.
2. Nothing else. The image installs `ffmpeg`, `yt-dlp`, and the Rust binaries.

### Quick Start (Single Command)

```bash
./start.sh
```

The script checks Docker, builds the images, and starts everything. The first
build takes a few minutes; later starts are fast.

### First Time Setup

Copy the environment template. The defaults already work offline.

```bash
cp .env.example .env
```

Only change these if you need to:

| Variable | Default | Description |
|----------|---------|-------------|
| `FRONTEND_PORT` | `3107` | Host port for the web app |
| `CLIPS_DIR` | `/app/clips` | Where rendered clips are written and served from |
| `RUN_WORKER` | `true` | Render inside the API process |
| `WORKER_POLL_SECONDS` | `2` | Seconds between queue polls |
| `RENDER_JOBS` | `4` | Concurrent renders per worker |
| `WHISPER_MODEL` | empty | Optional local Whisper model file; empty skips transcription |
| `WHISPER_BIN` | empty | Optional path to a Whisper executable |
| `YT_DLP` | `yt-dlp` | Downloader for YouTube/Twitch/Kick links |
| `BETTER_AUTH_SECRET` | dev secret | Session secret; change it for any shared install |
| `BACKEND_AUTH_SECRET` | dev secret | Shared secret between frontend and API; change it too |

There are no AssemblyAI, OpenAI, Google, Anthropic, OpenRouter, or Ollama keys to
set. The Rust engine picks clips from audio and speech/silence analysis, and
falls back to silence when no transcription model is configured.

### Access the Application

- **Frontend**: http://localhost:3107
- **Backend API**: http://localhost:8000
- **Health check**: http://localhost:8000/health

Existing `.env` files without `FRONTEND_PORT` keep Docker host port `3001`.
Preserve your existing port when using a production reverse proxy.

## Manual Docker Commands

```bash
# Start all services
docker compose up -d --build

# View logs
docker compose logs -f

# Stop all services
docker compose down

# Rebuild after code changes
docker compose up -d --build
```

## How Rendering Works

1. Upload a video or paste a YouTube/Twitch/Kick link.
2. The task is stored in PostgreSQL.
3. The Rust worker claims queued tasks, finds the best moments, and renders
   vertical clips with `ffmpeg`.
4. Clips are written to `CLIPS_DIR` and served by the API; the task page shows
   progress and the finished clips.

The worker runs inside the API by default. To render on another machine, set
`RUN_WORKER=false` there and run the standalone worker against the same database
and clip folder:

```bash
cd backend
cargo run --bin rabclip-worker
```

See [`docs/render-worker.md`](docs/render-worker.md) for shared storage and
cancellation behavior.

## Troubleshooting

### Services not starting?

```bash
docker info                 # Docker must be running
docker compose ps           # Check container state
docker compose logs -f      # Follow logs
```

### A remote link fails?

Remote downloads need `yt-dlp`. It is installed in the Docker image; for local
runs install it with `pip install yt-dlp` or your package manager. Uploads work
without it.

### No captions in the output?

Captions need either an existing SRT beside the source, or a local Whisper model
via `WHISPER_MODEL`. Without one, clips are still generated and rendered; they
just have no subtitles.

### Database issues?

```bash
docker compose down -v  # WARNING: deletes all data
docker compose up -d
```

The Rust API applies the embedded SQL migrations on startup.

## Architecture

RabClip runs four Docker containers:

1. **Frontend** (Next.js) — port 3107
2. **Backend** (Rust/Axum) — port 8000, with the render worker
3. **PostgreSQL** — port 5432
4. **Redis** — port 6379

All services share a Docker network and start with health checks.

## Production Notes

1. Change `BETTER_AUTH_SECRET` and `BACKEND_AUTH_SECRET` to secure random values.
2. Use strong database passwords.
3. Enable HTTPS with a reverse proxy (nginx/Caddy).
4. Keep `CLIPS_DIR`, uploads, and the database on persistent volumes.
5. Set up backups.

## Next Steps

- Read [`README.md`](README.md) for features and configuration.
- Read [`docs/development.md`](docs/development.md) for the Rust layout and tests.
- Add fonts by dropping `.ttf`/`.otf` files into `backend/fonts/`.
- Add transition clips to `backend/transitions/`.

## Getting Help

- Check logs: `docker compose logs -f`
- Report issues: create a GitHub issue with the failing step and logs (no secrets).
