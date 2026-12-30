#!/usr/bin/env bash
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The actual CLI and daemon, as Buck builds them (flotilla/targets.bzl's fleet-install):
# admission must never be covered only by fakes.
for variable in FLEET_CANARY_FLOTILLA FLEET_CANARY_FLOTILLAD FLEET_CANARY_FLOTILLA_TABLE FLEET_CANARY_FLOTILLA_MCP FLEET_CANARY_DUMMY_CATALOG \
  FLEET_CANARY_FLOTILLA_VESSEL FLEET_CANARY_DRYDOCKD FLEET_CANARY_DRYDOCK_HOST FLEET_CANARY_DRYDOCK_AGENT FLEET_CANARY_CLEAT; do
  if [ ! -x "${!variable:-}" ]; then
    echo "$variable must name the built executable (buck2 test //flotilla:fleet-install sets it)" >&2
    exit 2
  fi
done
python3 "$repo_root/scripts/test-fleet-canary.py"
python3 "$repo_root/scripts/test-fleet-canary-tables.py" \
  "$FLEET_CANARY_FLOTILLA" "$FLEET_CANARY_FLOTILLAD" "$FLEET_CANARY_FLOTILLA_TABLE" "$FLEET_CANARY_DUMMY_CATALOG"
# The whole canary, its vessel a directory in place of a container. Cleat takes no session's own variables.
env -u CLEAT_SESSION -u CLEAT_DAEMON -u CLEAT_OUTPUT_DAEMON -u CLEAT_RUNTIME_DIR \
  python3 "$repo_root/scripts/test-fleet-canary-real.py" \
  "$FLEET_CANARY_FLOTILLA" "$FLEET_CANARY_FLOTILLAD" "$FLEET_CANARY_FLOTILLA_TABLE" "$FLEET_CANARY_FLOTILLA_MCP" "$FLEET_CANARY_FLOTILLA_VESSEL" \
  "$FLEET_CANARY_DRYDOCKD" "$FLEET_CANARY_DRYDOCK_HOST" "$FLEET_CANARY_DRYDOCK_AGENT" "$FLEET_CANARY_CLEAT"
echo 'fleet canary contract passed'
