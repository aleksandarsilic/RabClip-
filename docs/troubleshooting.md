# Troubleshooting

This guide collects the most common operational issues with RabClip and how to diagnose them.

## Start Here

When the app is misbehaving, check these first:

```bash
docker compose ps
docker compose logs -f
docker compose logs -f backend
```

Also verify:

- `http://localhost:3107` loads
- `http://localhost:8000/health` responds
- `http://localhost:8000/health/db` confirms the API can reach PostgreSQL

### Browser cannot connect to the frontend

Check the published host port with `docker compose port frontend 3107`.
The self-hosting template uses `3107`; older `.env` files without
`FRONTEND_PORT` retain port `3001`. Open the reported port, rather than `3000`.
`Running` means the container has started; check its health and frontend logs
if the correct URL still fails.

## Login Says Invalid Origin

Use the exact browser origin for `NEXT_PUBLIC_APP_URL` and `BETTER_AUTH_URL`,
including its scheme and port. `localhost` and `127.0.0.1` are different origins.
The frontend accepts local self-hosted origins on ports 3107 and legacy 3001.
For another hostname or port, set a comma-separated
`BETTER_AUTH_TRUSTED_ORIGINS` list of explicit HTTP(S) origins. It does not
support wildcards. Restart the frontend after changing auth settings; rebuild
production images after changing `NEXT_PUBLIC_*` values. Configure
`CORS_ORIGINS` separately for direct browser uploads to the backend.

Keep production's public HTTPS URLs and proxy port. Do not disable origin or
CSRF checks to make login work. If the error persists, share the browser URL,
commit, build target, and auth error from `docker compose logs frontend`.

## Sign-Up Fails With "Failed to create account"

A red "Failed to create account" (or "could not finish this") with no other detail is a
server error, not a wrong origin: a bad origin shows `Invalid origin`. The usual cause is
a database that is older than the app, for example a missing `users.stripe_account_id`
column. `init.sql` only runs when the database volume is first created, so an install
started before a column or table was added never gets it. The frontend log names the
cause (`P2022`, "column ... does not exist") and, at startup, lists what is missing:

```bash
docker compose logs frontend | grep -i -E "RabClip\]|P2022"
```

Bring the database up to date. The script is idempotent and changes no existing data:

```bash
docker compose exec -T postgres psql -U rabclip -d rabclip < scripts/selfhost-schema-repair.sql
```

Then try again; no restart is needed. Do not run `prisma db push` against this
database: the backend owns tables Prisma does not know about, and `db push`
drops them. `prisma migrate deploy` is only used on databases Prisma created
(the CI and e2e test setup), not on an `init.sql`-managed self-host install.

## Services Fail to Start

### Symptom

One or more containers never become healthy.

### Checks

```bash
docker compose ps
docker compose logs -f backend
docker compose logs -f frontend
docker compose logs -f postgres
docker compose logs -f redis
```

### Common causes

- Docker Desktop is not running
- `.env` is missing or incomplete
- PostgreSQL or Redis failed health checks
- frontend build-time variables are invalid
- backend startup is failing because a required key or URL is malformed

### Fixes

- Confirm Docker is running with `docker info`
- Rebuild after config changes:

```bash
docker compose up -d --build
```

- If the environment is badly out of sync, restart everything:

```bash
docker compose down
docker compose up -d --build
```

## Frontend Build Fails on Windows

`next build` compiles and pre-renders every page, then stops while copying the
standalone output with `EPERM: operation not permitted, symlink`. Next.js
`output: 'standalone'` creates symlinks, which an unprivileged Windows account
cannot do. Docker (Linux) is unaffected.

Enable **Developer Mode** in Windows Settings or run the build in an elevated
terminal, or just use `docker compose up -d --build`. The compile and page
generation steps already passed when this error appears.

## Tasks Stay Queued Forever

### Symptom

Task creation succeeds, but progress never moves beyond `queued`.

### Most likely causes

- The embedded worker is off: `RUN_WORKER=false` with no standalone
  `rabclip-worker` running
- The worker cannot reach PostgreSQL
- The worker crashed on startup, for example a failed migration
- The worker is busy rendering other tasks (`RENDER_JOBS` limits concurrency)

### Checks

```bash
docker compose logs -f backend
docker compose ps
curl -f http://localhost:8000/health/db
```

Also inspect:

- task status in the UI
- the backend progress endpoint for the task
- `RUN_WORKER`, `WORKER_POLL_SECONDS`, and `RENDER_JOBS`

### Fixes

- Start the API with `RUN_WORKER=true`, or run `rabclip-worker` against the
  same `DATABASE_URL` and `CLIPS_DIR`
- Confirm PostgreSQL is healthy; the worker claims tasks with
  `FOR UPDATE SKIP LOCKED`, so nothing is delivered over Redis
- Read the worker's startup log: it refuses to run if a migration fails
- Review worker errors around source download and rendering

### Processing is slow or appears stuck

The worker analyses the source with `ffmpeg`, then renders each clip. Long
sources and high-resolution videos take longer. Without `yt-dlp`, remote links
fail with a clear error; uploads are unaffected. Repeated frontend GET requests
returning 200 do not establish progress. Include the source duration, whether a
Whisper model is configured, the task's actual error, and the worker log when
reporting a stall.

## Backend Starts But Clip Generation Fails

### Symptom

Tasks begin processing and then move to `error`.

### Common causes

- `ffmpeg` or `ffprobe` is missing from the worker's `PATH`
- A remote link was submitted but `yt-dlp` is not installed
- The upload is corrupt, unsupported, or has no audio/video stream
- The requested source range lies outside the video
- A font or caption setting made ffmpeg reject the render

### Checks

```bash
docker compose logs -f backend
docker compose exec backend ffmpeg -version
docker compose exec backend yt-dlp --version
```

Read the task's error message first: the worker records the failing step
(download, analysis, or render). Without a local Whisper model, clips are still
generated; only captions are skipped.

## Remote Links Fail

### Symptom

A YouTube, Twitch, or Kick task errors before rendering, or the source check
returns an error.

### Common causes

- `yt-dlp` is not installed in the machine running the worker
- `yt-dlp` is too old for the current site
- The link is private, region-locked, or a live stream
- Network or bot-check restrictions

### Checks

- Review the backend or worker log for the downloader error
- Run `yt-dlp --version` on the worker host
- Confirm the URL is publicly reachable

### Fixes

- Install or update `yt-dlp` (`pip install -U yt-dlp`) on the worker host, or
  rebuild the Docker image
- Prefer an uploaded file when a site blocks downloads
- The source check returns `503` when `yt-dlp` is unavailable and `422` with
  `SOURCE_IS_LIVE`, `VIDEO_DURATION_UNAVAILABLE`, or `SOURCE_UNAVAILABLE` for
  rejected links

## Frontend Loads But Shows Errors

### Symptom

The UI opens, but parts of it fail to load or authenticated actions do not work.

### Common causes

- Backend unreachable from frontend
- `NEXT_PUBLIC_API_URL` is wrong
- auth secret or origin mismatch
- database/auth tables not initialized

### Checks

- Browser network tab
- frontend logs
- backend logs
- Better Auth configuration in `frontend/src/lib/auth.ts`

### Fixes

- Confirm `NEXT_PUBLIC_API_URL` points to the backend
- Confirm `BETTER_AUTH_SECRET` and `BETTER_AUTH_URL` are correct
- Confirm trusted origins include your actual frontend URL

## Cannot Sign In or Sign Up

### Common causes

- Database not ready
- Better Auth misconfiguration
- `DISABLE_SIGN_UP=true`
- Cookies blocked by wrong origin or protocol setup

### Checks

- Inspect frontend auth route behavior
- Verify users/session tables exist in PostgreSQL
- Verify app URL and auth URL match your active hostname

## Fonts Are Missing or Upload Fails

### Symptom

Font picker is empty, custom fonts do not appear, or font upload fails.

### Checks

- Verify `backend/fonts/` contains valid `.ttf` or `.otf` files
- Verify `GET /fonts` returns entries
- Check backend logs for font registry or upload errors

### Hosted-mode note

Some font upload behavior can differ when monetization is enabled, so verify whether you are in self-host or hosted mode.

### Fixes

- Add font files to `backend/fonts/`
- Rebuild or restart if the mount or registry state is stale
- Confirm the frontend is calling `/api/fonts` successfully

## Caption Templates or B-roll Are Missing

### Caption templates

If templates are missing:

- check `GET /caption-templates`
- inspect backend logs
- verify template definitions are still valid

### B-roll

B-roll is not part of the local key-free build. `GET /broll/status` reports
`{"configured": false, "provider": null}`; there is no stock-footage provider to
configure.

## Billing or Subscription Flow Is Broken

> Self-host mode (`SELF_HOST=true`, the default) has no billing, plans, or usage
> limits. This section only applies to a hosted deployment.

### Symptom

Checkout, portal access, billing summary, or subscription emails do not work.

### Checks

- Confirm `SELF_HOST=false`
- Confirm Stripe keys are set
- Confirm `STRIPE_PRICE_ID` is valid
- Confirm `BACKEND_AUTH_SECRET` is set
- Confirm `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, and `SES_FROM_EMAIL` are configured

### Webhook checks

- Verify Stripe is sending events to the frontend webhook route
- Confirm webhook signature validation succeeds
- Confirm the database can persist webhook event records

### Email checks

- Confirm the sender domain is verified in Amazon SES
- Check backend logs for subscription email errors

## Email Verification and SES Complaints

> Email verification and SES delivery are hosted-only paths; a plain local
> install does not send mail.

A hosted deployment asks for a verified address before creating an API key.
Self-hosted installs skip that check because they do not send mail. On a hosted
install, request a link in **Agents & API**; links expire after one hour, and
invalid or expired links can be replaced there. Check the SES settings above and
the backend's verification-email errors when links do not arrive. Better Auth
rate-limits verification requests and logs delivery callback failures; a
successful request does not prove inbox delivery. Ordinary signup and sign-in do
not automatically send verification mail.

All successful SES send requests now record `message_id`, `recipient`, `subject`,
`region` and `sent_at` in `email_deliveries`. Apply the Prisma migrations before
rolling out the application; the backend also applies an idempotent matching SQL
migration at startup. There is no new SES permission or environment variable.
This records SES acceptance, not delivery. Bodies, passwords, keys and link tokens
are never stored in the audit table. Access should be restricted like other
customer data; these records remain until explicitly deleted by an operator.

Use the original SES Message-ID from a complaint report to look up its recipient:

```sql
SELECT recipient, subject, region, sent_at
FROM email_deliveries
WHERE message_id = '<SES message ID>';
```

Messages sent before this migration have no audit record. If persistence fails
after SES accepts a message, backend logs contain the correlation metadata under
`SES audit persistence failed`; the app does not retry an already accepted send.
Check complaint rates and account-level suppression in the sender's AWS region.
This change does not add an SNS complaint handler or alter SES suppression.

## Database Problems

### Symptom

Auth, tasks, or admin pages fail with database errors.

### Checks

- Confirm PostgreSQL container health
- Confirm the init script ran
- Confirm the app is using the same connection string you expect

### Fixes

If the database is disposable and you want a clean reset:

```bash
docker compose down -v
docker compose up -d --build
```

Warning: this deletes persisted data.

## Redis Problems

### Symptom

`/health/redis` reports a failure.

### Checks

```bash
docker compose logs -f redis
docker compose exec redis redis-cli ping
```

Redis is used for caching and its health check, not for task delivery. A Redis
outage does not stop the worker from claiming queued tasks from PostgreSQL.

## Performance Is Poor

### Common causes

- Large, long, or high-resolution source videos
- A slow or overloaded machine (analysis and rendering are CPU-bound `ffmpeg`)
- Too many clips or very long clip lengths
- A remote link that has to be downloaded first
- Optional local Whisper transcription on a machine without enough CPU

### Practical mitigations

- Render fewer, shorter clips per task
- Raise `RENDER_JOBS` only on machines with spare CPU, and lower it when clips
  fight for cores
- Split a very long source into smaller tasks
- Prefer an uploaded file when a remote download is slow or blocked
- Leave Whisper off to skip transcription; clips still render without captions
- Keep the uploads, clips, and temporary folders on fast local disk

## Task Detail Page Never Finishes Refreshing

### Symptom

The task page shows progress, but completed clips do not appear.

### Checks

- Verify `GET /tasks/{task_id}` returns `completed`
- Verify `GET /tasks/{task_id}/clips` returns clip data
- Check browser network logs for failed proxy requests
- Check whether the SSE stream ended normally

## Admin Features Do Not Work

### Common causes

- User is not marked `is_admin`
- frontend auth state is stale
- backend admin routes are blocked by auth or proxy configuration

### Checks

- Confirm the admin page is loading with an admin session
- Confirm user records in PostgreSQL have `is_admin=true`
- Confirm frontend admin proxy routes respond

## Recovery Playbook

If you just need to get back to a known good local state:

1. Stop the stack.

```bash
docker compose down
```

2. Review `.env`.
3. Rebuild and restart.

```bash
docker compose up -d --build
```

4. If needed, reset volumes.

```bash
docker compose down -v
docker compose up -d --build
```

## What to Collect Before Filing an Issue

- Exact command you ran
- `.env` values involved, with secrets redacted
- Browser error message
- Relevant backend logs (the worker logs to the same process by default)
- Whether the problem happens for YouTube, uploads, or both
- Whether `SELF_HOST` is `true` or `false`

## Related Reading

- [Setup](./setup.md)
- [Configuration](./configuration.md)
- [Architecture](./architecture.md)
