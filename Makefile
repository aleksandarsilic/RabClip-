FRONTEND_TEST_ENV = DATABASE_URL=$${TEST_DATABASE_URL:-$${DATABASE_URL:-postgresql://rabclip:rabclip_password@127.0.0.1:5432/rabclip}} BACKEND_AUTH_SECRET=$${BACKEND_AUTH_SECRET:-rabclip_test_secret} BETTER_AUTH_SECRET=$${BETTER_AUTH_SECRET:-rabclip_better_auth_test_secret} NEXT_PUBLIC_SELF_HOST=true

.PHONY: test check test-backend test-frontend test-e2e test-ci test-rust check-rust test-mcp check-mcp

test: test-backend test-frontend

test-backend:
	cd backend && cargo test --all-targets

check-backend:
	cd backend && cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings

test-frontend:
	cd frontend && pnpm install --frozen-lockfile
	cd frontend && $(FRONTEND_TEST_ENV) pnpm run test:coverage

test-e2e:
	cd frontend && pnpm install --frozen-lockfile
	cd frontend && $(FRONTEND_TEST_ENV) pnpm exec playwright install --with-deps
	cd frontend && $(FRONTEND_TEST_ENV) pnpm run test:e2e

check: check-backend
	cd frontend && pnpm run lint && pnpm run typecheck

check-rust:
	cd rust && cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings

test-rust:
	cd rust && cargo test --all-targets

check-mcp:
	cd mcp && cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings

test-mcp:
	cd mcp && cargo test --all-targets

test-ci: check check-rust check-mcp test-backend test-frontend test-e2e test-rust test-mcp
