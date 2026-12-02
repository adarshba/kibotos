# syntax=docker/dockerfile:1

FROM oven/bun:1.4.5 AS web
WORKDIR /src/web
COPY web/package.json web/bun.lock ./
RUN bun install --frozen-lockfile
COPY web/ ./
RUN bun run build

FROM rust:1.100-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY --from=web /src/web/build web/build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin kibotos --bin kibotos-runner \
    && install -D --target-directory=/out target/release/kibotos target/release/kibotos-runner

FROM debian:trixie-slim AS runner
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --user-group --no-create-home kibotos
COPY --from=build /out/kibotos-runner /usr/local/bin/
USER kibotos
CMD ["kibotos-runner"]

FROM debian:trixie-slim AS server
RUN apt-get update \
    && apt-get install --yes --no-install-recommends ca-certificates curl git \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --user-group --no-create-home --home-dir /var/lib/kibotos kibotos \
    && install --directory --owner=kibotos --group=kibotos /var/lib/kibotos
COPY --from=build /out/kibotos /usr/local/bin/
ENV KIBOTOS_BIND=0.0.0.0:3000 \
    KIBOTOS_SSH_BIND=0.0.0.0:2222 \
    KIBOTOS_DATA_DIR=/var/lib/kibotos
USER kibotos
WORKDIR /var/lib/kibotos
VOLUME /var/lib/kibotos
EXPOSE 3000 2222
HEALTHCHECK --interval=10s --timeout=3s --start-period=30s --retries=3 \
    CMD curl --fail --silent --output /dev/null "http://${KIBOTOS_BIND}/healthz"
CMD ["sh", "-c", "kibotos migrate && exec kibotos serve"]
