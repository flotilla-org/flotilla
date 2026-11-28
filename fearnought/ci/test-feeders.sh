#!/usr/bin/env bash
# CI runs this script for the feeder tests. Crew credentials can't change
# .github/workflows, so add each feeder's tests here, not in the workflow.
# Node 24 and Python 3.12 are installed; install a feeder's own packages here
# (for example `npm ci --prefix feeders/<name>`) before running its tests.
set -euo pipefail
cd "$(dirname "$0")/.."

node feeders/codex/test-codex-feeder.mjs
python3 feeders/claude-log/test-claude-to-events.py
# Against a scripted stand-in for the Agent SDK, so the SDK isn't installed.
node feeders/claude-sdk/test-claude-sdk-feeder.mjs

# fearnought-client against the real server running each feeder.
cargo test --locked -p fearnought --test feeders -- --ignored
