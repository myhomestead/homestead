# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder
WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY sdk/js/homestead.d.ts ./sdk/js/homestead.d.ts

RUN cargo build --release --locked -p homestead --bin homestead

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --create-home homestead

COPY --from=builder /src/target/release/homestead /usr/local/bin/homestead

USER homestead
WORKDIR /data
ENV HOMESTEAD_DIR=/data

EXPOSE 8787
VOLUME ["/data"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8787/v1/homestead >/dev/null || exit 1

ENTRYPOINT ["homestead"]
CMD ["serve", "--dir", "/data", "--listen", "0.0.0.0:8787"]
