# Multi-stage minimal image for PoC 1A: Dataverse External Search Service (rulite-vec)
FROM rust:1.100.1-slim-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    git \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY src ./src

RUN cargo build --release --locked --bin dataverse-rulite-search && \
    strip /src/target/release/dataverse-rulite-search

FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home rulite

WORKDIR /app
COPY --from=builder /src/target/release/dataverse-rulite-search /usr/local/bin/dataverse-rulite-search

RUN mkdir -p /var/lib/rulite-index && chown -R rulite:rulite /var/lib/rulite-index
USER rulite

ENV RULITE_BIND="0.0.0.0:8090" \
    RULITE_DATA_DIR="/var/lib/rulite-index" \
    RULITE_ROWS="100000" \
    RULITE_DIM="128" \
    RULITE_DIST="clustered" \
    RULITE_RERANK_K="128"

EXPOSE 8090

ENTRYPOINT ["/usr/local/bin/dataverse-rulite-search"]
