#!/bin/bash

# RabClip - Quick Start Script
# Starts the web app, Rust API, local render worker and the databases with Docker.
# No API keys are needed: clips are rendered on this machine by the Rust engine.

set -e  # Exit on error

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
NC='\033[0m' # No Color

echo "============================================"
echo "  RabClip - Video Clipping Tool"
echo "============================================"
echo ""

# Check if .env file exists
if [ ! -f .env ]; then
    echo -e "${RED}Error: .env file not found!${NC}"
    echo ""
    echo "Create one from the template:"
    echo "  1. cp .env.example .env"
    echo "  2. Optionally edit .env (ports, secrets, WHISPER_MODEL)"
    echo ""
    echo "The defaults work offline: the Rust API renders uploaded videos with"
    echo "the bundled engine, and no provider keys are required."
    echo ""
    exit 1
fi

source .env

# Match Compose's host port, including its legacy deployment fallback.
FRONTEND_LOCAL_URL="http://localhost:${FRONTEND_PORT:-3001}"

# Optional local Whisper model. Without it, clips are chosen from audio and
# silence analysis and captions are skipped. Nothing is downloaded here.
if [ -n "${WHISPER_MODEL:-}" ]; then
    if [ ! -f "${WHISPER_MODEL}" ]; then
        echo -e "${YELLOW}Note: WHISPER_MODEL points to '${WHISPER_MODEL}', which is not a file on this machine.${NC}"
        echo "Transcription inside the container needs a model mounted at that path."
        echo ""
    fi
else
    echo "No WHISPER_MODEL set: generating clips without transcription (no download, no key)."
    echo ""
fi

if [ -n "${YT_DLP:-}" ] && ! command -v "${YT_DLP}" &> /dev/null; then
    echo -e "${YELLOW}Note: YT_DLP='${YT_DLP}' is not on PATH.${NC}"
    echo "Remote YouTube/Twitch/Kick links need yt-dlp; uploads work without it."
    echo ""
fi

# Check if Docker is running
if ! docker info > /dev/null 2>&1; then
    echo -e "${RED}Error: Docker is not running!${NC}"
    echo "Please start Docker Desktop and try again."
    echo ""
    exit 1
fi

# Check if docker-compose is available
if ! command -v docker-compose &> /dev/null && ! docker compose version &> /dev/null; then
    echo -e "${RED}Error: docker-compose is not installed!${NC}"
    echo "Please install Docker Compose and try again."
    echo ""
    exit 1
fi

# Determine which docker compose command to use
if docker compose version &> /dev/null; then
    DOCKER_COMPOSE="docker compose"
else
    DOCKER_COMPOSE="docker-compose"
fi

echo -e "${GREEN}Starting RabClip...${NC}"
echo ""

# Build and start containers
echo "Building and starting Docker containers..."
echo "(This may take a few minutes on the first run)"
echo ""

$DOCKER_COMPOSE up -d --build

echo ""
echo -e "${GREEN}RabClip is starting up!${NC}"
echo ""
echo "Services will be available at:"
echo "  - Frontend:  $FRONTEND_LOCAL_URL"
echo "  - Backend:   http://localhost:8000"
echo "  - Health:    http://localhost:8000/health"
echo ""
echo "To view logs, run:"
echo "  $DOCKER_COMPOSE logs -f"
echo ""
echo "To stop all services, run:"
echo "  $DOCKER_COMPOSE down"
echo ""
echo "Waiting for services to be healthy..."

# Wait for services to be healthy
sleep 5

# Check if services are running
if $DOCKER_COMPOSE ps | grep -q "Up"; then
    echo -e "${GREEN}Services are starting successfully!${NC}"
    echo ""
    echo "You can now:"
    echo "  1. Open $FRONTEND_LOCAL_URL in your browser"
    echo "  2. View logs: $DOCKER_COMPOSE logs -f"
    echo "  3. Stop services: $DOCKER_COMPOSE down"
else
    echo -e "${YELLOW}Services are starting... Check logs if you encounter issues:${NC}"
    echo "  $DOCKER_COMPOSE logs -f"
fi

echo ""
echo "============================================"
