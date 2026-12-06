# syntax=docker/dockerfile:1
FROM rust:1.88-slim AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --bin prismlink-relay

FROM debian:bookworm-slim
RUN useradd --system --home /nonexistent --shell /usr/sbin/nologin prismlink
COPY --from=builder /src/target/release/prismlink-relay /usr/local/bin/prismlink-relay
USER prismlink
EXPOSE 48995/tcp 48995/udp
ENTRYPOINT ["/usr/local/bin/prismlink-relay", "--bind", "0.0.0.0:48995"]
