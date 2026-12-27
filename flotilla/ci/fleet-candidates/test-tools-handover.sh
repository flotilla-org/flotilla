#!/usr/bin/env bash
set -euo pipefail
# Host-side, lowest-level proof: real PTYs, daemon sockets, SCM_RIGHTS and
# redirected attachments; no Docker or live fleet. The tree's own Cleat
# owns this protocol-level scenario.
cd "${1:?usage: test-tools-handover.sh <tree>}"
.tools/bin/buck2 test //cleat:cleat--no-vt-test-transfer -- --test-arg handover_
.tools/bin/buck2 kill
