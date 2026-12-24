#!/usr/bin/env python3
"""Prism on DX12, drawn by WARP, Microsoft's software device, so a Windows
runner without a graphics card can run it (#5404). Linux and macOS cannot
check naga's HLSL or wgpu's DX12 code; a fault there smeared every moving
view until #5401.

    check-dx12.py visual <visual example> [visual's arguments...]
    check-dx12.py gpu <prism-world unit tests>

Shaders compile with DXC from the Windows SDK, not FXC: about 12 s a
renderer against 150 s, and FXC is not what Prism targets.
"""
import glob
import os
import shutil
import subprocess
import sys
import tempfile

WARP = "Microsoft Basic Render Driver"


def dxc_dir():
    """A directory with dxcompiler.dll and dxil.dll, which wgpu loads through
    the search path: DXC_DIR, or the newest Windows SDK's."""
    if os.environ.get("DXC_DIR"):
        return os.environ["DXC_DIR"]
    kits = os.path.join(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"), "Windows Kits", "10", "bin")
    found = [d for d in glob.glob(os.path.join(kits, "10.*", "x64")) if os.path.isfile(os.path.join(d, "dxcompiler.dll"))]
    found.sort(key=lambda d: tuple(int(p) for p in os.path.basename(os.path.dirname(d)).split(".")))
    return found[-1] if found else None


def visual(exe, args):
    out = tempfile.mkdtemp()
    try:
        run = os.path.join(out, "run")
        status = subprocess.run([exe, run, *args], env=dict(os.environ, WGPU_ADAPTER_NAME=WARP)).returncode
        report = os.path.join(run, "report.md")
        text = open(report, encoding="utf-8").read() if os.path.isfile(report) else ""
        # The report names the device that drew the views: only WARP counts.
        if not any(line.startswith(f"- Drawn by: {WARP} ") for line in text.splitlines()):
            print(f"check-dx12.py: the views were not drawn by {WARP}", file=sys.stderr)
            print("\n".join(text.splitlines()[:20]), file=sys.stderr)
            return 1
        for line in text.splitlines():
            if line.startswith("- Precompiled DXIL: "):
                print(line[2:])
        if status:
            for line in text.splitlines():
                if line.startswith("| ") and not line.rstrip().endswith("| ok |") and not line.startswith(("| View", "| ---")):
                    print(line, file=sys.stderr)
        return status
    finally:
        shutil.rmtree(out, ignore_errors=True)


def gpu(exe):
    # The GPU tests take the default adapter, so they run on WARP only where
    # Windows has no graphics card: every display adapter must be Microsoft's
    # own (the basic display, Hyper-V's or remote display).
    names = subprocess.run(
        ["powershell.exe", "-NoProfile", "-Command", "(Get-CimInstance Win32_VideoController).Name"],
        capture_output=True, text=True, check=True,
    ).stdout.split("\n")
    cards = [n.strip() for n in names if n.strip() and not n.strip().startswith("Microsoft ")]
    if cards:
        print(f"check-dx12.py: the GPU tests would not run on {WARP}: this machine has {', '.join(cards)}", file=sys.stderr)
        return 1
    # render:: leaves out meter::gpu_meter, and race_test is skipped: both
    # expect a graphics card's speed (prism/targets.bzl says how).
    return subprocess.run([exe, "--ignored", "--test-threads=1", "render::", "--skip", "render::race_test"]).returncode


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ("visual", "gpu"):
        sys.exit(__doc__)
    directory = dxc_dir()
    if not directory or not os.path.isfile(os.path.join(directory, "dxcompiler.dll")):
        sys.exit("check-dx12.py: no dxcompiler.dll in the Windows SDK; set DXC_DIR to a directory with dxcompiler.dll and dxil.dll")
    os.environ["PATH"] = directory + os.pathsep + os.environ["PATH"]
    os.environ["WGPU_BACKEND"] = "dx12"
    os.environ["WGPU_DX12_COMPILER"] = "dxc"
    mode, exe, args = sys.argv[1], sys.argv[2], sys.argv[3:]
    return visual(exe, args) if mode == "visual" else gpu(exe)


if __name__ == "__main__":
    sys.exit(main())
