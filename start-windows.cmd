@echo off
setlocal enabledelayedexpansion
title RabClip

cd /d "%~dp0"
set "ICO=%~dp0assets\rabclip.ico"

echo ============================================
echo   RabClip - Video Clipping Tool
echo ============================================
echo.

if not exist ".env" (
  echo [ERROR] .env file not found.
  echo Copy .env.example to .env first.
  echo.
  pause
  exit /b 1
)

where docker >nul 2>&1
if errorlevel 1 (
  echo [ERROR] Docker is not on PATH. Install/start Docker Desktop and try again.
  echo.
  pause
  exit /b 1
)

docker info >nul 2>&1
if errorlevel 1 (
  echo [ERROR] Docker is not running. Start Docker Desktop and try again.
  echo.
  pause
  exit /b 1
)

docker compose version >nul 2>&1
if errorlevel 1 (
  where docker-compose >nul 2>&1
  if errorlevel 1 (
    echo [ERROR] Docker Compose is not available.
    echo.
    pause
    exit /b 1
  )
  set "COMPOSE=docker-compose"
) else (
  set "COMPOSE=docker compose"
)

for /f "usebackq tokens=1,* delims==" %%A in (".env") do (
  if "%%A"=="FRONTEND_PORT" set "FRONTEND_PORT=%%B"
)
if not defined FRONTEND_PORT set "FRONTEND_PORT=3107"

echo Starting RabClip...
echo ^(This may take a few minutes on the first run^)
echo.
%COMPOSE% up -d --build

echo.
echo RabClip is starting.
echo Frontend:  http://localhost:%FRONTEND_PORT%
echo Backend:   http://localhost:8000
echo.
echo Opening the app in your browser...
start "" "http://localhost:%FRONTEND_PORT%"

echo.
echo To stop RabClip: %COMPOSE% down
echo.
pause
