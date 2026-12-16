# Repository Guidelines

You are the owner and long-term maintainer of this codebase, and its design is up to you.

## Public repository: no private data

**This repository is public.** Everything written to it or about it is world-readable and cached forever: PR titles and bodies, commit messages, branch names, code comments, tests and fixtures, `CHANGELOG.md` entries, issues, and review comments. None of it may contain:

- Monitoring issue IDs or URLs (PostHog, Axiom, Sentry, or any other tool), or links into any internal dashboard.
- Task, job, user, account, Stripe, customer, subscription, invoice, or charge IDs (including `cus_`, `sub_`, `in_`, `ch_`, `pi_`, `re_` ids and UUIDs that belong to real records).
- Emails, names, usernames, IP addresses, hostnames, or server names (render workers, cloud machines, and the like).
- Internal URLs or filesystem paths that reveal private data.
- Secrets of any kind.
- Raw log excerpts, stack traces, or screenshots that contain any of the above.

How to write instead:
- Describe incidents generically: "one YouTube task failed three times", "about 20 users were affected on 17 Nov", "a render worker lost its database connection".
- Tests and fixtures use synthetic IDs and `example.com` addresses, never values copied from production.
- Before opening or updating a PR, re-read the title, body, and every commit message for the items above. Fix the commit before pushing: history on a public repo cannot be taken back.
- Investigation notes that need real IDs stay outside the repo (private chat, the operator's notes).

## Project Structure & Module Organization
This repository contains the web app, processing backend, MCP client, and local Rust engine:
- `backend/`: Rust API, repositories, embedded migrations, and DB-polling worker (`src/api`, `src/repositories`, `src/migrations`, `src/worker.rs`).
- `frontend/`: main Next.js app (`src/app`, `src/components`, `src/lib`, `prisma/`).
- `mcp/`: Rust MCP server that connects to the REST API.
- `rust/`: shared no-API-key clipping engine (`src/cli.rs`, `src/media.rs`, `src/selection.rs`, `src/render.rs`).
- `backend/src/media/`: transcription, captions, timeline, reframing, and ffmpeg helpers.

Infra and bootstrap files live at the root: `docker-compose.yml`, `init.sql`, `.env.example`, and `start.sh`.

A video worker may run on a different machine from the API (`docs/render-worker.md`). State that another process needs belongs in PostgreSQL or, for rendered clips, the shared clip folder (`CLIPS_DIR`). Files under `TEMP_DIR` are scratch for the machine that wrote them.

## Build, Test, and Development Commands
Use Docker for full-stack development:
- `docker compose up -d --build`: start frontend, backend, Postgres, and Redis.
- `docker compose logs -f`: stream service logs.
- `docker compose down`: stop everything.

Local app commands:
- `cd frontend && pnpm run dev`: run Next.js in dev mode.
- `cd frontend && pnpm run build && pnpm run start`: production build + serve.
- `cd frontend && pnpm run lint`: run ESLint.
- `cd backend && cargo run`: run the API locally (starts the embedded worker when `RUN_WORKER=true`).
- `cd backend && cargo run --bin rabclip-worker`: run the standalone render worker.
- `cd backend && cargo test --all-targets && cargo clippy --all-targets -- -D warnings`: test and lint the backend.
- `cd rust && cargo run --release -- --input ../video.mp4 --output ../rabclip-output`: run the local no-key Rust engine.
- `cd rust && cargo test --all-targets && cargo clippy --all-targets -- -D warnings`: test and lint the Rust engine.
- `cd mcp && cargo run --release`: run the Rust MCP server (stdio by default; `RABCLIP_MCP_TRANSPORT=http` for HTTP).
- `cd mcp && cargo test --all-targets && cargo clippy --all-targets -- -D warnings`: test and lint the MCP server.

## Coding Style & Naming Conventions
- Rust: `cargo fmt` and `clippy -D warnings` must pass, `snake_case` for functions/modules, typed `sqlx` queries where practical.
- TypeScript/React: 2-space indentation, `PascalCase` for component names, `camelCase` for variables/functions, route files in Next.js App Router conventions (`app/.../page.tsx`, `route.ts`).
- Linting: Next.js ESLint configs in `frontend/eslint.config.mjs`.
- Imports: use the `@/*` alias in Next.js apps when possible.

## Testing Guidelines
Automated coverage uses Rust `cargo test`, Vitest, and Playwright:
- Run `make check` for backend formatting/lints and frontend lint/TypeScript checks.
- Run `make test` for backend and frontend unit/integration tests. Backend integration tests need a dedicated Postgres database.
- Run `make test-rust` and `make test-mcp` for the engine and MCP server.
- Run `make test-e2e` for the database-backed browser smoke tests.
- Run `cd frontend && pnpm run test:polish` for isolated browser workflow tests with mocked APIs.
- Install frontend dependencies with `pnpm install --frozen-lockfile`; use the committed pnpm lockfile.
- Smoke test core flows with `docker compose` (create task, process clips, view task page).

When adding tests, place them near code or under `tests/` with clear names (`*.rs`, `*.test.ts[x]`).

## Commit & Pull Request Guidelines
Recent history favors short imperative commit subjects (`Add list endpoint`, `Fix typo`, `improve UX`). Prefer:
- `type(scope): concise summary` (example: `feat(backend): add task list pagination`).
- One logical change per commit.

PRs should include:
- What changed and why.
- Any env/config or migration impact.
- Visual proof of the change (see below).
- Linked issue(s) and manual verification steps.
- A `CHANGELOG.md` entry for user-visible changes, or a brief explanation of why no entry is needed.

### Screenshots and video in PRs
Every PR that changes something a person can see or do must show it working in the real app:
- **Always** at least one screenshot of the feature or fix (before/after for visual changes).
- **A video too whenever possible**: any flow with more than one step, an animation, or a fix that is only visible over time (progress, playback, drag, undo). Record it with Playwright (`video: "on"` in a throwaway config or `page.video()`), or a screen recorder, against the running app. Keep it short (under ~30 s) and convert to a GIF (`ffmpeg ... -vf "fps=12,scale=960:-1"`) so it plays inline; link the `.mp4`/`.webm` as well when the GIF loses detail.
- Host media on an orphan branch named `pr-assets/<branch-name>` (never commit it to the feature branch or `main`), then embed with `https://raw.githubusercontent.com/FujiwaraChoki/rabclip/pr-assets/<branch-name>/<file>`. Images and GIFs render inline; videos show as links.
- Use demo data only: no real customer names, emails, IDs, or private videos in any capture.
- Backend-only or internal changes with nothing visible: say so in the PR instead (and show test output or logs where useful).

## Changelog Requirements
- Update the root `CHANGELOG.md` in the same PR as every user-visible feature, improvement, or bug fix. This includes UI wording changes and backend fixes that affect the user experience.
- Follow the file's format: newest date first, plain-language descriptions, a **New**, **Improved**, **Fixed**, or **Under the hood** category, and a link to the relevant PR. Never include customer names, email addresses, IDs, or other private details.
- Internal-only changes, including repository instructions and tests with no product behavior change, do not need a release note.
- Before merging, explicitly check that the required entry is present and run `cd frontend && pnpm exec vitest run src/lib/changelog.test.ts` when the changelog changes.
- When deploying a user-visible change, verify its entry appears on the live `/changelog` page before reporting the release complete. Do not defer the entry to a later follow-up.

## Security & Configuration Tips
- Never commit real secrets; use `.env.example` as the template.
- Preserve the committed dependency lockfiles and patched base-image versions when deploying. Run the `Image security` checks against freshly built final images; do not bypass a failing critical-vulnerability check with a server-only tag or an unpinned package install.
- For hosted frontend/API releases, follow [the serving rollout](deploy/serving/README.md) to stage an isolated candidate, switch nginx after readiness, and drain the previous release.
- Before a production restart, check that no RabClip tasks are queued or processing and the worker has no ongoing jobs; let active clips finish first.
- Runtime keys are optional. Local rendering needs `ffmpeg`/`ffprobe`; captions can use a local Whisper model (`WHISPER_MODEL`) or an existing SRT, and remote links need `yt-dlp`. No hosted transcription or language-model provider key is required.
