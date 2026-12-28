# Multi-stage Dockerfile for HORAI (TCP / UDP / DDS Communication Workbench)
FROM rust:1.85-slim-bookworm AS builder

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY docs/samples ./docs/samples

RUN cargo build --release --bin horai --bin sf-web

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 horai

WORKDIR /app
COPY --from=builder /src/target/release/horai /usr/local/bin/horai
COPY --from=builder /src/target/release/sf-web /usr/local/bin/sf-web
COPY docs/samples /app/docs/samples

RUN mkdir -p /data && chown -R horai:horai /app /data

USER horai

ENV HORAI_ENV=docker \
    HORAI_CONNECTION_MODE=docker \
    HORAI_ADDR=0.0.0.0:3210 \
    HORAI_ALLOW_REMOTE=1 \
    HORAI_ALLOWED_HOSTS=* \
    HORAI_DATA_DIR=/data \
    HORAI_BIND_HOST=0.0.0.0 \
    HORAI_BIND_PORT=9000 \
    HORAI_DOCKER_NETWORK=bridge \
    HORAI_MULTICAST_ENABLED=false \
    HORAI_DDS_DISCOVERY=unicast \
    HORAI_DDS_DATA_PORT=7401

EXPOSE 3210/tcp 9000/tcp 9000/udp 7400/udp 7401/udp

HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
    CMD curl -fsS http://127.0.0.1:3210/healthz || exit 1

ENTRYPOINT ["horai", "serve"]
