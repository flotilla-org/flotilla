#!/usr/bin/env bash
set -euo pipefail
# This is an agent stand-in, launched through the normal managed agent path.
# Keep evidence outside the checkout so ordinary teardown safety checks apply.
# The optional directory argument is the filesystem seam used by contract tests.
probe_dir="${1:-/tmp}"
python3 - <<'PY' >"$probe_dir/fleet-canary-report.json"
import json
import os
from pathlib import Path
import subprocess

home = Path(os.environ['CLAUDE_CONFIG_DIR'])
# A linked worktree's .git is a file; a clone's is a directory.
checkout = 'worktree' if Path('.git').is_file() else 'clone' if Path('.git').is_dir() else 'none'


def version(tool):
    # A runnable toolchain is the contract; images may place it anywhere on PATH.
    # Failures report why, so the baseline refusal can name the cause.
    try:
        result = subprocess.run([tool, '--version'], capture_output=True, text=True)
    except OSError as error:
        return f'not runnable: {error}'
    if result.returncode != 0:
        return f'exit {result.returncode}: {result.stderr.strip()}'
    return result.stdout.strip()


print(json.dumps({
    'environment': dict(os.environ),
    'checkout': checkout,
    'git': {key: subprocess.run(['git', 'config', '--get', key], capture_output=True, text=True).stdout.strip()
            for key in ['user.name', 'user.email', 'push.default']} | {
                key: subprocess.run(['git', 'var', key], capture_output=True, text=True).stdout.strip()
                for key in ['GIT_AUTHOR_IDENT', 'GIT_COMMITTER_IDENT']},
    'skills': sorted(str(path.relative_to(home / 'skills'))
                     for path in (home / 'skills').rglob('SKILL.md')),
    'toolchain': {tool: version(tool) for tool in ['cargo', 'rustc']},
}))
PY
# Everything below goes through flotilla's crew socket, which the vessel agent carries to the
# canary's daemon. The daemon takes no artifact from a crew whose session it has not yet recorded
# as running, which this script can be ahead of.
for ((left = 60; ; left--)); do
  flotilla artifact put --kind test-report --about fleet-canary-report "$probe_dir/fleet-canary-report.json" && break
  ((left > 0)) || { echo 'fleet canary: flotilla took no report' >&2; exit 1; }
  sleep 1
done
# The canary reads the report, checks it, and sends this crew a message to let it go: the only
# message it is ever sent. Acknowledging it is the receipt the convoy's teardown waits for.
release() {
  flotilla --json convoy "$FLOTILLA_CONVOY" explain | python3 -c '
import json, sys
from urllib.parse import quote
for message in json.load(sys.stdin).get("messages", []):
    # The receiver is <project>/<convoy>/<vessel>/<role>; a crew names a message by its address.
    project, convoy, _, role = message["receiver"].split("/")
    print("project:{}/convoy:{}/role:{}/message:{}".format(*(quote(part, safe="") for part in (project, convoy, role, message["name"]))))
    break'
}
until message="$(release)" && [[ -n $message ]]; do sleep 1; done
flotilla message acknowledge "$message"
cat >"$probe_dir/fleet-canary-ledger.md" <<'LEDGER'
## Decision ledger

1. **Brief silence:** How the credential-free probe proves settlement.
- **Choice:** Keep a decision-ledger promise after the installer verifies the baseline report.
- **Alternative:** Retract a crew-sourced promise without exercising artifact submission.
- **If asking were free:** Which forge-free deliverable should prove settlement?
LEDGER
# Declare the baseline evidence before publishing it: ledger observation submits
# and keeps both ledger promises. Publishing last avoids racing automatic Done
# with a second CLI call after the artifact is visible.
flotilla crew promise --promise baseline --kind decision-ledger
flotilla artifact put --kind decision-ledger "$probe_dir/fleet-canary-ledger.md"
# Stay alive until the normal convoy finalizers reap the terminal/container.
while true; do sleep 1; done
