#!/usr/bin/env bash
# Prism on DX12, drawn by WARP, Microsoft's software device, so a Windows
# runner without a graphics card can run it (#5404). Linux and macOS cannot
# check naga's HLSL or wgpu's DX12 code; a fault there smeared every moving
# view until #5401.
#
#   check-dx12.sh visual <visual example> [--only <group>]
#   check-dx12.sh gpu <prism-world unit tests>
#
# Shaders compile with DXC from the Windows SDK, not FXC: about 12 s a
# renderer against 150 s, and FXC is not what Prism targets.
set -euo pipefail

mode="$1"
exe="$2"
shift 2

# wgpu loads dxcompiler.dll (and dxil.dll beside it) through the search path.
if [[ -z "${DXC_DIR:-}" ]]; then
  kits="/c/Program Files (x86)/Windows Kits/10/bin"
  DXC_DIR="$(ls -d "$kits"/10.*/x64 2>/dev/null | sort -V | while read -r d; do [[ -f "$d/dxcompiler.dll" ]] && echo "$d"; done | tail -1)"
fi
if [[ -z "$DXC_DIR" || ! -f "$DXC_DIR/dxcompiler.dll" ]]; then
  echo "check-dx12.sh: no dxcompiler.dll in the Windows SDK; set DXC_DIR to a directory with dxcompiler.dll and dxil.dll" >&2
  exit 1
fi
export PATH="$DXC_DIR:$PATH"
export WGPU_BACKEND=dx12 WGPU_DX12_COMPILER=dxc
warp="Microsoft Basic Render Driver"

case "$mode" in
  visual)
    export WGPU_ADAPTER_NAME="$warp"
    out="$(mktemp -d)/run"
    status=0
    "$exe" "$out" "$@" || status=$?
    trap 'rm -rf "$(dirname "$out")"' EXIT
    # The report names the device that drew the views: only WARP counts.
    if ! grep -q "^- Drawn by: $warp " "$out/report.md" 2>/dev/null; then
      echo "check-dx12.sh: the views were not drawn by $warp" >&2
      [[ -f "$out/report.md" ]] && head -20 "$out/report.md" >&2
      exit 1
    fi
    if (( status )); then
      grep '^| ' "$out/report.md" | grep -v ' | ok |$' >&2 || true
    fi
    exit "$status"
    ;;
  gpu)
    # The GPU tests take the default adapter, so they run on WARP only where
    # Windows has no graphics card: every display adapter must be Microsoft's
    # own (the basic display, Hyper-V's or remote display).
    cards="$(powershell.exe -NoProfile -Command '(Get-CimInstance Win32_VideoController).Name' | tr -d '\r' | grep -v '^Microsoft ' || true)"
    if [[ -n "$cards" ]]; then
      echo "check-dx12.sh: the GPU tests would not run on $warp: this machine has $cards" >&2
      exit 1
    fi
    # Two expect a graphics card's speed: render::race_test ran over 30
    # minutes on WARP, and meter::gpu_meter's second case needs frames every
    # 16 ms and got 5 samples of 30.
    exec "$exe" --ignored --test-threads=1 render:: --skip render::race_test
    ;;
  *)
    echo "check-dx12.sh: unknown mode $mode" >&2
    exit 2
    ;;
esac
