#!/usr/bin/env bash
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The actual CLI and daemon, as Buck builds them (flotilla/targets.bzl's fleet-install):
# admission must never be covered only by fakes.
for variable in FLEET_CANARY_FLOTILLA FLEET_CANARY_FLOTILLAD FLEET_CANARY_FLOTILLA_TABLE FLEET_CANARY_DUMMY_CATALOG; do
  if [ ! -x "${!variable:-}" ]; then
    echo "$variable must name the built executable (buck2 test //flotilla:fleet-install sets it)" >&2
    exit 2
  fi
done
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
python3 "$repo_root/scripts/test-fleet-canary.py"
python3 "$repo_root/scripts/test-fleet-canary-tables.py" \
  "$FLEET_CANARY_FLOTILLA" "$FLEET_CANARY_FLOTILLAD" "$FLEET_CANARY_FLOTILLA_TABLE" "$FLEET_CANARY_DUMMY_CATALOG"
python3 - "$repo_root" "$root" "$FLEET_CANARY_FLOTILLA" "$FLEET_CANARY_FLOTILLAD" <<'PYTHON'
import os
from pathlib import Path
import subprocess
import sys

# A temporary host home supplies only a fake registry token path. The real
# admission test never reads an operator credential or launches Docker.
host_home = Path(sys.argv[2]) / 'host-home'
token = host_home / '.config/flotilla/credentials/lab-forgejo-registry-pull.token'
token.parent.mkdir(parents=True)
token.write_text('test-registry-token\n')
# The real daemon publishes held credentials on its 30-second heartbeat.
# Give that observation two heartbeats without changing the production timeout
# or the separate real-daemon test's fixed assertions.
runner = """
import importlib.util
import sys
from unittest.mock import patch
spec = importlib.util.spec_from_file_location('real_canary_test', sys.argv[1])
test = importlib.util.module_from_spec(spec)
spec.loader.exec_module(test)
sys.argv = sys.argv[1:]
constructor = test.canary.Canary
with patch.object(test.canary, 'Canary', lambda *args, **kwargs: constructor(*args, **{**kwargs, 'timeout': 65})):
    test.main()
"""
subprocess.run(['python3', '-c', runner, str(Path(sys.argv[1]) / 'scripts/test-fleet-canary-real.py'),
                sys.argv[3], sys.argv[4]], check=True, env={**os.environ, 'HOME': str(host_home)})
PYTHON
echo 'fleet canary contract passed'
