#!/usr/bin/env python3
"""Compare the Mac's own window manager with rigging-window's (ADR 0015).

    tools/compare-mac-window-managers.py events HARNESS   # the same made-up input, event by event
    tools/compare-mac-window-managers.py ui APP [FLAG...]  # every macOS UI check, or those named
    tools/compare-mac-window-managers.py cost APP [--runs 5]  # frames, wake-ups and CPU, 25 s a run

HARNESS is //wheelhouse:mac-event-trace-harness, APP //wheelhouse:wheelhouse. The UI
checks' terminals need WHEELHOUSE_CLEAT_BIN, //cleat:cleat-bin-cleat.
Build the APP for `cost` with `-c flotilla.release=true`: in any other, the C is
optimized and the Rust is not, and it checks the types of each message to AppKit.

--background X,Y keeps everything it starts behind every other app's windows and away
from the keyboard and the clipboard, for a Mac someone is using. Choose a place where no
other window covers all of a 900x760 one with its bottom left there: a covered window
gets no frames from the display, which the checks and the counts need.

Exits with 1 if the two differ in more than what `events` lists as known.
"""

import argparse
import importlib.util
import os
import pathlib
import re
import shlex
import statistics
import subprocess
import sys
import tempfile
import time

LAYERS = ("cocoa", "rigging")
ROOT = pathlib.Path(__file__).resolve().parents[1]
LIMIT_SECONDS = 120


def layer_env(layer, background, extra=()):
    env = dict(os.environ, WHEELHOUSE_WINDOW_MANAGER=layer, **dict(extra))
    if background:
        env["WHEELHOUSE_WINDOW_BACKGROUND"] = background
    return env


def trace(harness, layer, background):
    """The trace as steps: a name, and its lines. It copies and pastes, and needs
    no window seen, so it always stays in the background."""
    out = subprocess.run([harness], env=layer_env(layer, background or "0,0"), check=True, timeout=LIMIT_SECONDS,
                         stdout=subprocess.PIPE, text=True).stdout
    steps = [("opened", [])]
    for line in out.splitlines():
        if line.startswith("- "):
            steps.append((line[2:], []))
        else:
            steps[-1][1].append(line)
    return steps


def settled(lines):
    """Lines without what is known to differ and changes nothing: a wake that
    comes with other events, or more than once, asks for the one frame they do."""
    events = [line for line in lines if not re.match(r"  Wakeup ", line)]
    others = any(re.match(r"  \w+ [-AB] key=", line) for line in events)
    return events + (["  a wake"] if len(events) != len(lines) and not others else [])


KNOWN = {
    "A has the keyboard": "rigging wakes for a window that gains the keyboard, so it draws as focused",
    "then B": "rigging wakes for a window that gains the keyboard, so it draws as focused",
    "then A again": "rigging wakes for a window that gains the keyboard, so it draws as focused",
    "back": "rigging wakes for a window that gains the keyboard, so it draws as focused",
    "the bare title bar": "rigging sends no release for a press that moved the window",
}


def events(args):
    traces = [trace(args.program, layer, args.background) for layer in LAYERS]
    unknown = 0
    if [name for name, _ in traces[0]] != [name for name, _ in traces[1]]:
        print("the layers took different steps")
        return 1
    for (name, cocoa), (_, rigging) in zip(*traces):
        if settled(cocoa) == settled(rigging):
            continue
        known = KNOWN.get(name)
        unknown += known is None
        print(f"{name}: {known or 'DIFFERS'}")
        for layer, lines in zip(LAYERS, (cocoa, rigging)):
            for line in settled(lines):
                print(f"    {layer:8}{line}")
    count = sum(len(lines) for _, lines in traces[0])
    print(f"{len(traces[0])} steps, {count} lines: {unknown} steps differ in a way not known")
    return 1 if unknown else 0


def runner():
    spec = importlib.util.spec_from_file_location("run_ui_diagnostics", ROOT / "ci/run-ui-diagnostics.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def check(runner, entry, app, layer, background, task_dir):
    prefix = os.path.join(task_dir, entry.get("prefix", ""))
    os.makedirs(prefix, exist_ok=True)
    fill = lambda text: text.replace(runner.TASK_DIR, task_dir).replace(runner.BINARY_WORD, app)
    argv = shlex.split(fill(runner.command_line(entry, "macos", app)))
    env = layer_env(layer, background, ((key, fill(value)) for key, value in entry.get("env", {}).items()))
    log = pathlib.Path(task_dir, "log")
    begin = time.monotonic()
    with open(log, "wb") as out, subprocess.Popen(argv, env=env, cwd=ROOT, stdout=out, stderr=out, start_new_session=True) as process:
        try:
            status = process.wait(timeout=LIMIT_SECONDS)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, 9)
            status = "timed out"
    failures = [line for line in log.read_text(errors="replace").splitlines() if re.search(r"\bFAIL(ED)?\b", line)]
    return status, failures, time.monotonic() - begin


def ui(args):
    module = runner()
    entries = module.for_os(module.load(module.DEFAULT_LIST), "macos")
    if args.flags:
        entries = [entry for entry in entries if entry.get("flag", entry.get("command")) in args.flags]
    differ = 0
    with tempfile.TemporaryDirectory(prefix="wh-compare-") as base:
        dirs = {layer: os.path.join(base, layer) for layer in LAYERS}
        for path in dirs.values():
            os.makedirs(path)
        for entry in entries:
            name = entry.get("flag") or entry["command"]
            name += "".join(f" {arg}" for arg in entry.get("args", []) if "task_dir" not in arg)
            results = [check(module, entry, args.program, layer, args.background, dirs[layer]) for layer in LAYERS]
            same = results[0][0] == results[1][0]
            differ += not same
            seconds = " and ".join(f"{result[2]:.0f} s" for result in results)
            print(f"{'same  ' if same else 'DIFFER'} {results[0][0]} {results[1][0]}  {name} ({seconds})", flush=True)
            for layer, (status, failures, _) in zip(LAYERS, results):
                for line in failures if status != 0 else []:
                    print(f"         {layer:8}{line[:200]}")
    print(f"{len(entries)} checks, {differ} differ")
    return 1 if differ else 0


def counts(app, layer, background):
    with tempfile.TemporaryDirectory(prefix="wh-compare-") as base:
        argv = [app, f"--user:{base}/user", f"--project:{base}/project", "--window_manager_diagnostics"]
        out = subprocess.run(argv, env=layer_env(layer, background), check=True, timeout=LIMIT_SECONDS,
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True).stdout
    if "visible=1" not in out:
        print(f"{layer}: the window was covered, so the display offered it no frames")
    phases = {}
    for line in out.splitlines():
        name, *fields = line.split()
        if fields and "=" not in name:
            phases[name] = {key: int(value) for key, value in (field.split("=") for field in fields)}
    return phases


def cost(args):
    runs = {layer: [] for layer in LAYERS}
    for _ in range(args.runs):
        for layer in LAYERS:
            runs[layer].append(counts(args.program, layer, args.background))
    outside = 0
    print(f"{args.runs} runs each: lowest-highest (median)")
    for phase, fields in runs["cocoa"][0].items():
        for field in fields:
            values = {layer: [run[phase][field] for run in runs[layer]] for layer in LAYERS}
            low, high = min(values["cocoa"]), max(values["cocoa"])
            median = statistics.median(values["rigging"])
            within = low <= median <= high
            outside += not within
            shown = "  ".join(f"{layer} {min(v)}-{max(v)} ({statistics.median(v):.0f})" for layer, v in values.items())
            print(f"{phase:18}{field:10}{shown}{'' if within else '  OUTSIDE'}")
    print(f"{outside} of rigging's medians lie outside cocoa's own spread")
    return 1 if outside else 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--background", metavar="X,Y")
    modes = parser.add_subparsers(dest="mode", required=True)
    for name, run in (("events", events), ("ui", ui), ("cost", cost)):
        mode = modes.add_parser(name)
        mode.set_defaults(run=run)
        mode.add_argument("program")
        if name == "ui":
            mode.add_argument("flags", nargs="*")
        if name == "cost":
            mode.add_argument("--runs", type=int, default=5)
    args = parser.parse_args()
    args.program = os.path.abspath(args.program)
    return args.run(args)


if __name__ == "__main__":
    sys.exit(main())
