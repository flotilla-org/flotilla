#!/usr/bin/env bash
# Buck2's action cache between daemons (#5028): a bazel-remote server on
# loopback, holding the cache in a directory the caller keeps (restored and
# saved by CI's Linux jobs, #5069; kept in the staging lane's work
# directory), and a user-level
# Buck config that turns on the tree's execution platform's action cache
# (buck2/platforms/cache.bzl) and points it there. Actions still run locally;
# a new daemon looks each one up first and writes what it built. Or, with
# `remote`, the same config for a cache server that runs elsewhere (#5290).
#
# Usage:
#   buck2/cache.sh salt [--host] [--salt TEXT]... [--salt-file FILE]...
#       print the salt `start` would give every action's key: a digest of this
#       host (OS, C compiler, C library), this script's checkout's path and the TEXT and
#       FILE contents (the Rust toolchain pin, the image, the installed
#       packages), which name what an action's key does not: a different salt
#       misses instead of reusing another toolchain's output. The checkout's
#       path is in it because outputs name it: the prelude compiles
#       CARGO_MANIFEST_DIR and OUT_DIR as absolute paths, so a test built in
#       another checkout would read that checkout's fixtures. A caller building
#       another checkout than this script's passes that one's path as a --salt.
#       With --host it also names the Linux release, the toolchain pin and the
#       versions of the installed compilers and -dev packages: what a crew
#       vessel and CI's crew cache job (buck2/crew_image.py) both pass. On macOS
#       it names the system's, Xcode's, its SDK's and clang's versions, the pin
#       and Homebrew's packages
#   buck2/cache.sh start --dir DIR [--max-size GIB] [--upload-limit MIB] [--host] [--salt TEXT]... [--salt-file FILE]...
#       start the server over DIR (default 10 GiB, least recently used evicted,
#       port 9092 on 127.0.0.1) and write ~/.buckconfig.d/flotilla-action-cache,
#       salted as above; with --upload-limit, an action whose outputs pass MIB
#       is not written (CI's cache has no room for its test binaries; see
#       buck2/README.md)
#   buck2/cache.sh remote --address grpcs://HOST:PORT [--authorization-env NAME] [--upload-limit MIB] [--host] [--salt TEXT]... [--salt-file FILE]...
#       write that config for the Remote Execution API cache at HOST:PORT, over
#       TLS (grpc:// without). It is asked one lookup first, for up to 30
#       seconds (BUCK2_CACHE_WAIT), and nothing is written, with status 1 and
#       the reason, when it gives no answer. The build reads only, unless
#       --authorization-env names an environment variable holding an
#       authorization header's value ("Basic dXNlcjpwYXNz") the server takes a
#       write with, and quickly. The config names the variable and never holds its value:
#       Buck2's daemon reads it from its own environment, so the first buck2
#       command must have it too. A build that uses the server runs under
#       buck2/cache_guard.py, which goes on without it when it fails
#   buck2/cache.sh crew [--address ...] [--authorization-env NAME]
#       `remote --host` with the lab's server: what a crew vessel runs. It only
#       uses the server when a job of main's has filled it for this host's salt
#       (`mark`); when none has, or it gives no answer, it says so and leaves the
#       build as it was, with status 0
#   buck2/cache.sh mark --address ... --authorization-env NAME
#       tell the vessels of the config's salt that the server is filled
#   buck2/cache.sh editing CRATE...
#       compile these crates of the tree with rustc's incremental cache, in place
#       of any named before. The others come from the action cache, which an
#       incremental compile never reaches. Without a cache every crate is
#       incremental, and this does nothing
#   buck2/cache.sh fetch
#       fetch the pinned server and print its path
#   buck2/cache.sh stop [--dir DIR]
#       stop the server, flushing DIR, print what it holds, and remove the config
#
# Start it before the first buck2 command, or `buck2 kill` after: a Buck2
# daemon reads the cache's address when it starts. Linux x86_64 and macOS arm64. The
# server's binary is fetched, checked against its SHA-256, into .tools/bin
# (or $BUCK2_CACHE_TOOLS).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
die() { echo "buck2/cache.sh: $*" >&2; exit 1; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

BAZEL_REMOTE_RELEASE=2.6.4
case "$(uname -sm)" in
  "Linux x86_64") BAZEL_REMOTE=linux-amd64 BAZEL_REMOTE_SHA256=6a6b64666c2238ec6b49b7b29f5e41e4149de09417a0028897c9bffe40376876 ;;
  "Darwin arm64") BAZEL_REMOTE=darwin-arm64 BAZEL_REMOTE_SHA256=ebde44a9dd6fd645b1ee36b6bf5fe141c3e5aa193ae59f031b50cc390cd1a0a2 ;;
  *) BAZEL_REMOTE="" BAZEL_REMOTE_SHA256="" ;;
esac
config="$HOME/.buckconfig.d/flotilla-action-cache"
tools="${BUCK2_CACHE_TOOLS:-$root/.tools/bin}"

command=${1:-}
shift || true
dir="" max_size=10 upload_limit="" port=9092 host=false salts=() address="" authorization_env="" crates=()
if [[ $command == crew ]]; then
  host=true address=grpcs://b0.boxes.lab.flotilla.work:443
fi
if [[ $command == editing ]]; then
  crates=("$@")
  set --
fi
while (($#)); do
  case "$1" in
    --dir) dir=${2:?}; shift 2 ;;
    --address) address=${2:?}; shift 2 ;;
    --authorization-env) authorization_env=${2:?}; shift 2 ;;
    --max-size) max_size=${2:?}; shift 2 ;;
    --upload-limit) upload_limit=${2:?}; shift 2 ;;
    --host) host=true; shift ;;
    --salt) salts+=("text:${2?}"); shift 2 ;;
    --salt-file) salts+=("file:${2:?}"); shift 2 ;;
    *) die "unknown argument $1" ;;
  esac
done

salt() {
  # `sed -n 1p` reads to the end: `head` could end ldd, and with it the salt, by SIGPIPE.
  {
    uname -sm
    if [[ -x /usr/bin/gcc ]]; then /usr/bin/gcc --version | sed -n 1p; fi
    if command -v ldd >/dev/null; then ldd --version 2>&1 | sed -n 1p; fi
    echo "$root"
    if [[ $host == true && $(uname -s) == Darwin ]]; then
      # Homebrew's packages are the ones a build can find besides Xcode's.
      sw_vers
      xcode-select --print-path
      xcrun --show-sdk-path
      xcrun --show-sdk-build-version
      xcrun clang --version
      cat "$root/rust-toolchain.toml"
      if command -v brew >/dev/null; then brew list --versions; fi
    elif [[ $host == true ]]; then
      # shellcheck disable=SC1091
      (. /etc/os-release && echo "$ID $VERSION_ID")
      cat "$root/rust-toolchain.toml"
      # shellcheck disable=SC2016
      dpkg-query -W -f '${db:Status-Abbrev}${Package} ${Version}\n' | sed -n 's/^ii *//p' | LC_ALL=C sort \
        | grep -E -- '-dev |^(gcc|g\+\+|cpp|clang|binutils|libc6|libstdc\+\+6)(-[0-9]+)? '
    fi
    for item in ${salts[@]+"${salts[@]}"}; do
      case "$item" in
        text:*) printf '%s\n' "${item#text:}" ;;
        file:*) [[ -r ${item#file:} ]] || die "cannot read ${item#file:}"; cat "${item#file:}" ;;
      esac
    done
  } | sha256 | cut -c1-16
}

bazel_remote() {
  [[ -n $BAZEL_REMOTE ]] || die "bazel-remote is pinned for Linux x86_64 and macOS arm64 only"
  local bin="$tools/bazel-remote"
  local stamp="$tools/.bazel-remote.sha256"
  if [[ ! -x $bin || ! -f $stamp || "$(cat "$stamp")" != "$BAZEL_REMOTE_SHA256" ]]; then
    mkdir -p "$tools"
    local tmp
    tmp="$(mktemp -d)"
    curl --fail --location --silent --show-error --output "$tmp/bazel-remote" \
      "https://github.com/buchgr/bazel-remote/releases/download/v$BAZEL_REMOTE_RELEASE/bazel-remote-$BAZEL_REMOTE_RELEASE-$BAZEL_REMOTE"
    echo "$BAZEL_REMOTE_SHA256  $tmp/bazel-remote" | sha256 --check --status -
    chmod +x "$tmp/bazel-remote"
    mv "$tmp/bazel-remote" "$bin"
    echo "$BAZEL_REMOTE_SHA256" > "$stamp"
    rm -rf "$tmp"
  fi
  echo "$bin"
}

status() { curl --fail --silent --max-time 2 "http://127.0.0.1:$((port + 1))/status"; }

# One Remote Execution API call by hand, so that asking needs no client: METHOD's
# answer to MESSAGE (a protobuf, as printf escapes). Sets `answer` to its gRPC
# status, empty when there was none within five seconds, `took` to the
# milliseconds from the request to the reply, and `why` to what curl says of a
# call without a status and how far it came. The header goes through a file
# descriptor, not the command line, and curl's messages never hold it.
call() {
  local url="${address/#grpc/http}/build.bazel.remote.execution.v2.$1" version=--http2 head said times code=0
  [[ $address == grpcs://* ]] || version=--http2-prior-knowledge
  head="$(mktemp)" said="$(mktemp)"
  # shellcheck disable=SC2059
  times="$(printf "$2" | curl --silent --show-error $version --max-time 5 --output /dev/null --dump-header "$head" \
    --write-out '%{http_code} %{time_namelookup} %{time_connect} %{time_appconnect} %{time_pretransfer} %{time_starttransfer}' \
    --header 'content-type: application/grpc' --header 'te: trailers' \
    --header @<([[ -z ${3:-} ]] || printf 'authorization: %s\n' "$3") --data-binary @- "$url" 2>"$said")" || code=$?
  answer="$(tr -d '\r' <"$head" | sed -n 's/^grpc-status: *//p' | tail -n 1)"
  took="$(awk '{ printf "%d", ($6 - $5) * 1000 }' <<<"$times")"
  why="curl exit $code: $(head -n 1 "$said" | sed 's/^curl: ([0-9]*) //'); $(awk -v tls="$([[ $address != grpcs://* ]] || echo 1)" '
    function part(name, from, to) { return name (to > 0 ? sprintf(" %d ms", (to - from) * 1000) : " not done") }
    { print part("name lookup", 0, $2) ", " part("connecting", $2, $3) (tls ? ", " part("TLS", $3, $4) : "") \
        ($1 + 0 ? ", HTTP status " $1 : "") }' <<<"$times")"
  rm -f "$head" "$said"
}

# `call`, again until the server gives a gRPC status or BUCK2_CACHE_WAIT
# seconds have gone: a runner's first try can fail where the next one works
# (#5379). Any status is an answer, a refusal too, and is not asked again.
ask() {
  local start=$SECONDS tries=0 wait="${BUCK2_CACHE_WAIT:-30}"
  while true; do
    call "$@"
    tries=$((tries + 1))
    if [[ -n $answer ]]; then return 0; fi
    if ((SECONDS - start + 2 >= wait)); then break; fi
    sleep 2
  done
  why="no answer in $tries tries over $((SECONDS - start)) s; the last: $why"
  return 1
}

# The least of three calls' `took`, so that one slow packet is not the server's time.
quickest() {
  local least=""
  for _ in 1 2 3; do
    call "$@"
    if [[ -n $answer ]] && { [[ -z $least ]] || ((took < least)); }; then least=$took; fi
  done
  echo "${least:-5000}"
}

# The blob "flotilla": its digest message, a lookup of it as an action
# (GetActionResultRequest) and its upload (BatchUpdateBlobsRequest).
probe_digest='\x0a\x4003c71b9d5c64fb1b7407d616220c4dad0dcd6d1304d6f00ab5f48a695b6f9c31\x10\x08'
probe_lookup="\\0\\0\\0\\0\\x46\\x12\\x44$probe_digest"
probe_write="\\0\\0\\0\\0\\x52\\x12\\x50\\x0a\\x44$probe_digest\\x12\\x08flotilla"

# A salt's mark: an action no build has, named by the salt, with a result once a
# whole build is stored. `digest TEXT` prints TEXT's digest message.
digest() {
  local text="flotilla crew cache $1"
  printf '\\x0a\\x40%s\\x10\\x%02x' "$(printf %s "$text" | sha256 | cut -c1-64)" "${#text}"
}
mark_lookup() { printf '\\0\\0\\0\\0\\x46\\x12\\x44%s' "$(digest "$1")"; }
# The result's one field is `stdout_raw`, since a server may refuse an empty one.
mark_write() { printf '\\0\\0\\0\\0\\x4e\\x12\\x44%s\\x1a\\x06\\x2a\\x04done' "$(digest "$1")"; }

# How many milliseconds longer than a lookup a write may take. The server
# answers a build's writes, a thousand at once, no faster than its cores or its
# disk do one: at a second each Buck2 waits for minutes with none answered,
# and buck2/cache_guard.py leaves the cache with nothing stored (#5380).
SLOW_WRITE_MS=200

case "$command" in
  salt)
    salt
    ;;
  fetch)
    bazel_remote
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
    # (macOS has no setsid command.)
    python3 -c 'import os, sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])' "$bin" --dir "$dir/cas" --max_size "$max_size" --grpc_address "127.0.0.1:$port" \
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
  editing)
    if [[ ! -f $config ]]; then
      echo "buck2/cache.sh: no action cache here, so every crate of the tree compiles incrementally already"
      exit 0
    fi
    sed -i '/^# Crates being edited/,$d' "$config"
    printf '%s\n' "# Crates being edited (buck2/cache.sh editing)" "[flotilla]" "incremental_crates = ${crates[*]}" >>"$config"
    echo "buck2/cache.sh: compiled incrementally: ${crates[*]:-none}"
    ;;
  mark)
    [[ -f $config && $address =~ ^grpcs?://[^/]+:[0-9]+$ && -n $authorization_env ]] || die "mark needs a running cache, --address and --authorization-env"
    key="$(sed -n 's/^cache_salt = //p' "$config")"
    ask ActionCache/UpdateActionResult "$(mark_write "$key")" "${!authorization_env}" || die "$address: $why"
    [[ $answer == 0 ]] || die "$address refused the mark (gRPC status $answer)"
    echo "buck2/cache.sh: $address is filled for salt $key"
    ;;
  remote | crew)
    [[ $address =~ ^grpcs?://[^/]+:[0-9]+$ ]] || die "remote needs --address grpcs://HOST:PORT"
    [[ -z $upload_limit || $upload_limit =~ ^[1-9][0-9]*$ ]] || die "--upload-limit takes whole MiB"
    [[ -z $authorization_env || $authorization_env =~ ^[A-Za-z_][A-Za-z_0-9]*$ ]] || die "--authorization-env takes a variable's name"
    key="$(salt)"
    vessel=false
    [[ $command == remote || -n $authorization_env ]] || vessel=true
    if [[ $vessel == true ]]; then BUCK2_CACHE_WAIT="${BUCK2_CACHE_WAIT:-5}"; fi
    if ! ask ActionCache/GetActionResult "$probe_lookup"; then
      echo "buck2/cache.sh: $address: $why" >&2
      if [[ $vessel == true ]]; then echo "buck2/cache.sh: builds go on without it"; exit 0; fi
      exit 1
    fi
    if [[ $vessel == true ]]; then
      call ActionCache/GetActionResult "$(mark_lookup "$key")"
      if [[ $answer != 0 ]]; then
        echo "buck2/cache.sh: $address holds no build for this host (salt $key), so builds go on without it"
        exit 0
      fi
      answer=0
    fi
    # Found (0) or not found (5).
    [[ $answer == 0 || $answer == 5 ]] || { echo "buck2/cache.sh: $address refused a lookup (gRPC status $answer)" >&2; exit 1; }
    access="reads only"
    if [[ -n $authorization_env && -n ${!authorization_env:-} ]]; then
      if ! ask ContentAddressableStorage/BatchUpdateBlobs "$probe_write" "${!authorization_env}"; then
        access="reads only (a write with \$$authorization_env: $why)"
      elif [[ $answer != 0 ]]; then
        access="reads only (it refused a write with \$$authorization_env, gRPC status $answer)"
      else
        lookup="$(quickest ActionCache/GetActionResult "$probe_lookup")"
        write="$(quickest ContentAddressableStorage/BatchUpdateBlobs "$probe_write" "${!authorization_env}")"
        if ((write - lookup > SLOW_WRITE_MS)); then
          access="reads only (a write of 8 bytes takes it $write ms and a lookup $lookup ms, too slow for a build's: is the password's hash a costly one?)"
        else
          access="reads and writes"
        fi
      fi
    fi
    tls=false
    [[ $address != grpcs://* ]] || tls=true
    writes=false
    [[ $access != "reads and writes" ]] || writes=true
    host="grpc://${address#*://}"
    mkdir -p "$(dirname "$config")"
    # `capabilities`: the server says whether it sends blobs compressed.
    # `materializations`: a CI build fetches what a local action or a test reads,
    # and leaves the rest of its targets' outputs on the server. A vessel's gets
    # what it asked for, as one without a cache does.
    materializations=deferred_skip_final_artifacts
    [[ $vessel == false ]] || materializations=deferred
    printf '%s\n' \
      "# Written by buck2/cache.sh remote; removed by buck2/cache.sh stop." \
      "[buck2_re_client]" \
      "engine_address = $host" \
      "action_cache_address = $host" \
      "cas_address = $host" \
      "tls = $tls" \
      "capabilities = true" \
      "[buck2]" \
      "default_allow_cache_upload = $writes" \
      "materializations = $materializations" \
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
