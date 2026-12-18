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
    *) echo "fetch-tools: no digests pinned for $triple yet" >&2; exit 1 ;;
  esac
}

unzstd_to() {
  if command -v zstd >/dev/null 2>&1; then
    zstd -q -d -f "$1" -o "$2"
  elif command -v uv >/dev/null 2>&1; then
    uv run -q --no-project --with zstandard python3 -I -c '
import sys, zstandard
with open(sys.argv[1], "rb") as i, open(sys.argv[2], "wb") as o:
    zstandard.ZstdDecompressor().copy_stream(i, o)' "$1" "$2"
  else
    echo "fetch-tools: need zstd or uv to unpack $1" >&2
    exit 1
  fi
}

while read -r name url digest; do
  stamp="$bin/.$name.sha256"
  if [[ -x "$bin/$name" && -f "$stamp" && "$(cat "$stamp")" == "$digest" ]]; then
    continue
  fi
  tmp="$(mktemp -d)"
  curl --fail --location --silent --show-error --retry 3 --output "$tmp/$name.zst" "$url"
  echo "$digest  $tmp/$name.zst" | sha256sum --check --quiet -
  unzstd_to "$tmp/$name.zst" "$tmp/$name"
  chmod +x "$tmp/$name"
  mv "$tmp/$name" "$bin/$name"
  echo "$digest" > "$stamp"
  rm -rf "$tmp"
  echo "fetch-tools: $name from $url"
done < <(pins)
