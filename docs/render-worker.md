# Video workers on other machines

The render worker can run as a separate `rabclip-worker` process instead of
inside the API. It polls PostgreSQL for queued tasks and renders them with the
local Rust engine; no Redis queue, API key or hosted provider is involved.

This build stores finished clips on local disk, so a worker on another machine
must be able to read the API's uploads and write to the clip folder the API
serves. The simplest deployment keeps the worker on the same host and mounts
the same directories. Remote source links can be downloaded by the worker with
`yt-dlp` without sharing an upload folder.

## Requirements

- **The same database.** The worker and the API connect to the same PostgreSQL
  database. The worker applies pending migrations before it starts, so deploy
  the API first when both are updated.
- **The same clip folder.** `CLIPS_DIR` must point at the same shared directory
  for the API and every worker. The API serves clips from that path; a worker
  writing to a different disk makes clips nobody can download.
- **The same upload folder for uploaded files.** `TEMP_DIR` holds files sent to
  `/upload` as `TEMP_DIR/uploads/<id><ext>`. A worker on another machine needs
  read access to that directory, or the task must use a remote URL instead.
- **`ffmpeg` and `ffprobe` on the worker.** Optional captions need a local
  Whisper model (`WHISPER_MODEL` or another `WHISPER_*` setting). Remote links
  need `yt-dlp`.
- **Free scratch disk.** Each worker writes source downloads and renders under
  its own `TEMP_DIR` and `CLIPS_DIR`.

## What lives where

| State | Where | Notes |
|---|---|---|
| Queued and processing tasks | PostgreSQL | Claimed with `FOR UPDATE SKIP LOCKED` |
| Generated clip rows | PostgreSQL | `generated_clips`, written by the worker |
| Uploaded source files | Shared `TEMP_DIR/uploads` | Needed only for upload-backed tasks |
| Finished clips | Shared `CLIPS_DIR/<task_id>` | Served by the API |
| Remote downloads and scratch | Each worker's `TEMP_DIR` | Safe to lose |

A task is only marked `completed` after its clip rows and files exist. If a
worker dies mid-render, the task stays `processing`; cancel it and resume it
from the task page after restarting a worker. No second worker takes over a
`processing` row automatically.

## Running a worker

Start the worker from the repository checkout or from a machine that has the
same release:

```bash
cd backend
DATABASE_URL=postgresql://user:password@db-host:5432/rabclip \
CLIPS_DIR=/shared/rabclip/clips \
TEMP_DIR=/shared/rabclip/uploads \
cargo run --release --bin rabclip-worker
```

The Docker image contains both `rabclip-backend` and `rabclip-worker`. `docker-compose.yml` runs the worker inside the API by default (`RUN_WORKER=true`); to split rendering out, set `RUN_WORKER=false` on the API service and add a second service from the same image that runs `rabclip-worker` with the same `uploads` and `clips` volumes.

### Environment

The worker reads the same configuration as the API:

- `DATABASE_URL`
- `CLIPS_DIR`
- `TEMP_DIR`
- `MAX_CLIPS`, `RENDER_JOBS`
- `WHISPER_MODEL`, `WHISPER_BIN`, `WHISPER_ENGINE`
- `YT_DLP`
- `RUN_WORKER` is ignored by the standalone binary

Keep secrets such as `DATABASE_URL` in a private environment file. Do not commit
resolved values to the repository.

## Checking it works

Workers claim one queued task at a time per process, oldest first. Queue two
tasks and watch each worker's log to see which one it rendered.

1. Upload a short video and confirm the task completes.
2. Create a task from a YouTube link and confirm the worker downloads it.
3. Cancel a processing task; the worker should stop before saving clips.
4. Resume the cancelled task; the previous clips must not be duplicated.
5. Play and download the result from the task page on the API host.

## Stopping a worker

Stop the process or container. It finishes the clip it is rendering before
exiting. A task cut off mid-render stays `processing` until it is cancelled and
resumed.
