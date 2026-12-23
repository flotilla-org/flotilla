#!/usr/bin/env bash
# Buck2's action cache between daemons (#5028): a bazel-remote server on
# loopback, holding the cache in a directory the caller keeps (restored and
# saved by CI's Linux Test job, #5069; kept in the staging lane's work
# directory), and a user-level
# Buck config that turns on the tree's execution platform's action cache
# (buck2/platforms/cache.bzl) and points it there. Actions still run locally;
# a new daemon looks each one up first and writes what it built.
#
# Usage:
#   buck2/cache.sh salt [--salt TEXT]... [--salt-file FILE]...
#       print the salt `start` would give every action's key: a digest of this
#       host (OS, C compiler, C library), this script's checkout's path and the TEXT and
#       FILE contents (the Rust toolchain pin, the image, the installed
#       packages), which name what an action's key does not: a different salt
#       misses instead of reusing another toolchain's output. The checkout's
#       path is in it because outputs name it: the prelude compiles
#       CARGO_MANIFEST_DIR and OUT_DIR as absolute paths, so a test built in
#       another checkout would read that checkout's fixtures. A caller building
#       another checkout than this script's passes that one's path as a --salt
#   buck2/cache.sh start --dir DIR [--max-size GIB] [--upload-limit MIB] [--salt TEXT]... [--salt-file FILE]...
#       start the server over DIR (default 10 GiB, least recently used evicted,
#       port 9092 on 127.0.0.1) and write ~/.buckconfig.d/flotilla-action-cache,
#       salted as above; with --upload-limit, an action whose outputs pass MIB
#       is not written (CI's cache has no room for its test binaries; see
#       buck2/README.md)
#   buck2/cache.sh stop --dir DIR
#       stop the server, flushing DIR, print what it holds, and remove the config
#
# Start it before the first buck2 command, or `buck2 kill` after: a Buck2
# daemon reads the cache's address when it starts. Linux x86_64 only. The
# server's binary is fetched, checked against its SHA-256, into .tools/bin
# (or $BUCK2_CACHE_TOOLS).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
die() { echo "buck2/cache.sh: $*" >&2; exit 1; }

BAZEL_REMOTE_RELEASE=2.6.4
BAZEL_REMOTE_SHA256=6a6b64666c2238ec6b49b7b29f5e41e4149de09417a0028897c9bffe40376876
config="$HOME/.buckconfig.d/flotilla-action-cache"
tools="${BUCK2_CACHE_TOOLS:-$root/.tools/bin}"

command=${1:-}
shift || true
dir="" max_size=10 upload_limit="" port=9092 salts=()
while (($#)); do
  case "$1" in
    --dir) dir=${2:?}; shift 2 ;;
    --max-size) max_size=${2:?}; shift 2 ;;
    --upload-limit) upload_limit=${2:?}; shift 2 ;;
    --salt) salts+=("text:${2?}"); shift 2 ;;
    --salt-file) salts+=("file:${2:?}"); shift 2 ;;
    *) die "unknown argument $1" ;;
  esac
done

salt() {
  {
    uname -sm
    if [[ -x /usr/bin/gcc ]]; then /usr/bin/gcc --version | head -n 1; fi
    if command -v ldd >/dev/null; then ldd --version 2>&1 | head -n 1; fi
    echo "$root"
    for item in ${salts[@]+"${salts[@]}"}; do
      case "$item" in
        text:*) printf '%s\n' "${item#text:}" ;;
        file:*) [[ -r ${item#file:} ]] || die "cannot read ${item#file:}"; cat "${item#file:}" ;;
      esac
    done
  } | sha256sum | cut -c1-16
}

bazel_remote() {
  [[ "$(uname -sm)" == "Linux x86_64" ]] || die "bazel-remote is pinned for Linux x86_64 only"
  local bin="$tools/bazel-remote"
  local stamp="$tools/.bazel-remote.sha256"
  if [[ ! -x $bin || ! -f $stamp || "$(cat "$stamp")" != "$BAZEL_REMOTE_SHA256" ]]; then
    mkdir -p "$tools"
    local tmp
    tmp="$(mktemp -d)"
    curl --fail --location --silent --show-error --output "$tmp/bazel-remote" \
      "https://github.com/buchgr/bazel-remote/releases/download/v$BAZEL_REMOTE_RELEASE/bazel-remote-$BAZEL_REMOTE_RELEASE-linux-amd64"
    echo "$BAZEL_REMOTE_SHA256  $tmp/bazel-remote" | sha256sum --check --quiet -
    chmod +x "$tmp/bazel-remote"
    mv "$tmp/bazel-remote" "$bin"
    echo "$BAZEL_REMOTE_SHA256" > "$stamp"
    rm -rf "$tmp"
  fi
  echo "$bin"
}

status() { curl --fail --silent --max-time 2 "http://127.0.0.1:$((port + 1))/status"; }

case "$command" in
  salt)
    salt
    ;;
  start)
    [[ -n $dir ]] || die "start needs --dir"
    [[ $max_size =~ ^[1-9][0-9]*$ ]] || die "--max-size takes whole GiB"
    [[ -z $upload_limit || $upload_limit =~ ^[1-9][0-9]*$ ]] || die "--upload-limit takes whole MiB"
    mkdir -p "$dir"
    dir="$(cd "$dir" && pwd)"
    if [[ -f $dir/bazel-remote.pid ]] && kill -0 "$(cat "$dir/bazel-remote.pid")" 2>/dev/null; then
      die "a cache server already runs over $dir (pid $(cat "$dir/bazel-remote.pid"))"
    fi
    key="$(salt)"
    bin="$(bazel_remote)"
    # Its own session, so it outlives the calling step and nothing it inherits holds the step open.
    setsid "$bin" --dir "$dir/cas" --max_size "$max_size" --grpc_address "127.0.0.1:$port" \
      --http_address "127.0.0.1:$((port + 1))" >"$dir/bazel-remote.log" 2>&1 </dev/null &
    echo $! > "$dir/bazel-remote.pid"
    for _ in $(seq 1 60); do
      if status >/dev/null; then break; fi
      kill -0 "$(cat "$dir/bazel-remote.pid")" 2>/dev/null || { cat "$dir/bazel-remote.log" >&2; die "the cache server exited"; }
      sleep 0.5
    done
    status >/dev/null || die "the cache server did not answer on 127.0.0.1:$((port + 1))"
    mkdir -p "$(dirname "$config")"
    # `capabilities = false`: a cache-only server answers no capabilities call.
    # Uploads: the prelude leaves most Rust actions to `default_allow_cache_upload`.
    printf '%s\n' \
      "# Written by buck2/cache.sh start; removed by buck2/cache.sh stop." \
      "[buck2_re_client]" \
      "engine_address = grpc://127.0.0.1:$port" \
      "action_cache_address = grpc://127.0.0.1:$port" \
      "cas_address = grpc://127.0.0.1:$port" \
      "tls = false" \
      "capabilities = false" \
      "[buck2]" \
      "default_allow_cache_upload = true" \
      "[flotilla]" \
      "action_cache = true" \
      "cache_salt = $key" \
      ${upload_limit:+"cache_upload_limit_mib = $upload_limit"} >"$config"
    echo "buck2/cache.sh: action cache over $dir ($(du -sh "$dir/cas" 2>/dev/null | cut -f1), at most ${max_size} GiB), salt $key"
    ;;
  stop)
    [[ -n $dir ]] || die "stop needs --dir"
    rm -f "$config"
    if [[ -f $dir/bazel-remote.pid ]]; then
      pid="$(cat "$dir/bazel-remote.pid")"
      held="$(status 2>/dev/null | python3 -c 'import json, sys; s = json.load(sys.stdin); print("%s blobs, %.2f GiB" % (s.get("NumFiles", "?"), s.get("CurrSize", 0) / 2**30))' 2>/dev/null || echo "unknown")"
      # It writes each blob as it arrives, so nothing is left to flush.
      kill "$pid" 2>/dev/null || true
      rm -f "$dir/bazel-remote.pid"
      echo "buck2/cache.sh: stopped; the cache holds $held"
    fi
    ;;
  *)
    sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//' >&2
    exit 2
    ;;
esac
