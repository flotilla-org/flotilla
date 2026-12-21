#!/usr/bin/env bash
# Fetch the pinned Buck2, rust-project and Reindeer binaries into .tools/bin
# (ignored by Git and by Buck). Each is checked against its SHA-256 before it
# is unpacked. Idempotent: a binary already at its pinned digest is kept.
#
# Usage: buck2/fetch-tools.sh            # then: export PATH="$PWD/.tools/bin:$PATH"
#
# Bump a pin by changing its release and digest together; `.buckversion` names
# the Buck2 release and `.buckconfig` the prelude commit that release ships.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="$root/.tools/bin"
mkdir -p "$bin"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) triple=x86_64-unknown-linux-gnu ;;
  Linux-aarch64) triple=aarch64-unknown-linux-gnu ;;
  Darwin-arm64) triple=aarch64-apple-darwin ;;
  MINGW*-x86_64 | MSYS*-x86_64) triple=x86_64-pc-windows-msvc ;;
  *) echo "fetch-tools: no pinned binaries for $(uname -s)-$(uname -m)" >&2; exit 1 ;;
esac

BUCK2_RELEASE=2026-12-01
REINDEER_RELEASE=v2026.11.30.00

# name release-url sha256-of-the-.zst, per triple.
pins() {
  case "$triple" in
    x86_64-unknown-linux-gnu)
      echo "buck2 https://github.com/facebook/buck2/releases/download/$BUCK2_RELEASE/buck2-$triple.zst bee8117b790b6bf39f6c94ae2c4e3a1105db940c2fd4ede2e8624b34acb0d8e8"
      echo "rust-project https://github.com/facebook/buck2/releases/download/$BUCK2_RELEASE/rust-project-$triple.zst e545508bb9d88f614b40784412e9aff98404869703bcbebd5caf7f2f2126e3c1"
      echo "reindeer https://github.com/facebookincubator/reindeer/releases/download/$REINDEER_RELEASE/reindeer-$triple.zst 596027f8f390041f949ca1e882b53e54a9359459bafc3f3e0c369efe3205bdf0"
      ;;
    aarch64-apple-darwin)
      echo "buck2 https://github.com/facebook/buck2/releases/download/$BUCK2_RELEASE/buck2-$triple.zst 4bc5ccbb9bb5362391b5009735e6afb30f59b3b22407ddaf5819b566d678f937"
      echo "rust-project https://github.com/facebook/buck2/releases/download/$BUCK2_RELEASE/rust-project-$triple.zst 4df108a93a59515984681c4c5b91ff0f8668cd67a7c2aa669926874f39a8803f"
      echo "reindeer https://github.com/facebookincubator/reindeer/releases/download/$REINDEER_RELEASE/reindeer-$triple.zst a3fc19db0738002b44b3bf01b8da90c93272fb3e80657342c9b3b2036e60013f"
      ;;
    # Git Bash on Windows; the executables keep their .exe.
    x86_64-pc-windows-msvc)
      echo "buck2.exe https://github.com/facebook/buck2/releases/download/$BUCK2_RELEASE/buck2-$triple.exe.zst a7d8010ba158a396cdf76ab7b6cbd4d89ff3bca99f753c9d3760d0129dac1423"
      echo "reindeer.exe https://github.com/facebookincubator/reindeer/releases/download/$REINDEER_RELEASE/reindeer-$triple.exe.zst dc1709334aa527653fc55b202e327f0c1117e4702a2c108ea9822e224db41edf"
      ;;
    *) echo "fetch-tools: no digests pinned for $triple yet" >&2; exit 1 ;;
  esac
}

check_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    echo "$1  $2" | sha256sum --check --quiet -
  else
    echo "$1  $2" | shasum -a 256 --check --quiet -
  fi
}

# Where no zstd is installed, buck2/unzstd.c is built from zstd's pinned
# source with the host's C compiler (cc), once.
ZSTD_RELEASE=1.5.7
ZSTD_SOURCE_SHA256=eb33e51f49a15e023950cd7825ca74a4a2b43db8354825ac24fc1b7ee09e6fa3
unzstd_to() {
  if command -v zstd >/dev/null 2>&1; then
    zstd -q -d -f "$1" -o "$2"
    return
  fi
  local unzstd="$bin/unzstd" stamp="$bin/.unzstd.sha256"
  if [[ ! -x "$unzstd" || ! -f "$stamp" || "$(cat "$stamp")" != "$ZSTD_SOURCE_SHA256" ]]; then
    if ! command -v cc >/dev/null 2>&1; then
      echo "fetch-tools: need zstd or a C compiler (cc) to unpack $1" >&2
      exit 1
    fi
    local src
    src="$(mktemp -d)"
    curl --fail --location --silent --show-error --retry 3 --output "$src/zstd.tar.gz" \
      "https://github.com/facebook/zstd/releases/download/v$ZSTD_RELEASE/zstd-$ZSTD_RELEASE.tar.gz"
    check_sha256 "$ZSTD_SOURCE_SHA256" "$src/zstd.tar.gz"
    tar -xzf "$src/zstd.tar.gz" -C "$src"
    local lib="$src/zstd-$ZSTD_RELEASE/lib"
    cc -O2 -DZSTD_DISABLE_ASM -I"$lib" -o "$src/unzstd" "$root/buck2/unzstd.c" \
      "$lib"/common/*.c "$lib"/decompress/*.c
    mv "$src/unzstd" "$unzstd"
    echo "$ZSTD_SOURCE_SHA256" > "$stamp"
    rm -rf "$src"
    echo "fetch-tools: unzstd built from zstd $ZSTD_RELEASE" >&2
  fi
  "$unzstd" "$1" "$2"
}

while read -r name url digest; do
  stamp="$bin/.$name.sha256"
  if [[ -x "$bin/$name" && -f "$stamp" && "$(cat "$stamp")" == "$digest" ]]; then
    continue
  fi
  tmp="$(mktemp -d)"
  curl --fail --location --silent --show-error --retry 3 --output "$tmp/$name.zst" "$url"
  check_sha256 "$digest" "$tmp/$name.zst"
  unzstd_to "$tmp/$name.zst" "$tmp/$name"
  chmod +x "$tmp/$name"
  mv "$tmp/$name" "$bin/$name"
  echo "$digest" > "$stamp"
  rm -rf "$tmp"
  echo "fetch-tools: $name from $url"
done < <(pins)
