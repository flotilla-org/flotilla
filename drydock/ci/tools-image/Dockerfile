# Debian bookworm's glibc 2.36 is compatible with Ubuntu 24.04's glibc 2.39.
# BuildKit selects the target architecture (native workers or QEMU/binfmt).
# tools_image.py supplies the archived rust-toolchain.toml version.
ARG RUST_VERSION
FROM rust:${RUST_VERSION}-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --locked --release -p drydock-agent --bins --example tools_probe
# The Firecracker guest's PID 1, static: it runs before any image library is
# known to work. An explicit target keeps crt-static off the build scripts.
RUN target="$(rustc -vV | sed -n 's/^host: //p')" \
    && RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --release -p drydock-init --bin drydock-init --target "$target" \
    && cp "target/$target/release/drydock-init" target/release/drydock-init

FROM scratch AS probe
COPY --from=build /src/target/release/examples/tools_probe /tools_probe

# No OS, init, entrypoint or command: this image is a files-only tools layer.
# One COPY puts both tools in one layer; acceptance requires exactly one.
FROM scratch
COPY --from=build /src/target/release/drydock-agent /src/target/release/drydock-init /opt/drydock/
