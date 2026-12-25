# The build context is the Cargo workspace root, where Cargo.lock,
# rust-toolchain.toml and target/ are: flotilla's own repository, or the tree
# root (#4791), with flotilla's code under FLOTILLA_PROJECT_DIR (`flotilla`).
# Dockerfile.dockerignore trims the context in both layouts; the compose files
# take both from FLOTILLA_INTEGRATION_CONTEXT and FLOTILLA_PROJECT_DIR, which
# tests/integration/conftest.py sets from where Cargo.lock is.

# === Cargo build stage (only executed when building the 'full' target) ===
FROM rust:slim-trixie AS builder
ARG FLOTILLA_BUILD_ID=compose-integration
ENV FLOTILLA_BUILD_ID=$FLOTILLA_BUILD_ID
# The tree commit this context is (#4859): the context has no Git history, so a tree build
# names the commit the stdlib fearnought layer fetches; flotilla on its own takes it from
# Cargo.lock and leaves this empty. conftest.py and the full-image CI job pass it.
ARG FLOTILLA_TREE_COMMIT=
ENV FLOTILLA_TREE_COMMIT=$FLOTILLA_TREE_COMMIT
ENV CARGO_TARGET_DIR=/cargo-target
WORKDIR /app
# rustup installs the compiler rust-toolchain.toml pins, in its own layer so a
# source change does not reinstall it.
COPY rust-toolchain.toml ./
RUN rustup toolchain install && cargo --version
# The whole context, as Dockerfile.dockerignore trims it: crates read files
# outside their own directories at compile time (docs/agents/, ci/, stdlib/,
# views/), and the workspace needs every member.
COPY . .
# A plain build, not a dependency-only pre-build: Cargo.toml patches a git
# dependency's crate to a workspace path, which a stubbed workspace cannot
# compile (#4616). Cache mounts keep the registry and target dir between local
# builds; the binaries are copied out of the mount.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/cargo-target,sharing=locked \
    cargo build --release --locked -p flotilla --bin flotilla -p flotillad --bin flotillad -p flotilla-table --bin flotilla-table \
    && cargo build --release --locked -p tender --bin tender \
    && mkdir -p /out \
    && cp /cargo-target/release/flotilla /cargo-target/release/flotillad /cargo-target/release/flotilla-table /cargo-target/release/tender /out/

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

# flotilla's directory in the context: `.` in its own repository, `flotilla` in the tree.
ARG FLOTILLA_PROJECT_DIR=.
COPY ${FLOTILLA_PROJECT_DIR}/tests/integration/docker/cleat-stub /usr/local/bin/cleat
COPY ${FLOTILLA_PROJECT_DIR}/tests/integration/docker/entrypoint.sh /entrypoint.sh
COPY ${FLOTILLA_PROJECT_DIR}/tests/integration/docker/refresh-authorized-keys.sh /refresh-authorized-keys.sh
RUN chmod +x /entrypoint.sh

EXPOSE 22
ENTRYPOINT ["/entrypoint.sh"]
CMD ["sleep", "infinity"]

# --- Full build target (default): cargo-built binary ---
FROM runtime-base AS full
COPY --from=builder /out/flotilla /usr/local/bin/flotilla
COPY --from=builder /out/flotillad /usr/local/bin/flotillad
COPY --from=builder /out/flotilla-table /usr/local/bin/flotilla-table
COPY --from=builder /out/tender /usr/local/bin/tender

# --- Dev target: pre-built binaries from host ---
# FLOTILLA_BIN_DIR is relative to the build context (e.g. target/debug): the
# workspace's target/, where a local `cargo build` writes in either layout.
FROM runtime-base AS dev
ARG FLOTILLA_BIN_DIR=target/release
COPY ${FLOTILLA_BIN_DIR}/flotilla /usr/local/bin/flotilla
COPY ${FLOTILLA_BIN_DIR}/flotillad /usr/local/bin/flotillad
COPY ${FLOTILLA_BIN_DIR}/flotilla-table /usr/local/bin/flotilla-table
COPY ${FLOTILLA_BIN_DIR}/tender /usr/local/bin/tender
