# RabClip Rust Engine

`rabclip-core` is a local, API-key-free clipping engine for RabClip. It reads a local video file, finds spoken sections and pauses with ffmpeg, selects short candidates with local rules, and renders vertical clips in parallel.

No hosted service, account, API key, or paid provider is contacted.

## Requirements

- Rust 1.80 or newer
- `ffmpeg` and `ffprobe` on `PATH`
- Optional: a local Whisper installation and model for word-timed captions
- Optional: an existing SRT transcript

The engine accepts local files. It does not download YouTube, Twitch, or Kick videos.

## Quick Start

From the repository root:

```bash
cd rust
cargo run --release -- --input ../video.mp4 --output ../rabclip-output
```

That writes up to five vertical clips and a `clips.json` manifest to `rabclip-output/`.

Use your own clip lengths or counts:

```bash
cargo run --release -- \
  --input video.mp4 \
  --output clips \
  --clips 3 \
  --min-seconds 20 \
  --max-seconds 45
```

Preview the choices without spending time on renders:

```bash
cargo run --release -- --input video.mp4 --output clips --dry-run
```

## Captions Without API Keys

Use an existing SRT file:

```bash
cargo run --release -- \
  --input video.mp4 \
  --output clips \
  --transcript captions.srt
```

Or point at a local Whisper model. The engine looks for `whisper-cli`, `whisper-cpp`, then `whisper` on `PATH`:

```bash
cargo run --release -- \
  --input video.mp4 \
  --output clips \
  --whisper-model models/ggml-base.en.bin
```

Choose the backend explicitly when both are installed:

```bash
cargo run --release -- \
  --input video.mp4 \
  --output clips \
  --whisper-engine cpp \
  --whisper-bin whisper-cli \
  --whisper-model models/ggml-base.en.bin
```

Without a transcript, the engine uses speech regions, silence rhythm, and clip length. With a transcript, it also rewards complete sentences, questions, and common hook words. That is deterministic and free; it is not an LLM.

## What It Produces

```text
rabclip-output/
  clips.json
  clip-01.mp4
  clip-01.srt   # when captions are available
  clip-02.mp4
  ...
```

`clips.json` records each clip's source times, score, selection reason, and any render error. It also states that no API keys are required.

## Options

| Option | Default | Meaning |
|---|---|---|
| `--input` | required | Local video file |
| `--output` | `rabclip-output` | Output directory |
| `--clips` | `5` | Maximum clips to render |
| `--min-seconds` | `15` | Minimum clip length |
| `--max-seconds` | `60` | Maximum clip length |
| `--width` | `1080` | Output width |
| `--height` | `1920` | Output height |
| `--jobs` | `4` | Parallel ffmpeg renders |
| `--transcript` | none | Existing SRT captions |
| `--whisper-model` | none | Local Whisper model path or name |
| `--whisper-bin` | auto | Explicit Whisper executable |
| `--whisper-engine` | `auto` | `auto`, `cpp`, or `python` |
| `--no-captions` | off | Do not burn captions |
| `--dry-run` | off | Select clips without rendering |

## Development

```bash
cd rust
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

The Rust engine is shared by the CLI and the web app. The Next.js frontend and the Rust API/worker in `backend/` queue tasks and render them with this engine; no Python runtime or provider key is needed.
