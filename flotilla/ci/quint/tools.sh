#!/usr/bin/env bash
# Runs a Quint quick-tier command with the tools Buck pins (toolchains//quint, used by the
# quint-* targets in flotilla/targets.bzl):
#   QUINT     the quint binary
#   JRE       a Java runtime's home
#   APALACHE  Apalache's distribution (lib/apalache.jar, which also holds TLC)
# Buck hands genrules paths relative to their working directory, so each is made absolute
# before the command changes directory.
# Usage: ci/quint/tools.sh COMMAND [ARGUMENT...]
set -euo pipefail
absolute() { (cd "$(dirname "$1")" && printf '%s/%s\n' "$PWD" "$(basename "$1")"); }
quint=$(absolute "${QUINT:?name the quint binary}")
jre=$(absolute "${JRE:?name a Java runtime home}")
apalache=$(absolute "${APALACHE:?name the Apalache distribution}")
export PATH="$(dirname "$quint"):$jre/bin:$PATH"
export APALACHE_JAR="$apalache/lib/apalache.jar"
exec "$@"
