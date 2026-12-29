#!/usr/bin/env python3
"""Run a command that builds with Buck2, and never lose it to the shared action
cache (#5290).

    buck2/cache_guard.py COMMAND [ARG...]

Buck2 takes a failed lookup in the cache for a miss, but not the rest: an output
it found and then cannot fetch fails the build, and a server that stops
answering is waited for without end. Under the config `buck2/cache.sh remote`
writes, this runs COMMAND, watches the calls Buck2 has waiting on the cache
(`buck2 status --snapshot`). It leaves the cache when an output could not be
fetched, which Buck2's client has tried five times by then, or when calls have
waited through WINDOW with next to nothing to show for it, or Buck2 did nothing at
all for as long: it removes the config, stops the daemon and runs COMMAND without a cache, from the start.

The watch is there because nothing in Buck2 ends such a wait. Its gRPC keepalive,
on by default, asks only whether the connection lives: a proxy before a server
that hangs answers for it, and a call that has to connect again has no limit.

It says so in the log and in GitHub's job summary. Any other failure is COMMAND's
own, and so is its exit status. Without that config (no cache, or one on
loopback) it only runs COMMAND.
"""
import json
import os
import re
import signal
import subprocess
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True
import timing

CONFIG = Path.home() / ".buckconfig.d" / "flotilla-action-cache"
REMOTE = "# Written by buck2/cache.sh remote"
INTERVAL = 5
# The cache is too slow when, for WINDOW seconds, some call was always waiting,
# a call took over MAX_WAIT seconds, and less than MIN_RATE bytes a second
# moved. A `//...` build reads some 4 GiB compressed: at 2 MB/s, 36 minutes,
# where building it all takes 46.
WINDOW = float(os.environ.get("BUCK2_CACHE_GUARD_WINDOW", 120))
MAX_WAIT = 20
MIN_RATE = 2e6
CALLS = ("re_action_cache", "re_downloads", "re_materializes", "re_uploads", "re_write_action_results",
         "re_get_digest_expirations")
FETCHES = ("re_downloads", "re_materializes")


def finished(snapshot, call):
    return snapshot.get(f"{call}_finished_successfully", 0) + snapshot.get(f"{call}_finished_with_error", 0)


class Watch:
    """The samples of one command's calls to the cache, over the last window."""

    def __init__(self, window=WINDOW):
        self.window = window
        self.samples = []

    def add(self, now, snapshot):
        """Take a sample; the reason to leave the cache, or None."""
        done = sum(finished(snapshot, call) for call in CALLS)
        waiting = sum(snapshot.get(f"{call}_started", 0) for call in CALLS) - done
        moved = snapshot.get("re_download_bytes", 0) + snapshot.get("re_upload_bytes", 0)
        if waiting <= 0 or (self.samples and done < self.samples[-1][2]):
            # Nothing waits, or another command's counts began.
            self.samples = []
        if waiting <= 0:
            return None
        self.samples.append((now, waiting, done, moved))
        while len(self.samples) > 1 and now - self.samples[1][0] >= self.window:
            self.samples.pop(0)
        start, _, done_then, moved_then = self.samples[0]
        elapsed = now - start
        if elapsed < self.window:
            return None
        rate = (moved - moved_then) / elapsed
        # Little's law: a call's mean wait is the calls waiting over the calls answered a second.
        mean = sum(sample[1] for sample in self.samples) / len(self.samples)
        answered = done - done_then
        if rate >= MIN_RATE or answered * MAX_WAIT >= mean * elapsed:
            return None
        return (f"{waiting} calls to it waiting, {answered} answered and {rate / 1e6:.1f} MB/s moved "
                f"in the last {elapsed:.0f} s")


class Stuck:
    """Whether a command does nothing at all, for the wait the counts of calls leave
    out: Buck2 asks for the server's capabilities, once a command, before any."""

    def __init__(self, window=WINDOW):
        self.window = window
        self.since = None

    def add(self, now, closed, moved, running):
        """Take a sample: the spans the command has finished, the bytes it has moved,
        and whether it runs a local action or test. The reason to leave, or None."""
        if self.since is None or running or closed != self.since[1] or not 0 <= moved - self.since[2] < 1e6:
            self.since = (now, closed, moved)
        elapsed = now - self.since[0]
        return f"Buck2 ran, finished and fetched nothing in the last {elapsed:.0f} s" if elapsed >= self.window else None


def buck2(*args, limit):
    """Buck2's output, or None when it fails or takes longer than `limit` seconds."""
    try:
        return subprocess.run([timing.buck2(), *args], capture_output=True, text=True, errors="replace",
                              timeout=limit, check=True).stdout
    except (subprocess.SubprocessError, OSError):
        return None


def status():
    try:
        return json.loads(buck2("status", "--snapshot", limit=20) or "{}")
    except ValueError:
        return {}


def runs_something(state):
    """Whether Buck2 has a local action or test running: its forkserver's children, or no command at all."""
    if not state.get("active_commands") or not state.get("forkserver_pid"):
        return True
    return subprocess.run(["pgrep", "-P", str(state["forkserver_pid"])], stdout=subprocess.DEVNULL).returncode != 1


def fetch_failed(log):
    """Whether one of the command's errors, by its log, is an output it could not fetch from the cache."""
    with subprocess.Popen([timing.buck2(), "log", "show", str(log)], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, text=True, errors="replace") as process:
        # A list, so that the log is read to its end.
        return any(["Remote Execution Error on" in line and bool(re.search(r'"(ActionError|Result)":\{', line))
                    for line in process.stdout])


def say(message):
    message = f"Shared action cache: {message}"
    print(f"::warning::{message}" if os.environ.get("GITHUB_ACTIONS") else message, flush=True)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write(message + "\n")


def end(child):
    """Stop the command and what it started."""
    for how, limit in ((signal.SIGTERM, 10), (signal.SIGKILL, None)):
        try:
            os.killpg(child.pid, how)
        except (ProcessLookupError, PermissionError):  # macOS's answer for a group that has ended is EPERM
            pass
        try:
            child.wait(limit)
            return
        except subprocess.TimeoutExpired:
            pass


def attempt(command):
    """Run the command to its end, or until the cache is too slow: (exit status, None) or (None, reason)."""
    child = subprocess.Popen(command, start_new_session=True)

    def stop(number, _):
        end(child)
        sys.exit(128 + number)
    for number in (signal.SIGINT, signal.SIGTERM):
        signal.signal(number, stop)
    watch, stuck = Watch(), Stuck()
    while True:
        try:
            return child.wait(INTERVAL), None
        except subprocess.TimeoutExpired:
            pass
        now, state = time.monotonic(), status()
        snapshot = state.get("snapshot") or {}
        closed = sum((command.get("stats") or {}).get("closed_spans", 0) for command in state.get("active_commands") or [])
        moved = sum(snapshot.get(f"{kind}_bytes", 0) for kind in ("re_download", "re_upload", "http_download"))
        reason = watch.add(now, snapshot) or stuck.add(now, closed, moved, runs_something(state))
        failed = sum(snapshot.get(f"{call}_finished_with_error", 0) for call in FETCHES)
        if failed:
            reason = f"{failed} outputs could not be fetched"
        if reason:
            end(child)
            return None, reason


def leave():
    """Remove the config and stop the daemon that read it."""
    pid = (status().get("process_info") or {}).get("pid")
    CONFIG.unlink(missing_ok=True)
    if buck2("kill", limit=30) is None and pid:
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


def guard(command):
    before = set(timing.logs_since(timing.LOG_DIR, 0))
    code, reason = attempt(command)
    if code and any(fetch_failed(log) for log in timing.logs_since(timing.LOG_DIR, 0) if log not in before):
        reason = "outputs could not be fetched"
    if reason is None:
        return code
    say(f"too slow or gone ({reason}). Building without a cache from here, from the start.")
    leave()
    # Not watched: there is no cache left to wait for.
    return subprocess.run(command).returncode


def main():
    command = sys.argv[1:]
    if not command:
        sys.exit(__doc__)
    if not (CONFIG.is_file() and CONFIG.read_text(encoding="utf-8").startswith(REMOTE)):
        os.execvp(command[0], command)
    code = guard(command)
    sys.exit(code if code >= 0 else 128 - code)


if __name__ == "__main__":
    main()
