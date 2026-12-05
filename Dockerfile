# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder
WORKDIR /src

# aws-lc-rs (rustls) and libsqlite3-sys need a C toolchain.
RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake clang libclang-dev pkg-config \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations

RUN cargo build --release -p messenger-server

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home --home-dir /data messenger

WORKDIR /data
COPY --from=builder /src/target/release/messenger /usr/local/bin/messenger

USER 10001

ENV HOST=0.0.0.0 \
    PORT=30300 \
    DATABASE_URL=sqlite:///data/messenger.db \
    UPLOAD_DIR=/data/uploads \
    CERT_DIR=/data/certs

EXPOSE 30300

# Healthcheck follows TLS: HTTPS with a self-signed cert when TLS=true,
# otherwise plain HTTP. Assumes TLS is terminated by a proxy or disabled.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD if [ "${TLS:-false}" = "true" ] || [ "${TLS:-false}" = "1" ]; then curl -kfsS "https://127.0.0.1:${PORT:-30300}/health" || exit 1; else curl -fsS "http://127.0.0.1:${PORT:-30300}/health" || exit 1; fi

CMD ["messenger", "serve"]
