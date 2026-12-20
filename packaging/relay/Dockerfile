# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS builder
RUN apt-get update && apt-get install -y --no-install-recommends build-essential protobuf-compiler \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY proto ./proto
RUN cargo build --release --locked --bin prismlink-relay

FROM debian:bookworm-slim
RUN useradd --system --home /nonexistent --shell /usr/sbin/nologin prismlink
COPY --from=builder /src/target/release/prismlink-relay /usr/local/bin/prismlink-relay
USER prismlink
EXPOSE 48995/tcp 48995/udp
ENTRYPOINT ["/usr/local/bin/prismlink-relay"]
