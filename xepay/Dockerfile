# Copyright (c) 2026 Aldianokto
# Distributed under the Apache License, see the accompanying
# file LICENSE or https://www.apache.org/licenses/LICENSE-2.0.

# Multi-stage build of the XEPAY CHAIN node.
#
#   docker build -t xepay .
#   docker run -d --name xepayd -v xepay-data:/data -p 7555:7555 xepay
#
# This image was written without being built in the authoring environment; test it before relying on it.

# ---- build stage ----
FROM rust:1-slim-bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --locked --bins

# ---- runtime stage ----
FROM debian:bookworm-slim

RUN useradd --system --create-home --home-dir /home/xepay --shell /usr/sbin/nologin xepay \
    && mkdir -p /data \
    && chown xepay:xepay /data

COPY --from=builder /src/target/release/xepay /src/target/release/xepayd /src/target/release/xepay-miner /src/target/release/xepay-genesis /usr/local/bin/

USER xepay
ENV XEPC_DATADIR=/data
VOLUME ["/data"]

# P2P port (mainnet). Testnet uses 12255 (run with -testnet -port=12255).
# The RPC port (7554 mainnet, 12254 testnet) is NOT exposed on purpose: the RPC listens on 127.0.0.1
# inside the container by default. Use "docker exec" to reach it, for example:
#   docker exec xepayd xepay getblockchaininfo
EXPOSE 7555

# xepayd runs in the foreground and logs to the console by default, which is what a container needs.
ENTRYPOINT ["xepayd"]
CMD []
