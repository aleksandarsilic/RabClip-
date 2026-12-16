# syntax=docker/dockerfile:1
# Build the Rust backend and the standalone local worker.
#
# The backend crate depends on the local Rust engine (`rabclip-core`) at
# `../rust`. That source tree is passed in as the `rust` additional build
# context (see `docker-compose.yml`), so the image can be built without a
# registry or a vendored copy of the engine.
FROM rust:1-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY --from=rust Cargo.toml /rust/Cargo.toml
COPY --from=rust src /rust/src

RUN cargo build --release --locked --bins

FROM debian:trixie-slim

# Media toolchain for renders plus `yt-dlp` for remote links. Fonts cover the
# caption fallback glyphs; `curl` backs the container health check.
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    ffmpeg \
    python3 \
    python3-pip \
    fontconfig \
    fonts-noto-core \
    fonts-noto-cjk \
    fonts-noto-color-emoji \
    && python3 -m pip install --break-system-packages --no-cache-dir -U yt-dlp \
    && fc-cache -f \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=builder /app/target/release/rabclip-backend /usr/local/bin/rabclip-backend
COPY --from=builder /app/target/release/rabclip-worker /usr/local/bin/rabclip-worker

# Language-agnostic assets the engine and future caption passes read from disk.
COPY fonts ./fonts
COPY transitions ./transitions
COPY fx_library ./fx_library
COPY migrations ./migrations

# Scratch directories for uploads and rendered clips.
RUN mkdir -p /app/uploads /app/clips /app/temp

EXPOSE 8000

CMD ["rabclip-backend"]
