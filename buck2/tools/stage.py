#!/usr/bin/env python3
"""Run a generator that expects the source tree around it (#4863).

Wheelhouse's generators find their inputs from their own location or the
working directory (metagen reads <its dir>/../native/src, the shader script
writes beside its sources). A genrule hands this script its srcs ($SRCDIR) and
an output directory ($OUT); it lays the srcs out as a private tree in the
action's scratch directory, runs the command there, and copies the named
outputs back. Plain Python, so one genrule serves bash and cmd.exe hosts.

  stage.py [--put SRC=TREEPATH]... --cwd DIR [--collect PREFIX]... -- CMD...

CMD and --cwd are relative to the tree; {tree} in CMD expands to it and
{python} to this interpreter.
"""
import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--put", action="append", default=[], help="SRC=TREEPATH: copy a file into the tree")
parser.add_argument("--mkdir", action="append", default=[], help="tree-relative dir to create")
parser.add_argument("--cwd", default=".")
parser.add_argument("--collect", action="append", default=[], help="tree-relative path copied to $OUT under the same name")
parser.add_argument("--collect-root", default=".", help="tree-relative dir the --collect paths are relative to")
parser.add_argument("--collect-into", default=None, help="tree-relative dir whose contents become $OUT")
parser.add_argument("--env", action="append", default=[], help="NAME=VALUE for the command")
parser.add_argument("cmd", nargs=argparse.REMAINDER)
args = parser.parse_args()

out = Path(os.environ["OUT"]).resolve()
tree = Path(os.environ["BUCK_SCRATCH_PATH"]).resolve() / "tree"
shutil.copytree(os.environ["SRCDIR"], tree, symlinks=False, dirs_exist_ok=True)
for put in args.put:
    src, dst = put.split("=", 1)
    (tree / dst).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, tree / dst)
for d in args.mkdir:
    (tree / d).mkdir(parents=True, exist_ok=True)
env = dict(os.environ)
env.update(e.split("=", 1) for e in args.env)
cmd = [c.replace("{tree}", str(tree)).replace("{python}", sys.executable) for c in (args.cmd[1:] if args.cmd[:1] == ["--"] else args.cmd)]
result = subprocess.run(cmd, cwd=tree / args.cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
if result.returncode != 0:
    sys.stderr.write(result.stdout)
    sys.exit(result.returncode)
if args.collect_into:
    shutil.copytree(tree / args.collect_into, out, dirs_exist_ok=True)
for path in args.collect:
    (out / path).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(tree / args.collect_root / path, out / path)
