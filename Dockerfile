# Multi-stage Docker build for MetaService (Rust + Svelte + OpenSSH)
FROM oven/bun:canary AS ui-builder
WORKDIR /ui
COPY frontend/ ./
RUN bun install && bun test && bun run build

FROM rust:bookworm AS rust-builder
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ ./crates/
COPY agent/linux/ ./agent/linux/
COPY agent/windows/ ./agent/windows/
COPY join-share/ ./join-share/
RUN cargo build --release -p metaservice-root -p metaservice-cli -p join-share-hub -p metaservice-agent-linux

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates openssh-client wireguard-tools nftables iproute2 procps tini sudo \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -m -u 1000 -s /bin/sh metaservice \
    && echo "metaservice ALL=(root) NOPASSWD: /usr/local/bin/join-share-root" > /etc/sudoers.d/join-share \
    && chmod 0440 /etc/sudoers.d/join-share
COPY --from=rust-builder /src/target/release/metaservice-root /usr/local/bin/metaservice-root
COPY --from=rust-builder /src/target/release/metaservice-cli /usr/local/bin/metaservice-cli
COPY --from=rust-builder /src/target/release/join-share /usr/local/bin/join-share
COPY --from=rust-builder /src/target/release/join-share-root /usr/local/bin/join-share-root
COPY --from=ui-builder /ui/dist /usr/share/metaservice/ui
COPY .env.example /etc/metaservice/.env.example
VOLUME /state
EXPOSE 9100 9102
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/metaservice-root", "--db", "/state/root.sqlite3", "--env-file", "/etc/metaservice/.env", "--ui-dir", "/usr/share/metaservice/ui"]
