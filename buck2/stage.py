#!/usr/bin/env python3
"""Run a generator that expects the source tree around it, inside a genrule.

Wheelhouse's generators find their inputs from their own location or the
working directory (metagen reads <its dir>/../native/src; the shader script
writes beside its sources). A genrule hands this script its srcs ($SRCDIR) and
an output directory ($OUT); it lays the srcs out as a private tree in the
action's scratch directory, runs the command there, and copies the named
outputs to $OUT. Python, so one genrule serves bash and cmd.exe hosts.

  stage.py [--put SRC=TREEPATH]... [--mkdir DIR]... [--cwd DIR]
           [--env NAME=VALUE]... [--path NAME=PATH]... [--prepend-path DIR]...
           [--collect-root DIR] [--collect PATH]... -- CMD...

CMD, --cwd and --collect are tree-relative; {tree} in CMD expands to the
tree, {python} to this interpreter. --path makes PATH absolute before the
command runs in another directory; --prepend-path puts a directory, made
absolute, first on PATH.
"""
import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

parser = argparse.ArgumentParser()
parser.add_argument("--put", action="append", default=[], help="SRC=TREEPATH: copy a file into the tree")
parser.add_argument("--mkdir", action="append", default=[], help="tree-relative directory to create")
parser.add_argument("--cwd", default=".")
parser.add_argument("--env", action="append", default=[], help="NAME=VALUE for the command")
parser.add_argument("--path", action="append", default=[], help="NAME=PATH for the command, PATH made absolute")
parser.add_argument("--prepend-path", action="append", default=[], help="directory put first on PATH, made absolute")
parser.add_argument("--collect-root", default=".", help="tree-relative directory the --collect paths are relative to")
parser.add_argument("--collect", action="append", default=[], help="path copied to $OUT under the same name")
parser.add_argument("cmd", nargs=argparse.REMAINDER)
args = parser.parse_args()

out = Path(os.environ["OUT"]).resolve()
tree = Path(os.environ["BUCK_SCRATCH_PATH"]).resolve() / "tree"
if os.environ.get("SRCDIR"):
    shutil.copytree(os.environ["SRCDIR"], tree, symlinks=False, dirs_exist_ok=True)
tree.mkdir(parents=True, exist_ok=True)
for put in args.put:
    src, dst = put.split("=", 1)
    (tree / dst).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, tree / dst)
for d in args.mkdir:
    (tree / d).mkdir(parents=True, exist_ok=True)
env = dict(os.environ)
env.update(e.split("=", 1) for e in args.env)
for p in args.path:
    name, value = p.split("=", 1)
    env[name] = str(Path(value).resolve())
if args.prepend_path:
    env["PATH"] = os.pathsep.join([str(Path(d).resolve()) for d in args.prepend_path] + [env.get("PATH", "")])
cmd = [c.replace("{tree}", str(tree)).replace("{python}", sys.executable) for c in (args.cmd[1:] if args.cmd[:1] == ["--"] else args.cmd)]
result = subprocess.run(cmd, cwd=tree / args.cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
if result.returncode != 0:
    sys.stderr.write(result.stdout)
    sys.exit(result.returncode)
for path in args.collect:
    (out / path).parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(tree / args.collect_root / path, out / path)
