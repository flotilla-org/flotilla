#!/usr/bin/env python3
"""Show where a Buck2 build's time went (#5028).

    buck2/timing.py --since EPOCH [--log-dir DIR] [--copy-to DIR] [--summary FILE]

For each Buck2 build or test command's event log: its command line, how many
actions ran locally and how many came from the action cache, and its critical
path (`buck2 log critical-path`). Then the slowest actions over all of them
(`buck2 log what-ran`), the twenty slowest first.

The logs are every build and test event log under buck-out/v2/log/ written
since EPOCH (seconds since the epoch), or every event log in --log-dir written
since then. Buck keeps only its last dozen logs, so a caller that runs more
commands than that has each write one there too (`--event-log PATH`). --copy-to copies each log into DIR, to
upload or keep beside a build's own log; `buck2 log critical-path <log>`
reads one back anywhere. --summary appends a Markdown table of the slowest
actions to FILE (GitHub's $GITHUB_STEP_SUMMARY).

--cache shows instead, one row a command, what the action cache gave it: its
actions, how many came from the cache, what was read from it, the average and
the peak download speed, and the time. With BUCK2_CACHE_WRITES=true in the
environment (buck2/action-cache, for a job that may write to the shared cache)
it also counts what the commands stored there, and warns when they ran actions
and stored none (#5380).

Run it from the tree's root with buck2 on PATH. It reports and never fails a
build: a log it cannot read is named and skipped.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

LOG_DIR = Path("buck-out") / "v2" / "log"
# buck-out/v2/log/<time>_<command>_<uuid>_events.pb.zst
COMMANDS = ("build", "test")


def buck2():
    found = shutil.which("buck2") or shutil.which(str(Path(".tools") / "bin" / "buck2"))
    if not found:
        sys.exit("timing: buck2 is not on PATH")
    return found


def run(*args):
    result = subprocess.run([buck2(), *args], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if result.returncode != 0:
        raise RuntimeError(result.stderr.strip().splitlines()[-1] if result.stderr.strip() else f"exit {result.returncode}")
    return result.stdout


def logs_since(log_dir, since):
    """Buck's own build and test logs, or every log in a directory of `--event-log` files."""
    if not log_dir.is_dir():
        return []
    found = []
    for path in log_dir.iterdir():
        if log_dir == LOG_DIR:
            parts = path.name.split("_")
            ours = len(parts) >= 4 and parts[1] in COMMANDS and "_events." in path.name
        else:
            ours = path.name.endswith(".pb.zst")
        if ours and path.stat().st_mtime >= since:
            found.append(path)
    return sorted(found, key=lambda p: p.stat().st_mtime)


def seconds(text):
    """'0.1s', '31.4s', '2:44.8s', '1:02:03.4s' as seconds: how Buck2's log writes a
    duration, hours and minutes before colons. Anything else is an error, since a
    part read wrong is a wrong time that looks right (#5494)."""
    if not text:
        return 0.0
    if not re.fullmatch(r"(\d+:){0,2}\d+(\.\d+)?s", text):
        raise ValueError(f"not a duration Buck2 writes: {text!r}")
    total = 0.0
    for part in text[:-1].split(":"):
        total = total * 60 + float(part)
    return total


def actions(log):
    """Each action the log's command ran or took from the cache: (seconds, executor, identity)."""
    out = []
    for line in run("log", "what-ran", "--format", "json", str(log)).splitlines():
        if not line.strip():
            continue
        entry = json.loads(line)
        executor = (entry.get("reproducer") or {}).get("executor", "?")
        out.append((seconds(entry.get("duration")), executor, entry.get("identity", "?")))
    return out


def cache_row(command, summary):
    """What the cache gave one command, from `buck2 log summary`'s text."""
    def field(name):
        found = re.search(rf"^ *- {name}: *(.+)$", summary, re.MULTILINE)
        return found.group(1).strip() if found else "0"
    cached, ran = int(field("Cached actions")), int(field("Local actions"))
    share = f" ({100 * cached // (cached + ran)}%)" if cached else ""
    speed = re.search(r"Download Speed\n *- Average: *(\S+)\n *- Peak: *(\S+)", summary)
    speed = " / ".join(speed.groups()) if speed else ""
    return f"| {command} | {cached + ran} | {cached}{share} | {field('RE downloaded')} | {speed} | {field('Duration')} |"


def cache_table(logs):
    rows = []
    for log in logs:
        try:
            rows.append(cache_row(log.name.split("_")[1], run("log", "summary", str(log))))
        except (RuntimeError, IndexError) as error:
            print(f"timing: cannot read {log}: {error}")
    return "\n".join(["#### The action cache", "", "| command | actions | from the cache | read from it | average / peak download | time |",
                      "|---|---:|---:|---:|---:|---:|", *rows])


# The actions whose storing the prelude leaves to `buck2.default_allow_cache_upload`.
# A build that left the cache (buck2/cache_guard.py) ran them without that set, so
# Buck's own word, `allows_cache_upload`, says no for each. Others, Clippy's among
# them, are never stored.
STORABLE = ("rustc", "deps", "buildscript", "http_archive", "git_fetch")


def stored(lines):
    """Of the actions an event log (`buck2 log show`'s lines) says ran here and
    passed: how many the cache could have been given, and how many it was."""
    could = were = 0
    for line in lines:
        if '"cache_upload_result"' not in line:
            continue
        span = json.loads(line).get("Event", {}).get("data", {}).get("SpanEnd", {})
        action = (span.get("data") or {}).get("ActionExecution") or {}
        # ACTION_EXECUTION_KIND_LOCAL; UPLOAD_RESULT_UPLOADED (buck2's data.proto).
        if action.get("execution_kind") != 1 or action.get("failed"):
            continue
        if action.get("allows_cache_upload") or (action.get("name") or {}).get("category") in STORABLE:
            could += 1
            were += action.get("cache_upload_result") == 1
    return could, were


def stored_line(logs):
    """What the job's commands stored, and whether that is worth a warning."""
    could = were = 0
    for log in logs:
        try:
            counts = stored(run("log", "show", str(log)).splitlines())
        except (RuntimeError, ValueError) as error:
            print(f"timing: cannot read {log}: {error}")
            continue
        could, were = could + counts[0], were + counts[1]
    if could and not were:
        return f"Shared action cache: this job may write to it, ran {could} actions it could have stored, and stored none.", True
    return f"Stored in the shared action cache: {were} of the {could} actions run here that it takes.", False


def critical_path(log):
    out = run("log", "critical-path", "--format", "json", str(log))
    return render_critical_path([json.loads(line) for line in out.splitlines() if line.strip()])


def render_critical_path(nodes):
    """A critical path's lines: its actions of a tenth of a second or more, in
    order, then the time the path spent in each other kind of node (loading,
    analysis, the gaps where it waited)."""
    if not nodes:
        return ["(empty)"]
    end = max((n.get("start_offset") or 0) + (n.get("total_duration") or 0) for n in nodes)
    other = {}
    lines = []
    for node in nodes:
        total = (node.get("total_duration") or 0) / 1e6
        if node.get("kind") == "action":
            if total >= 0.1:
                kind = (node.get("execution_kind") or "").replace("ACTION_EXECUTION_KIND_", "").lower()
                reused = " (reused)" if node.get("reused") else ""
                lines.append(f"{(node.get('start_offset') or 0) / 1e6:8.1f}s {total:8.1f}s  {kind:<12} "
                             f"{node.get('category', '')} {node.get('identifier', '')}  {node.get('name', '')}{reused}")
            else:
                other["short actions"] = other.get("short actions", 0) + total
        else:
            other[node.get("kind", "?")] = other.get(node.get("kind", "?"), 0) + total
    # The path's gaps: a node waiting on Buck (its scheduler, a free core) rather than running.
    other["waiting"] = other.get("waiting", 0) + max(0.0, end / 1e6 - sum((n.get("total_duration") or 0) / 1e6 for n in nodes))
    head = f"critical path {end / 1e6:.1f}s; start, duration, execution, action:"
    rest = ", ".join(f"{kind} {total:.1f}s" for kind, total in sorted(other.items(), key=lambda kv: -kv[1]) if total >= 0.05)
    return [head, *lines, f"off the actions above: {rest or 'nothing'}"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--since", type=float, required=True, help="every build and test log written since EPOCH")
    parser.add_argument("--log-dir", type=Path, default=LOG_DIR)
    parser.add_argument("--copy-to", type=Path)
    parser.add_argument("--summary", type=Path)
    parser.add_argument("--cache", action="store_true")
    args = parser.parse_args()

    logs = logs_since(args.log_dir, args.since)
    if not logs:
        print("timing: no Buck2 build or test ran")
        return

    if args.cache:
        table = cache_table(logs)
        print(table)
        if os.environ.get("BUCK2_CACHE_WRITES") == "true":
            line, warn = stored_line(logs)
            print(f"::warning::{line}" if warn and os.environ.get("GITHUB_ACTIONS") else line)
            table += f"\n\n{line}"
        if args.summary:
            with open(args.summary, "a", encoding="utf-8") as summary:
                summary.write(f"\n{table}\n")
        return

    every = []
    for log in logs:
        print(f"::group::Buck2 timing: {log.name}" if os.environ.get("GITHUB_ACTIONS") else f"== {log.name}")
        try:
            print(run("log", "cmd", str(log)).strip())
            ran = actions(log)
            kinds = {}
            for _, executor, _ in ran:
                kinds[executor] = kinds.get(executor, 0) + 1
            print("actions: " + (", ".join(f"{n} {k.lower()}" for k, n in sorted(kinds.items())) or "none"))
            every += ran
            print("\n".join(critical_path(log)))
        except (RuntimeError, ValueError) as error:
            print(f"timing: cannot read {log}: {error}")
        if os.environ.get("GITHUB_ACTIONS"):
            print("::endgroup::")

    slowest = sorted(every, key=lambda a: a[0], reverse=True)[:20]
    print(f"Slowest {len(slowest)} of {len(every)} actions:")
    for duration, executor, identity in slowest:
        print(f"{duration:9.1f}s  {executor:<12} {identity}")

    if args.summary:
        with open(args.summary, "a", encoding="utf-8") as summary:
            summary.write(f"\n#### Slowest {len(slowest)} of {len(every)} Buck2 actions\n\n| s | executor | action |\n|---:|---|---|\n")
            for duration, executor, identity in slowest:
                summary.write(f"| {duration:.1f} | {executor} | `{identity}` |\n")

    if args.copy_to:
        args.copy_to.mkdir(parents=True, exist_ok=True)
        for log in logs:
            if log.is_file():
                shutil.copy2(log, args.copy_to / log.name)
        print(f"timing: {len(logs)} event logs in {args.copy_to}")


if __name__ == "__main__":
    main()
