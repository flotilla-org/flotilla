#!/usr/bin/env python3
"""Run a script_test's command (buck2/script_test/defs.bzl).

  run.py --cwd DIR [--env NAME=VALUE]... [--path DIR]... -- CMD...

Buck runs this from the tree's root and passes the artifacts the target's
macros named as root-relative paths (buck-out/...); they are made absolute
here, in CMD, in each --env value and in each --path directory (put first
on PATH, in order), so the command may run in DIR. {python}
in CMD becomes this interpreter.

Python rather than a shell script: on Windows the prelude would run a shell
script as a batch file (#4993).
"""
import os
import subprocess
import sys


def absolute(value, root):
    """A root-relative artifact path as an absolute one; anything else as it
    is. Buck's macros may expand to several space-separated paths."""
    if " " in value:
        return " ".join(absolute(part, root) for part in value.split(" "))
    if value.replace("\\", "/").startswith("buck-out/"):
        return os.path.join(root, value)
    return value


def main(argv):
    root = os.getcwd()
    cwd = "."
    env = dict(os.environ)
    path = []
    while argv and argv[0] != "--":
        flag, value, argv = argv[0], argv[1], argv[2:]
        if flag == "--cwd":
            cwd = value
        elif flag == "--env":
            name, _, setting = value.partition("=")
            env[name] = absolute(setting, root)
        elif flag == "--path":
            path.append(absolute(value, root))
        else:
            sys.exit(f"run.py: unknown flag {flag}")
    cmd = [absolute(arg, root).replace("{python}", sys.executable) for arg in argv[1:]]
    if not cmd:
        sys.exit(__doc__)
    if path:
        env["PATH"] = os.pathsep.join(path + [env.get("PATH", "")])
    if sys.platform == "win32":
        _console_as_in_a_shell()
    # The null device rather than whatever Buck left as standard input; the
    # output stays on Buck's pipes (descriptors 1 and 2, which a console
    # allocated above does not replace).
    return subprocess.call(cmd, cwd=os.path.join(root, cwd), env=env, stdin=subprocess.DEVNULL, stdout=1, stderr=2)


def _console_as_in_a_shell():
    """Buck's daemon runs a test with no console and in a new process group.
    A shell step has a console, which the tests' console programs (PowerShell,
    batch wrappers) share instead of each opening its own, and Ctrl+C on.
    Give the test a hidden console of its own and turn Ctrl+C back on: a new
    process group has it off, for every process the group starts."""
    import ctypes

    kernel = ctypes.windll.kernel32
    user = ctypes.windll.user32
    if not kernel.GetConsoleWindow() and kernel.AllocConsole():
        user.ShowWindow(kernel.GetConsoleWindow(), 0)  # SW_HIDE
    kernel.SetConsoleCtrlHandler(None, False)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
