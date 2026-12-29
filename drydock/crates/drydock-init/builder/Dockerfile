# The initramfs every Hyper-V VM boots, a vessel or the module's builder:
# drydock-builder as /init, and Debian's mke2fs (1.47.1 or later, which loads
# libarchive at run time) with the libraries it and libarchive link. Build it from the repository root:
#
#   docker build -f crates/drydock-init/builder/Dockerfile --output type=local,dest=out .
#
# out/drydock-builder.cpio is the module's `builder` setting.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
# Static, like drydock-init: the initramfs holds only mke2fs's libraries.
# An explicit target keeps crt-static off the build scripts.
RUN target="$(rustc -vV | sed -n 's/^host: //p')" \
    && RUSTFLAGS="-C target-feature=+crt-static" cargo build --locked --release -p drydock-init --bin drydock-builder --target "$target" \
    && cp "target/$target/release/drydock-builder" /drydock-builder

FROM debian:trixie AS initramfs
RUN apt-get update \
    && apt-get install -y --no-install-recommends e2fsprogs libarchive13t64 cpio \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /drydock-builder /initramfs/init
# Mount points for /dev, /proc, /sys and a vessel's base (root); mke2fs as
# /sbin/mke2fs; libarchive, which it opens at run time, and the libraries
# both link, at their own paths with a cache naming them; mtab for mke2fs's
# mounted check. Its banner must say 1.47.1 or later (tar input).
RUN set -eu; \
    cd /initramfs; \
    mkdir -p dev proc sys root sbin etc; \
    mke2fs="$(command -v mke2fs)"; \
    cp "$mke2fs" sbin/mke2fs; \
    cp /etc/mke2fs.conf etc/; \
    ln -s /proc/self/mounts etc/mtab; \
    archive="$(ldconfig -p | sed -n 's/^\tlibarchive\.so\.13 .*=> //p' | head -n 1)"; \
    test -n "$archive"; \
    { echo "$archive"; ldd "$mke2fs"; ldd "$archive"; } | awk '/=> \//{print $3; next} /^\t?\//{print $1}' \
        | sort -u | while read -r file; do cp -L --parents "$file" .; done; \
    cp -r --parents /etc/ld.so.conf /etc/ld.so.conf.d .; \
    ldconfig -r /initramfs; \
    /initramfs/sbin/mke2fs -V 2>&1 | head -n 1; \
    find . -print0 | LC_ALL=C sort -z | cpio --null --quiet -o -H newc -R 0:0 > /drydock-builder.cpio

FROM scratch
COPY --from=initramfs /drydock-builder.cpio /
