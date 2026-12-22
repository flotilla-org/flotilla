#!/usr/bin/env python3
"""Fail when committed generated sources differ from freshly generated ones.

    check-generated.py --built DIR [SUBDIR...]   # DIR laid out as native/src (//wheelhouse:generated)
    check-generated.py                           # against what the last native build wrote in place

With --built, every committed generated file under native/src (or under the
SUBDIRs named, relative to native/src) must match DIR's copy byte for byte,
and DIR must hold no file there that the tree lacks; Buck's tests
(checks.bzl's shaders-match, native_checks.bzl's generated-sources) run it so.
Without it, it asks Git, after a build that regenerated in place. Metagen
output is only rewritten by `native\\build wheelhouse meta` (Windows); metagen
walks native/src/ in directory order, so Windows is the reference platform for
it. Every build rewrites the embedded sidebar fixture.
"""
import argparse
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / 'native/src'
PATHSPEC = [':(glob)native/src/**/generated/**']
HINT = ('Generated sources are out of date; commit the regenerated files '
        '(`buck2 build //wheelhouse:generated --out wheelhouse/native/src`, or '
        '`native\\build wheelhouse meta` on Windows).')


def generated_files(root, subdirs):
    """root's generated files, by their path under it, within `subdirs`."""
    names = {path.relative_to(root).as_posix() for path in root.glob('**/generated/**/*') if path.is_file()}
    return {name for name in names if not subdirs or any(name.startswith(d.rstrip('/') + '/') for d in subdirs)}


def against(built, subdirs):
    fresh, tree = generated_files(built, subdirs), generated_files(SRC, subdirs)
    problems = [f'not committed: native/src/{name}' for name in sorted(fresh - tree)]
    problems += [f'no longer generated: native/src/{name}' for name in sorted(tree - fresh)]
    problems += [f'differs: native/src/{name}' for name in sorted(fresh & tree)
                 if (built / name).read_bytes() != (SRC / name).read_bytes()]
    for problem in problems:
        print(problem)
    if not fresh:
        problems.append(f'nothing generated under {built}')
        print(problems[-1])
    return problems


def in_place():
    changed = subprocess.run(['git', 'diff', '--stat', '--exit-code', '--', *PATHSPEC], cwd=ROOT)
    untracked = subprocess.run(['git', 'ls-files', '--others', '--exclude-standard', '--', *PATHSPEC],
                               cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip()
    if untracked:
        print('Untracked generated files:\n' + untracked)
    return changed.returncode != 0 or untracked


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--built', type=Path, help='freshly generated sources, laid out as native/src')
    parser.add_argument('subdirs', nargs='*', help='with --built: only these directories under native/src')
    args = parser.parse_args()
    if args.subdirs and not args.built:
        parser.error('SUBDIR needs --built')
    if against(args.built.resolve(), args.subdirs) if args.built else in_place():
        print(HINT, file=sys.stderr)
        return 1
    count = len(generated_files(SRC, args.subdirs))
    print(f'Generated sources match the committed copies ({count} files).')
    return 0


if __name__ == '__main__':
    sys.exit(main())
