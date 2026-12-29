#!/usr/bin/env bash
# Installs the daily host sweep (host-sweep.sh) under systemd or launchd and
# starts one run. It replaces the cargo-sweep job earlier builds installed.
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
libexec_dir=${HOME:?}/.local/libexec/flotilla

install -d "$libexec_dir"
install -m 0755 "$repo_root/scripts/host-sweep.sh" "$libexec_dir/host-sweep.sh"

case $(uname -s) in
  Linux)
    unit_dir=${XDG_CONFIG_HOME:-"$HOME/.config"}/systemd/user
    install -d "$unit_dir"
    if [[ -e $unit_dir/flotilla-cargo-sweep-mtime.timer ]]; then
      systemctl --user disable --now flotilla-cargo-sweep-mtime.timer
      rm -f -- "${unit_dir:?}/flotilla-cargo-sweep-mtime.service" "${unit_dir:?}/flotilla-cargo-sweep-mtime.timer"
    fi
    install -m 0644 "$repo_root"/config/systemd/user/flotilla-host-sweep.{service,timer} "$unit_dir/"
    systemctl --user daemon-reload
    systemctl --user enable --now flotilla-host-sweep.timer
    systemctl --user start flotilla-host-sweep.service
    systemctl --user status --no-pager flotilla-host-sweep.timer
    ;;
  Darwin)
    agent_dir=$HOME/Library/LaunchAgents
    install -d "$agent_dir"
    if [[ -e $agent_dir/org.flotilla.cargo-sweep-mtime.plist ]]; then
      launchctl bootout "gui/$UID/org.flotilla.cargo-sweep-mtime" 2>/dev/null || true
      rm -f -- "${agent_dir:?}/org.flotilla.cargo-sweep-mtime.plist"
    fi
    install -m 0644 "$repo_root/config/launchd/org.flotilla.host-sweep.plist" "$agent_dir/"
    launchctl bootout "gui/$UID/org.flotilla.host-sweep" 2>/dev/null || true
    launchctl bootstrap "gui/$UID" "$agent_dir/org.flotilla.host-sweep.plist"
    launchctl kickstart -k "gui/$UID/org.flotilla.host-sweep"
    launchctl print "gui/$UID/org.flotilla.host-sweep"
    ;;
  *)
    echo "Unsupported operating system: $(uname -s)" >&2
    exit 1
    ;;
esac
rm -f -- "${libexec_dir:?}/cargo-sweep-support.sh" "${libexec_dir:?}/cargo-sweep-mtime.sh" "${libexec_dir:?}/prune-target.sh"

echo "Installed the daily host sweep. Its log:"
echo "  ${XDG_STATE_HOME:-"$HOME/.local/state"}/flotilla/host-sweep.log"
