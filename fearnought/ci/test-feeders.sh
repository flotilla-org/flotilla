#!/usr/bin/env bash
# The feeder tests, as `buck2 test //fearnought:feeder-tests` runs them
# (targets.bzl). Add each feeder's tests here. Node 24 and Python 3.12 are on
# PATH; install a feeder's own packages here (for example
# `npm ci --prefix feeders/<name>`) before running its tests.
#
# FEEDERS_TEST is the Buck-built feeders integration test
# (//fearnought:fearnought-test-feeders), and CARGO_BIN_EXE_fearnought-test-feeder
# the test feeder it reads as it runs.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${FEEDERS_TEST:?run as buck2 test //fearnought:feeder-tests}"

node feeders/codex/test-codex-feeder.mjs
# Against recordings of OpenCode, and a scripted harness of its own.
node feeders/acp/test-acp-feeder.mjs
python3 feeders/claude-log/test-claude-to-events.py
# Against a scripted stand-in for the Agent SDK, so the SDK isn't installed.
node feeders/claude-sdk/test-claude-sdk-feeder.mjs

# fearnought-client against the real server running each feeder.
"$FEEDERS_TEST" --ignored
