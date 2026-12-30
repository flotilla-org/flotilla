# shellcheck shell=bash
# Sourced by the scripts that download a pinned file with curl: fetch-tools.sh,
# cache.sh and flotilla/ci/fleet-candidates/setup-linux-toolchain.sh.

# macOS has shasum, and sha256sum only in its newer releases.
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

# fetch_checked URL SHA256 FILE: download URL to FILE and check its digest.
# Status 1, naming URL, when either fails.
#
# A 5xx, a 429, a timeout or a dropped connection is tried again after 1, 2, 4 ..
# 128 s, with no new try once five minutes have gone. A connection not made in
# 20 s, or one that brings nothing for 30 s, counts as a timeout; a slow one that
# keeps bringing bytes does not. A 404 or a refused connection fails at once.
# Buck's own downloads: [http] in .buckconfig.
fetch_checked() {
  local url="$1" digest="$2" file="$3" got wait=1 left=300 end=$((SECONDS + 300))
  until curl --proto '=https' --tlsv1.2 --fail --location --silent --show-error \
    --retry 8 --retry-max-time "$left" --connect-timeout 20 --speed-limit 1 --speed-time 30 \
    --output "$file" "$url"; do
    # curl's --retry leaves out a dropped connection, and its --retry-all-errors
    # takes in a 404. These are its statuses for a drop: in the handshake (35),
    # before an answer (52), while sending (55) or receiving (56), short of the
    # file's length (18), and in HTTP/2 (16, 92).
    case $? in
      16 | 18 | 35 | 52 | 55 | 56 | 92) left=$((end - SECONDS - wait)) ;;
      *) left=0 ;;
    esac
    # Never 0 for --retry-max-time, which reads it as no limit.
    if ((left <= 0)); then
      echo "fetch: cannot download $url" >&2
      return 1
    fi
    echo "fetch: the connection to $url dropped; trying again in $wait s" >&2
    sleep "$wait"
    wait=$((wait * 2))
  done
  got="$(sha256 <"$file")"
  if [[ "${got%% *}" != "$digest" ]]; then
    echo "fetch: $url has SHA-256 ${got%% *}, not the pinned $digest" >&2
    return 1
  fi
}
