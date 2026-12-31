#!/usr/bin/env bash
# Fast safety, generated ITF traces, full-graph export, mutants and the runner contracts; with
# --part engine, the full-graph conformance and ITF replay against flotilla-state-machines
# (store-conformance.sh runs the store-backed suites). Buck runs each part as a target
# (flotilla/targets.bzl's quint-*), with its pinned Quint, JRE and Apalache (ci/quint/tools.sh).
# Usage: check.sh [--part {scenarios|traces|graphs|engine|mutants|contracts}] [--shard K/N]
# Without --part, every part but engine runs. Generated files stay beneath build/, or in
# $QUINT_RUN_DIR when it is set.
# The engine part reads traces from $QUINT_TRACE_DIR and graphs from $QUINT_GRAPH_DIR (the
# quint-traces and quint-graphs targets' outputs), and runs the Buck-built test binaries named
# by $QUINT_TEST_ENGINE_CONFORMANCE and $QUINT_TEST_ENGINE_REPLAY.
set -euo pipefail
server=()
if [ -n "${QUINT_SERVER_ENDPOINT:-}" ]; then
  server=(--server-endpoint "$QUINT_SERVER_ENDPOINT")
fi
usage='usage: check.sh [--part {scenarios|traces|graphs|engine|mutants|contracts}] [--shard K/N]'
part=all
# --shard K/N (scenarios only): shard K of N, 0-based, runs every Nth scenario from the Kth,
# and shard 0 also runs the Quint unit tests, so Buck can run the part as N targets at once.
shard=0
shards=1
while [ $# -gt 0 ]; do
  case "$1" in
    --part)
      part=${2:-}
      case "$part" in scenarios|traces|graphs|engine|mutants|contracts) ;;
        *) echo "$usage" >&2; exit 2 ;;
      esac
      shift 2 ;;
    --shard)
      [[ "${2:-}" =~ ^([0-9]+)/([1-9][0-9]*)$ ]] || { echo "$usage" >&2; exit 2; }
      shard=${BASH_REMATCH[1]}
      shards=${BASH_REMATCH[2]}
      shift 2 ;;
    *) echo "$usage" >&2; exit 2 ;;
  esac
done
# Expanded typed compositions exceed the JVM's default parser stack.
export JVM_ARGS="${JVM_ARGS:--Xmx3g -Xss16m}"
cd "$(dirname "$0")"
if [[ "$part" != engine && "$part" != contracts ]]; then
  # Generating traces runs Quint's TypeScript simulator alone; the other parts compile through
  # Apalache and model-check with the TLC its jar bundles.
  tools=(quint java)
  [ "$part" = traces ] && tools=(quint)
  for tool in "${tools[@]}"; do
    command -v "$tool" >/dev/null || { echo "missing required tool: $tool; see specs/primitives/README.md" >&2; exit 2; }
  done
  if [ "$part" != traces ]; then
    jar=${APALACHE_JAR:-$HOME/.quint/apalache-dist-0.62.1/apalache/lib/apalache.jar}
    [ -r "$jar" ] || { echo "missing readable Apalache jar: $jar; install Apalache or set APALACHE_JAR" >&2; exit 2; }
  fi
fi
if [ -n "${QUINT_RUN_DIR:-}" ]; then
  # A fresh directory only: stale graphs or traces would stand in for a missing export.
  if [[ "$part" = all || "$part" = scenarios || "$part" = traces || "$part" = graphs ]] && [ -e "$QUINT_RUN_DIR" ] && [ -n "$(ls -A "$QUINT_RUN_DIR")" ]; then
    echo "QUINT_RUN_DIR $QUINT_RUN_DIR is not empty; name a new or empty directory" >&2; exit 2
  fi
  mkdir -p "$QUINT_RUN_DIR"
  run=$(cd "$QUINT_RUN_DIR" && pwd)
else
  mkdir -p build
  run=$(mktemp -d "$PWD/build/fast.XXXXXX")
fi
# Keep subprocess diagnostics visible even when CI does not retain the run directory.
step_log() {
  local log=$1
  shift
  local status=0
  "$@" > "$log" 2>&1 || status=$?
  if [ "$status" -ne 0 ]; then
    printf 'Failed step: %s (exit %s)\n' "$log" "$status" >&2
    tail -n 80 "$log" >&2
    return "$status"
  fi
}
scenarios=(agent_activity convoy_deliver inbox_delivery message_race service_delivery machine_edges admission_placement reply_exchange crew_handover promise_tries promise_closing)
if [[ "$part" = all || "$part" = scenarios ]]; then
  if [ "$shard" -eq 0 ]; then
    quint test tests/stream_properties.qnt --backend typescript
    quint test tests/lifecycle_endings.qnt --backend typescript
    quint test tests/manifest_root_rules.qnt --backend typescript
  fi
  for i in "${!scenarios[@]}"; do
    (( i % shards == shard )) || continue
    scenario=${scenarios[$i]}
    # Assignment coverage is mandatory even for branches unreachable at depth one.
    # Simulation/typecheck alone can silently lose an unassigned world variable.
    step_log "$run/$scenario.frames.log" quint verify ${server[@]+"${server[@]}"} "scenarios/$scenario.qnt" --invariant safety --max-steps 1
    step_log "$run/$scenario.compile.log" quint compile ${server[@]+"${server[@]}"} "scenarios/$scenario.qnt" --target tlaplus --invariant safety
    awk '/^-+ MODULE/{found=1} found' "$run/$scenario.compile.log" > "$run/$scenario.tla"
    printf 'INIT q_init\nNEXT q_step\nINVARIANT q_inv\nVIEW view\n' > "$run/$scenario.cfg"
    step_log "$run/$scenario.tlc.log" java -Xmx2g -Xss512k -XX:+UseParallelGC -cp "$jar" tlc2.TLC -deadlock \
      -workers "${TLC_WORKERS:-4}" -metadir "$run/$scenario.states" \
      -config "$run/$scenario.cfg" "$run/$scenario.tla"
    if ! grep -q 'Model checking completed. No error has been found' "$run/$scenario.tlc.log"; then
      tail -n 80 "$run/$scenario.tlc.log" >&2
      exit 1
    fi
  done
fi
if [[ "$part" = all || "$part" = traces ]]; then
  # The engine and the store backends replay these traces. Activity has full-graph
  # conformance; the shared replay runner handles the existing compositions. A crew's
  # hand-over takes only edges inbox_delivery's traces replay. A promise's rules have full-graph
  # conformance too, and few random traces of its scenarios get as far as keeping one.
  for scenario in "${scenarios[@]}"; do
    case "$scenario" in agent_activity|crew_handover|promise_tries|promise_closing) continue ;; esac
    step_log "$run/$scenario.replay.log" quint run "scenarios/$scenario.qnt" --backend typescript --mbt --invariant safety --seed 3220 \
      --max-samples 128 --n-traces 128 --max-steps 80 --out-itf "$run/$scenario-{seq}.itf.json"
  done
fi
if [[ "$part" = all || "$part" = graphs ]]; then
  # Full-graph conformance: TLC dumps every reachable state of each machine's
  # harness, and the engine must accept, reach and refuse exactly as the spec does.
  python3 conformance/test_dump2json.py
  ./conformance/export.sh "$run/graphs"
fi
if [ "$part" = engine ]; then
  # Workspace CI runs the crate's fmt, Clippy and unit tests; these two need Quint's output.
  : "${QUINT_TRACE_DIR:?name the traces directory (the quint-traces target)}" "${QUINT_GRAPH_DIR:?name the graphs directory (the quint-graphs target)}"
  "${QUINT_TEST_ENGINE_CONFORMANCE:?name the conformance test binary of flotilla-state-machines}" --ignored --nocapture
  "${QUINT_TEST_ENGINE_REPLAY:?name the quint_replay test binary of flotilla-state-machines}" --ignored --nocapture
fi
if [[ "$part" = all || "$part" = mutants ]]; then
  ./mutants/check.sh
fi
if [[ "$part" = all || "$part" = contracts ]]; then
  python3 ./runner-contract-test.py
fi
printf 'Fast-tier artifacts: %s\n' "$run"
