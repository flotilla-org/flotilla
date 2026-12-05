# === Cargo build stage (only executed when building the 'full' target) ===
FROM rust:slim-trixie AS builder
ARG FLOTILLA_BUILD_ID=compose-integration
ENV FLOTILLA_BUILD_ID=$FLOTILLA_BUILD_ID
ENV CARGO_TARGET_DIR=/cargo-target
WORKDIR /app
# rustup installs the compiler rust-toolchain.toml pins, in its own layer so a
# source change does not reinstall it.
COPY rust-toolchain.toml ./
RUN rustup toolchain install && cargo --version
# The whole context, as .dockerignore trims it: crates read files outside
# their own directories at compile time (docs/agents/, ci/, stdlib/, views/).
COPY . .
# A plain build, not a dependency-only pre-build: Cargo.toml patches a git
# dependency's crate to a workspace path, which a stubbed workspace cannot
# compile (#4616). Cache mounts keep the registry and target dir between local
# builds; the binaries are copied out of the mount.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/cargo-target,sharing=locked \
    cargo build --release --locked --bin flotilla --bin flotillad \
    && cargo build --release --locked -p tender --bin tender \
    && mkdir -p /out \
    && cp /cargo-target/release/flotilla /cargo-target/release/flotillad /cargo-target/release/tender /out/

# === Shared runtime base (used by both full and dev) ===
FROM debian:trixie-slim AS runtime-base

RUN apt-get update && apt-get install -y --no-install-recommends \
    openssh-server \
    openssh-client \
    git \
    ca-certificates \
    libssl3t64 \
    gosu \
    && rm -rf /var/lib/apt/lists/*

RUN mkdir -p /run/sshd

# Disable password auth (pubkey is already the default)
RUN mkdir -p /etc/ssh/sshd_config.d \
    && echo "PasswordAuthentication no" > /etc/ssh/sshd_config.d/flotilla.conf

RUN useradd -m -s /bin/bash flotilla \
    && mkdir -p /home/flotilla/.ssh \
    && chmod 700 /home/flotilla/.ssh \
    && chown flotilla:flotilla /home/flotilla/.ssh

COPY tests/integration/docker/cleat-stub /usr/local/bin/cleat
COPY tests/integration/docker/entrypoint.sh /entrypoint.sh
COPY tests/integration/docker/refresh-authorized-keys.sh /refresh-authorized-keys.sh
RUN chmod +x /entrypoint.sh

EXPOSE 22
ENTRYPOINT ["/entrypoint.sh"]
CMD ["sleep", "infinity"]

# --- Full build target (default): cargo-built binary ---
FROM runtime-base AS full
COPY --from=builder /out/flotilla /usr/local/bin/flotilla
COPY --from=builder /out/flotillad /usr/local/bin/flotillad
COPY --from=builder /out/tender /usr/local/bin/tender

# --- Dev target: pre-built binaries from host ---
# FLOTILLA_BIN_DIR is relative to the build context (e.g. target/debug).
FROM runtime-base AS dev
ARG FLOTILLA_BIN_DIR=target/release
COPY ${FLOTILLA_BIN_DIR}/flotilla /usr/local/bin/flotilla
COPY ${FLOTILLA_BIN_DIR}/flotillad /usr/local/bin/flotillad
COPY ${FLOTILLA_BIN_DIR}/tender /usr/local/bin/tender
