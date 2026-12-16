# Local Rust Engine

The `rust/` directory contains `rabclip-core`, the local clipping engine used
by the Rust web backend. It needs no API keys, account, or paid transcription.
The API and worker call the same engine through `backend/src/worker.rs`, and
you can also run it directly as a CLI.

## How It Works

1. `ffprobe` reads the source duration.
2. `ffmpeg` detects speech and silence boundaries.
3. Existing SRT captions or a local Whisper run provide optional text.
4. Local rules score candidates by length fit, speech density, pause rhythm, complete sentences, questions, and common hook words.
5. Candidates with heavy overlap are dropped.
6. `ffmpeg` renders the selected moments as vertical clips, in parallel.
7. A `clips.json` manifest records the result and any per-clip error.

Nothing is uploaded. There is no API client and no network step.

## Requirements

- Rust 1.80 or newer
- `ffmpeg` and `ffprobe`
- Optional: `whisper-cli` (whisper.cpp), `whisper-cpp`, or `whisper` (openai-whisper) with a local model
- Optional: an SRT transcript

## Run It

```bash
cd rust
cargo run --release -- --input ../video.mp4 --output ../rabclip-output
```

Useful variations:

```bash
# Fewer, longer clips
cargo run --release -- --input video.mp4 --output clips --clips 3 --min-seconds 20 --max-seconds 45

# Captions from an existing SRT
cargo run --release -- --input video.mp4 --output clips --transcript captions.srt

# Captions from a local Whisper model
cargo run --release -- --input video.mp4 --output clips --whisper-model models/ggml-base.en.bin

# Analyse only part of the source; clip times in the manifest stay absolute
cargo run --release -- --input video.mp4 --output clips --range-start 120 --range-end 300

# Preview the selection without rendering
cargo run --release -- --input video.mp4 --output clips --dry-run
```

## Output

```text
clips/
  clips.json
  clip-01.mp4
  clip-01.srt
  clip-02.mp4
  ...
```

The manifest includes `api_keys_required: false`, the selected source range, score, rule-based reason, and any error for a clip that failed to render.

## Limitations

- Local files only; the web backend adds `yt-dlp` for YouTube, Twitch, and Kick.
- Rule-based selection is deterministic and cheaper than an LLM, but less context-aware.
- The web frame editor and hosted-only features (social publishing, agent, teams) are not ported to the Rust backend.
- Whisper is optional. Without it, captions are skipped and selection uses audio only unless an SRT is supplied.

## Development

```bash
cd rust
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```
