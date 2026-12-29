#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
INSTALL_DIR="${CLEAT_INSTALL_DIR:-$HOME/.local}"
BIN_DIR="$INSTALL_DIR/bin"

# Ghostty is built with it and linked statically.
mkdir -p "$BIN_DIR"
(cd "$REPO_ROOT/.." && buck2/fetch-tools.sh && \
  .tools/bin/buck2 build --materializations all -c flotilla.release=true -c "flotilla.tree_commit=$(git rev-parse HEAD)" \
    //cleat:cleat-bin-cleat --out "$BIN_DIR/cleat")
echo "Installed cleat to $BIN_DIR/cleat"

# Install the cleat-sessions agent-skill adapter to both skill locations:
# ~/.claude/skills (Claude Code) and ~/.agents/skills (the agentskills.io
# shared dir that pi and codex read). The repo copy is canonical; this
# owns sync from here (decision log 2026-07-06).
SKILL_SRC="$REPO_ROOT/skills/cleat-sessions/SKILL.md"
if [[ -f "$SKILL_SRC" ]]; then
  for SKILLS_DIR in "$HOME/.claude/skills" "$HOME/.agents/skills"; do
    mkdir -p "$SKILLS_DIR/cleat-sessions"
    cp "$SKILL_SRC" "$SKILLS_DIR/cleat-sessions/SKILL.md"
    echo "Installed cleat-sessions skill to $SKILLS_DIR/cleat-sessions/"
  done
fi
