# syntax=docker/dockerfile:1

# Build the Rust MCP server.
FROM rust:1-slim-bookworm AS builder

WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

# Minimal runtime image: no Python, no toolchain.
FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /build/target/release/rabclip-mcp /usr/local/bin/rabclip-mcp
RUN mkdir -p /app/rabclip-downloads

ENV RABCLIP_DOWNLOAD_DIR=/app/rabclip-downloads

EXPOSE 9100

HEALTHCHECK --interval=30s --timeout=5s --retries=5 --start-period=10s \
    CMD curl -fsS http://127.0.0.1:9100/health || exit 1

CMD ["rabclip-mcp"]
