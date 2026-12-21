#!/usr/bin/env bash
# Quint 0.33.0 compile and verify both support --server-endpoint. Keep one
# Apalache 0.62.1 process for this command tree, and reap it on every exit.
# CmdExecutorService creates a fresh ParserModule/CheckerModule per request.
set -euo pipefail
export JVM_ARGS="${JVM_ARGS:--Xmx3g -Xss16m}"
# Buck runs several Quint parts at once, each with its own server: by default take a port the
# kernel reports free.
port=${QUINT_SERVER_PORT:-$(python3 -c 'import socket; s = socket.socket(); s.bind(("localhost", 0)); print(s.getsockname()[1])')}
export QUINT_SERVER_ENDPOINT=localhost:$port
work=$(mktemp -d "${TMPDIR:-/tmp}/quint-server.XXXXXX")
log=$work/server.log
server=
cleanup() {
  if [ -n "$server" ]; then
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
  fi
  rm -r -- "$work"
}
trap cleanup EXIT
jar=${APALACHE_JAR:-$HOME/.quint/apalache-dist-0.62.1/apalache/lib/apalache.jar}
[ -r "$jar" ] || { echo "missing readable Apalache jar: $jar; set APALACHE_JAR (ci/quint/tools.sh does)" >&2; exit 2; }
# Use the same JVM arguments as Quint's apalache-mc launcher.
# Intentional word splitting: JVM_ARGS is the launcher's space-separated list.
(cd "$work"; exec java $JVM_ARGS -jar "$jar" server --port="$port") > "$log" 2>&1 &
server=$!
for ((attempt=0; attempt<60; attempt++)); do
  if ! kill -0 "$server" 2>/dev/null; then
    cat "$log" >&2
    echo "Apalache failed to start at $QUINT_SERVER_ENDPOINT; for a local port collision, set QUINT_SERVER_PORT to an unused port" >&2
    exit 1
  fi
  # This readiness marker is pinned to 0.62.1; update it with the jar/version.
  # Apalache logs it before the gRPC socket is bound, so a client that starts at
  # the marker can be refused. Ready means the marker and an accepted connection.
  if grep -q 'The Apalache server is running' "$log" && (exec 3<>"/dev/tcp/localhost/$port") 2>/dev/null; then
    status=0
    "$@" || status=$?
    if [ "$status" -ne 0 ]; then
      echo "command failed (exit $status) against the Apalache server at $QUINT_SERVER_ENDPOINT; server log:" >&2
      cat "$log" >&2
    fi
    exit "$status"
  fi
  sleep 1
done
cat "$log" >&2
echo 'Apalache server did not become ready within 60 seconds' >&2
exit 1
