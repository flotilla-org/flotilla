#!/usr/bin/env bash
# Store-backed half of the fast tier: the full-graph conformance and trace replay through the
# decided SQLite store, over the traces and graphs check.sh's traces and graphs parts wrote.
# Buck runs it as flotilla/targets.bzl's quint-store, which builds each suite's test binary and
# names it here:
#   QUINT_TRACE_DIR, QUINT_GRAPH_DIR  the quint-traces and quint-graphs targets' outputs
#   QUINT_TEST_LIFECYCLE, QUINT_TEST_MANIFEST_ROOT, QUINT_TEST_FOLLOWER, QUINT_TEST_CREW,
#   QUINT_TEST_INBOX                  the test binaries below
set -euo pipefail
: "${QUINT_TRACE_DIR:?name the traces directory (the quint-traces target)}"
[ -d "${QUINT_GRAPH_DIR:?name the graphs directory (the quint-graphs target)}" ] || { echo "no graphs in $QUINT_GRAPH_DIR" >&2; exit 2; }
# The provisioning lifecycle kinds (#3629) run the lifecycle graph through the decided store.
"${QUINT_TEST_LIFECYCLE:?name the lifecycle_conformance test binary of flotilla-provisioning}" --ignored --nocapture
# ManifestRoot (#3824 layer 2c), declared beside the provisioning kinds.
"${QUINT_TEST_MANIFEST_ROOT:?name the manifest_root_conformance test binary of flotilla-provisioning}" --ignored --nocapture
"${QUINT_TEST_FOLLOWER:?name the quint_replay test binary of flotilla-schema-sqlite}" --ignored --nocapture
# The crew kind (#3629): the placement composition through the decided store.
"${QUINT_TEST_CREW:?name the crew_conformance test binary of flotilla-engine-store}" --ignored --nocapture
# Backends share the trace mapping but replay only the Message race; full-graph
# conformance remains with the engine in check.sh.
"${QUINT_TEST_INBOX:?name the contract test binary of flotilla-inbox}" message_race_traces --ignored --nocapture
