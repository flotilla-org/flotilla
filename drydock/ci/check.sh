#!/bin/sh
# Requires openssh-client + openssh-server.
# DRYDOCK_TEST_SSHD can select an sshd outside /usr/sbin/sshd.
set -eu
cd "$(dirname "$0")/.."
cd ..
buck2/fetch-tools.sh
PATH="$PWD/.tools/bin:$PATH"
buck2/lint.py fmt //drydock:
buck2/lint.py clippy //drydock:
# The TypeScript host's checks are among them (targets.bzl).
buck2 test //drydock:
