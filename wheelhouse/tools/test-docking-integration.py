#!/usr/bin/env python3
"""Compile real shell command/drag/restore code with an OS fault boundary.

Pass the built the core and Cleat library directories; no display is required.
The fault boundary is the stub window manager's window size; parser, settings, mounts, renderer, commands and checker
remain real linked collaborators.
Debug assertions stay enabled. Only the debug arena inspection table is
excluded: its 256 GiB virtual reservation exceeds the native 8 GiB cap.
Buck builds the same harness (//wheelhouse:docking-integration); this compiles
it after native/build.sh. --harness frame_loop runs the frame loop's rules
(//wheelhouse:frame-loop) instead.
"""
import argparse
import os
from pathlib import Path
import shlex
import subprocess
import sys

from shell_embed import shell_embed_object
from shell_harness import harness_source

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / 'build'
BUILD.mkdir(exist_ok=True)
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('core_lib', type=Path)
parser.add_argument('cleat_lib', type=Path)
parser.add_argument('--core-include', type=Path,
                    default=ROOT/'crates/wheelhouse-ffi/include')
parser.add_argument('--cleat-include', type=Path, nargs='+',
                    default=[Path(os.environ.get('WHEELHOUSE_CLEAT_DIR', ROOT.parent/'cleat'))/'crates'/crate/'include'
                             for crate in ('cleat', 'cleat-client')])
parser.add_argument('--harness', choices=['docking_integration', 'frame_loop'], default='docking_integration')
args = parser.parse_args()
andamento = args.core_lib.resolve()
cleat = args.cleat_lib.resolve()
source = BUILD / f'{args.harness}.c'
source.write_text(harness_source(args.harness))
# binnacle.h, for the table View (#506).
BINNACLE_INCLUDE = subprocess.check_output([sys.executable, str(ROOT/'tools/binnacle-include.py')], text=True).strip()
compiler = shlex.split(os.environ.get('CC', 'clang'))
command = compiler + [
    # Keep debug assertions; the generated prefix excludes arena inspection only.
    '-g', '-O0', '-D_GNU_SOURCE', '-DBUILD_DEBUG=1', '-DNO_ASYNC=1',
    '-DWM_STUB=1', '-DR_BACKEND=0', '-DFP_BACKEND=0', '-ffunction-sections', '-fdata-sections',
    '-Wno-initializer-overrides', '-Wno-unused-value',
    '-Wno-incompatible-pointer-types-discards-qualifiers',
    '-I'+str(ROOT/'native/src'), '-I'+str(args.core_include.resolve()), '-I'+str(ROOT/'crates/wheelhouse-ingress/include'), '-I'+BINNACLE_INCLUDE,
    *('-I'+str(path.resolve()) for path in args.cleat_include), str(source), str(shell_embed_object(compiler)),
    '-L'+str(andamento), '-lwheelhouse_ffi', '-lwheelhouse_ingress', '-Wl,-rpath,'+str(andamento),
    '-L'+str(cleat), '-lcleat', '-Wl,-rpath,'+str(cleat), '-lpthread', '-lm', '-ldl',
    '-Wl,--gc-sections', '-o', str(BUILD/args.harness)]
subprocess.run(command, check=True)
for look in ('cards', 'classic') if args.harness == 'docking_integration' else ('cards',):
    subprocess.run([str(BUILD/args.harness), '--async_thread_count:1', '--look:' + look], cwd=ROOT, check=True, timeout=45)
