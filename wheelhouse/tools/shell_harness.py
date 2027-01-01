#!/usr/bin/env python3
"""The translation unit of a headless shell harness: the production
amalgamation (native/src/uishell/uishell_main.c) with its entry point replaced
by a test's, so the command routing and UI collaborators stay real.

    shell_harness.py docking_integration|state_behaviour|frame_loop|terminal_size OUT

writes the harness's source to OUT; Buck compiles it (native_checks.bzl's
docking-integration-harness, state-behaviour-harness, frame-loop-harness and
terminal-size-harness).
"""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
HARNESSES = {
    'docking_integration': 'shell/tests/docking_integration.c',
    'state_behaviour': 'uishell/tests/state_behaviour.c',
    'frame_loop': 'shell/tests/frame_loop.c',
    'terminal_size': 'uishell/tests/terminal_size.c',
}


def harness_source(name):
    test = HARNESSES[name]
    main = (ROOT / 'native/src/uishell/uishell_main.c').read_text()
    prefix = main[:main.index('internal void\nentry_point(CmdLine *cmd_line)')]
    arena_table_definition = '#define ARENA_TABLE_DEBUG BUILD_DEBUG'
    assert arena_table_definition in prefix, 'production arena table definition changed; review the capped harness boundary'
    # The debug arena table's 256 GiB reservation exceeds the native 8 GiB cap.
    prefix = prefix.replace(arena_table_definition, '#define ARENA_TABLE_DEBUG 0')
    prefix = re.sub(r'^#include "uishell/[^"]*diagnostics.c"\n', '', prefix, flags=re.M)
    return prefix + f'\n#include "{test}"\n'


if __name__ == '__main__':
    if len(sys.argv) != 3 or sys.argv[1] not in HARNESSES:
        sys.exit(__doc__)
    Path(sys.argv[2]).write_text(harness_source(sys.argv[1]))
