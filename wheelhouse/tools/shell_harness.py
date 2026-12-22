#!/usr/bin/env python3
"""The translation unit of a headless shell harness: the production
amalgamation (native/src/uishell/uishell_main.c) with its entry point replaced
by a test's, so the command routing and UI collaborators stay real.

    shell_harness.py docking_integration|state_behaviour OUT

writes the harness's source to OUT; Buck compiles it (targets.bzl's
docking-integration-harness and state-behaviour-harness), and
tools/test-docking-integration.py and tools/test-state-behaviour.py import
harness_source() to compile it themselves after native/build.sh.
"""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
# Each harness's test file, and whether the WM client rectangle is the
# harness's own (docking integration's OS fault boundary).
HARNESSES = {
    'docking_integration': ('shell/tests/docking_integration.c', True),
    'state_behaviour': ('uishell/tests/state_behaviour.c', False),
}


def harness_source(name):
    test, intercept_client_rect = HARNESSES[name]
    main = (ROOT / 'native/src/uishell/uishell_main.c').read_text()
    prefix = main[:main.index('internal void\nentry_point(CmdLine *cmd_line)')]
    arena_table_definition = '#define ARENA_TABLE_DEBUG BUILD_DEBUG'
    assert arena_table_definition in prefix, 'production arena table definition changed; review the capped harness boundary'
    # The debug arena table's 256 GiB reservation exceeds the native 8 GiB cap.
    prefix = prefix.replace(arena_table_definition, '#define ARENA_TABLE_DEBUG 0')
    prefix = re.sub(r'^#include "uishell/[^"]*diagnostics.c"\n', '', prefix, flags=re.M)
    if intercept_client_rect:
        prefix = prefix.replace('#include "shell/shell_inc.c"', '''
internal Rng2F32 integration_client_rect(WM_Window window);
#define wm_client_rect_from_window integration_client_rect
#include "shell/shell_inc.c"
#undef wm_client_rect_from_window
''')
    return prefix + f'\n#include "{test}"\n'


if __name__ == '__main__':
    if len(sys.argv) != 3 or sys.argv[1] not in HARNESSES:
        sys.exit(__doc__)
    Path(sys.argv[2]).write_text(harness_source(sys.argv[1]))
