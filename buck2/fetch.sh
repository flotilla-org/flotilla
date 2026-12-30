# shellcheck shell=bash
# Sourced by the scripts that download a pinned file with curl: fetch-tools.sh,
# cache.sh and flotilla/ci/fleet-candidates/setup-linux-toolchain.sh.

# macOS has shasum, and sha256sum only in its newer releases.
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

# fetch_checked URL SHA256 FILE: download URL to FILE and check its digest.
# Status 1, naming URL, when either fails.
#
# A 5xx, a 429 or a timeout is tried again after 1, 2, 4 .. 128 s, with no new
# try once five minutes have gone. A connection not made in 20 s, or one that
# brings nothing for 30 s, counts as a timeout; a slow one that keeps bringing
# bytes does not. curl does not retry a 404 or a refused connection.
# Buck's own downloads: [http] in .buckconfig.
fetch_checked() {
  local url="$1" digest="$2" file="$3" got
  if ! curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error \
    --retry 8 --retry-max-time 300 --connect-timeout 20 --speed-limit 1 --speed-time 30 \
    --output "$file" "$url"; then
    echo "fetch: cannot download $url" >&2
    return 1
  fi
  got="$(sha256 <"$file")"
  if [[ "${got%% *}" != "$digest" ]]; then
    echo "fetch: $url has SHA-256 ${got%% *}, not the pinned $digest" >&2
    return 1
  fi
}
