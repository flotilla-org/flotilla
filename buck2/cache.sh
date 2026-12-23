#!/usr/bin/env bash
# Buck2's action cache between daemons (#5028): a bazel-remote server on
# loopback, holding the cache in a directory the caller keeps (restored and
# saved by CI's Linux Test job, #5069; kept in the staging lane's work
# directory), and a user-level
# Buck config that turns on the tree's execution platform's action cache
# (buck2/platforms/cache.bzl) and points it there. Actions still run locally;
# a new daemon looks each one up first and writes what it built. Or, with
# `remote`, the same config for a cache server that runs elsewhere (#5290).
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
#   buck2/cache.sh remote --address grpcs://HOST:PORT [--authorization-env NAME] [--upload-limit MIB] [--salt TEXT]... [--salt-file FILE]...
#       write that config for the Remote Execution API cache at HOST:PORT, over
#       TLS (grpc:// without). It is asked one lookup first, and nothing is
#       written, with status 1, when it gives no answer. The build reads only,
#       unless --authorization-env names an environment variable holding an
#       authorization header's value ("Basic dXNlcjpwYXNz") the server takes a
#       write with. The config names the variable and never holds its value:
#       Buck2's daemon reads it from its own environment, so the first buck2
#       command must have it too. A build that uses the server runs under
#       buck2/cache_guard.py, which goes on without it when it fails
#   buck2/cache.sh ask --address grpcs://HOST:PORT
#       only ask it the one lookup: status 1 when it gives no answer
#   buck2/cache.sh stop [--dir DIR]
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
dir="" max_size=10 upload_limit="" port=9092 salts=() address="" authorization_env=""
while (($#)); do
  case "$1" in
    --dir) dir=${2:?}; shift 2 ;;
    --address) address=${2:?}; shift 2 ;;
    --authorization-env) authorization_env=${2:?}; shift 2 ;;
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

# One Remote Execution API call by hand, so that asking needs no client: METHOD's
# answer to MESSAGE (a protobuf, as printf escapes) as its gRPC status, empty
# when there was none within five seconds. The header goes through a file
# descriptor, not the command line.
call() {
  local url="${address/#grpc/http}/build.bazel.remote.execution.v2.$1" version=--http2
  [[ $address == grpcs://* ]] || version=--http2-prior-knowledge
  # shellcheck disable=SC2059
  printf "$2" | curl --silent $version --max-time 5 --output /dev/null --dump-header - \
    --header 'content-type: application/grpc' --header 'te: trailers' \
    --header @<([[ -z ${3:-} ]] || printf 'authorization: %s\n' "$3") --data-binary @- "$url" \
    | tr -d '\r' | sed -n 's/^grpc-status: *//p' | tail -n 1
}

# The blob "flotilla": its digest message, a lookup of it as an action
# (GetActionResultRequest) and its upload (BatchUpdateBlobsRequest).
probe_digest='\x0a\x4003c71b9d5c64fb1b7407d616220c4dad0dcd6d1304d6f00ab5f48a695b6f9c31\x10\x08'
probe_lookup="\\0\\0\\0\\0\\x46\\x12\\x44$probe_digest"
probe_write="\\0\\0\\0\\0\\x52\\x12\\x50\\x0a\\x44$probe_digest\\x12\\x08flotilla"

# Whether the cache answers a lookup: found (0) or not found (5).
answers() {
  local status
  for _ in 1 2; do
    status="$(call ActionCache/GetActionResult "$probe_lookup" || true)"
    if [[ $status == 0 || $status == 5 ]]; then return 0; fi
    sleep 1
  done
  echo "buck2/cache.sh: no answer from $address (${status:+gRPC status }${status:-no response})" >&2
  return 1
}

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
  ask | remote)
    [[ $address =~ ^grpcs?://[^/]+:[0-9]+$ ]] || die "$command needs --address grpcs://HOST:PORT"
    if [[ $command == ask ]]; then answers && exit; exit 1; fi
    [[ -z $upload_limit || $upload_limit =~ ^[1-9][0-9]*$ ]] || die "--upload-limit takes whole MiB"
    [[ -z $authorization_env || $authorization_env =~ ^[A-Za-z_][A-Za-z_0-9]*$ ]] || die "--authorization-env takes a variable's name"
    key="$(salt)"
    answers || exit 1
    access="reads only"
    if [[ -n $authorization_env && -n ${!authorization_env:-} ]]; then
      status="$(call ContentAddressableStorage/BatchUpdateBlobs "$probe_write" "${!authorization_env}" || true)"
      if [[ $status == 0 ]]; then
        access="reads and writes"
      else
        access="reads only: it refused a write with \$$authorization_env (${status:+gRPC status }${status:-no response})"
      fi
    fi
    tls=false
    [[ $address != grpcs://* ]] || tls=true
    writes=false
    [[ $access != "reads and writes" ]] || writes=true
    host="grpc://${address#*://}"
    mkdir -p "$(dirname "$config")"
    # `capabilities`: the server says whether it sends blobs compressed.
    # `materializations`: a build fetches what a local action or a test reads,
    # and leaves the rest of its targets' outputs on the server.
    printf '%s\n' \
      "# Written by buck2/cache.sh remote --address $address ; removed by buck2/cache.sh stop." \
      "[buck2_re_client]" \
      "engine_address = $host" \
      "action_cache_address = $host" \
      "cas_address = $host" \
      "tls = $tls" \
      "capabilities = true" \
      "[buck2]" \
      "default_allow_cache_upload = $writes" \
      "materializations = deferred_skip_final_artifacts" \
      "[flotilla]" \
      "action_cache = true" \
      "cache_uploads = $writes" \
      "cache_salt = $key" \
      ${upload_limit:+"cache_upload_limit_mib = $upload_limit"} >"$config"
    if [[ $writes == true ]]; then
      # shellcheck disable=SC2016
      printf '[buck2_re_client]\nhttp_headers = authorization: $%s\n' "$authorization_env" >>"$config"
    fi
    echo "buck2/cache.sh: shared action cache at $address, $access, salt $key"
    ;;
  stop)
    rm -f "$config"
    if [[ -n $dir && -f $dir/bazel-remote.pid ]]; then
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
