# RabClip

RabClip is a local, no-API-key video clipping app. Paste a YouTube/Twitch/Kick link or upload a video, and RabClip finds strong moments and renders captioned vertical clips.

It runs with a Rust backend/worker, ffmpeg, a Next.js web UI, and an optional local Whisper model for transcription. No hosted AI API keys are required.

## What it does

- **Import video** from an upload or a remote link (YouTube/Twitch/Kick via `yt-dlp`).
- **Pick clip moments** with the local Rust engine (audio/silence + transcript-aware selection when captions are available).
- **Render vertical clips** with ffmpeg.
- **Add captions** from a local Whisper model or an existing SRT file (optional).
- **Manage work in the UI**: create tasks, track progress, preview clips, download results, and adjust settings.
- **Automate via MCP**: the bundled MCP server exposes the RabClip API to MCP-compatible clients.

## How it works

- `frontend/` — Next.js web app (tasks, previews, downloads, settings).
- `backend/` — Rust API, migrations, and DB-polling render worker.
- `rust/` — local clipping engine (selection + rendering pipeline).
- `mcp/` — Rust MCP server for the RabClip API.
- PostgreSQL stores app/task state. Rendered clips are written to `CLIPS_DIR`.

## Requirements

- Docker (recommended), or a local Rust/Node.js toolchain.
- `ffmpeg` and `ffprobe` available to the worker.
- Optional: `yt-dlp` for remote YouTube/Twitch/Kick links (uploads do not need it).
- Optional: a local Whisper model/binary if you want speech transcription.

## Windows desktop icon

RabClip includes a Windows launcher with the RabClip logo, so you can start the app from a desktop shortcut:

1. In PowerShell, run:

   ```powershell
   .\scripts\create-rabclip-shortcut.ps1
   ```

2. Double-click the new **RabClip** shortcut on your desktop. It starts the Docker stack and opens the app in your browser.

You can also run `start-windows.cmd` directly from the repository root. The icon file is `assets/rabclip.ico`.

## Quick start (Docker)

1. Copy the environment file:

   ```bash
   cp .env.example .env
   ```

2. Review `.env` (at minimum, change secrets before exposing the app to anyone else).

3. Start the stack:

   ```bash
   docker compose up -d --build
   ```

4. Open the app:

   - Frontend: http://localhost:3107
   - Backend: http://localhost:8000

The default Docker setup runs locally with `SELF_HOST=true` and no AI provider keys.

## Local development

### Frontend

```bash
cd frontend
pnpm install --frozen-lockfile
pnpm run dev
```

### Backend API (runs the worker by default)

```bash
cd backend
cargo run
```

### Standalone worker

```bash
cd backend
cargo run --bin rabclip-worker
```

### Rust clipping engine (CLI)

```bash
cd rust
cargo run --release -- --input ../video.mp4 --output ../rabclip-output
```

### MCP server

```bash
cd mcp
cargo run --release
```

For HTTP transport, set `RABCLIP_MCP_TRANSPORT=http` (see `mcp/README.md` and `.env.example`).

## Configuration

Key local-processing settings (see `.env.example` for the full list):

| Variable | Purpose |
|---|---|
| `CLIPS_DIR` | Where rendered clips are written |
| `RUN_WORKER` | Run the worker inside the API process (`true`/`false`) |
| `WORKER_POLL_SECONDS` | Idle poll interval for queued tasks |
| `RENDER_JOBS` | Concurrent clip renders per worker |
| `WHISPER_MODEL` | Optional local Whisper model (empty = no transcription) |
| `WHISPER_BIN` | Optional Whisper executable path |
| `YT_DLP` | `yt-dlp` executable for remote links |
| `TEMP_DIR` | Upload/scratch directory |
| `MAX_CLIPS` | Max clips per task |

## Notes

- Remote link downloads need network access and `yt-dlp`; uploaded files are processed locally.
- If `WHISPER_MODEL` is not set, RabClip can still generate clips using local audio/signal-based selection.
- For a separate render machine, run `rabclip-worker` with the same database and a shared `CLIPS_DIR`.

## License

See [LICENSE](./LICENSE).
