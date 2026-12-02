DATABASE_URL ?= postgres://kibotos:kibotos@127.0.0.1:55432/kibotos
KIBOTOS_BIND ?= 127.0.0.1:3100
KIBOTOS_DATABASE_URL ?= $(DATABASE_URL)
export DATABASE_URL KIBOTOS_BIND KIBOTOS_DATABASE_URL

KIBOTOS := cargo run --quiet --bin kibotos --

.PHONY: setup dev web build check e2e db-up api

setup: db-up
	cd web && bun install --frozen-lockfile
	$(KIBOTOS) migrate

dev:
	@trap 'kill 0' EXIT; \
	(cd web && bun run dev) & \
	$(KIBOTOS) serve

web:
	cd web && bun run build

api:
	cd web && bun run gen:api

build: web
	cargo build --release --locked

check: web
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo test --workspace --locked
	cd web && bun run check && bun run lint && bun run test

e2e: build
	cargo build --release --locked -p kibotos-import --example mock_bitbucket --features mock
	cd web && bun run test:e2e

db-up:
	@if podman container exists kibotos-pg; then podman start kibotos-pg >/dev/null; \
	else podman run --detach --name kibotos-pg --publish 127.0.0.1:55432:5432 \
		--env POSTGRES_USER=kibotos --env POSTGRES_PASSWORD=kibotos --env POSTGRES_DB=kibotos \
		--volume kibotos-pg:/var/lib/postgresql postgres:18 >/dev/null; fi
	@until podman exec kibotos-pg pg_isready --username kibotos --quiet; do sleep 1; done
