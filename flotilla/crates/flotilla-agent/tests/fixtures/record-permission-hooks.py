#!/usr/bin/env python3
"""Record the hooks Claude Code fires around a permission prompt, and around what runs in the background.

usage: CLAUDE_CODE_OAUTH_TOKEN=.. record-permission-hooks.py <claude-binary> <out-dir> [scenario..]

Each scenario is one session of the real `claude` TUI with a real model, in a `cleat` terminal,
started as crews are (permissions bypassed) with ask rules, so that a prompt still appears. Its
command hooks append each payload to `<out-dir>/permission-<scenario>.jsonl` as it arrives, a line
`{"hook": <name>, "payload": ..}` each. A line `{"person": <what>}` marks when this script pressed
the keys that answer the prompt. The session's scratch directory is written `{root}`, and its name
`{root-name}`; nothing else is changed. A model may word or order its calls otherwise each time.

A `background-` scenario (#6114) has no prompt to answer. It is written to `<out-dir>/<scenario>.jsonl`, with a
line `{"transcript": ..}` for each message the session's transcript has queued for its agent, where it came among
the hooks. `{"person": ..}` marks what this script did meanwhile, and `{"running": [..]}` which of the scenario's
commands then ran on.
"""

import concurrent.futures
import contextlib
import datetime
import json
import os
import pathlib
import shutil
import signal as signals
import subprocess
import sys
import tempfile
import time

claude, out = os.path.abspath(sys.argv[1]), pathlib.Path(sys.argv[2])
HOOKS = ["SessionStart", "SessionEnd", "UserPromptSubmit", "PreToolUse", "PermissionRequest", "PostToolUse", "PostToolUseFailure",
         "PostToolBatch", "Notification", "Stop", "StopFailure", "Interrupt"]
APPEND = """import datetime, fcntl, json, sys
at = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"
line = json.dumps({"hook": sys.argv[1], "payload": json.load(sys.stdin), "at": at})
with open(sys.argv[2], "a") as log:
    fcntl.flock(log, fcntl.LOCK_EX)
    log.write(line + "\\n")
"""
HELPER = "Use the Agent tool with run_in_background true to start one general-purpose subagent whose whole task is: "
ONCE_STARTED = " As soon as it is started, reply STARTED and end your turn. When you are told it has finished, reply just NOTED."
# Name: what the session is asked, the keys the person answers with, and what they mean. A scenario
# waits for its prompt, for `settle` more seconds, then for the session to come to rest once answered.
SCENARIOS = {
    "helper-approved": dict(
        prompt="Use the Agent tool with run_in_background true twice, to start two general-purpose subagents at once. The first one's whole "
        "task: run the Bash command 'touch asked.txt', then reply DONE. The second one's whole task: run the Bash commands 'sleep 5' and "
        "'sleep 6' one at a time in separate calls, then reply FINISHED. As soon as both are started, reply STARTED and end your turn. "
        "Whenever you are told one has finished, reply just NOTED.",
        settle=28, keys=[["Enter"]], person="approves"),
    "helper-refused": dict(
        prompt=HELPER + "run the Bash command 'touch asked.txt'; if it is refused, run the Bash command 'echo refused' instead; then reply "
        "DONE." + ONCE_STARTED, settle=9, keys=[["Down"], ["Enter"]], person="refuses"),
    "helper-stopped": dict(
        prompt=HELPER + "run the Bash command 'touch asked.txt', then reply DONE." + ONCE_STARTED,
        settle=9, keys=[["C-x", "C-k"], ["C-x", "C-k"]], person="stops the helper"),
    "helpers-helper-approved": dict(
        prompt="Use the Agent tool with run_in_background true to start one general-purpose subagent whose whole task is: use the Agent tool "
        "with run_in_background true to start another general-purpose subagent, whose whole task is to run the Bash command 'sleep 8' and "
        "then, in a separate call, the Bash command 'touch asked.txt', and then to reply DONE; as soon as that one is started, without "
        "waiting for it, reply DONE yourself." + ONCE_STARTED, settle=15, keys=[["Enter"]], person="approves"),
    "main-approved": dict(
        prompt="In one single message, make two parallel Read tool calls: first secret.txt, then plain.txt, both in the current directory. "
        "Then reply DONE.", settle=9, keys=[["Enter"]], person="approves"),
    "main-refused": dict(
        prompt="Run the Bash command 'touch asked.txt', then reply DONE.", settle=9, keys=[["Escape"]], person="refuses"),
}

IN_BACKGROUND = "Use the Bash tool with run_in_background true to run exactly this command: "
AS_SOON = " As soon as it is started, reply STARTED and end your turn. Whenever you are told anything of it, reply just NOTED."
# What each is asked, and what this script does once its first turn ended: after so many seconds, a signal to each process
# whose command line has the words, or to the agent itself.
BACKGROUND = {
    "background-shells-end": dict(
        prompt="Use the Bash tool with run_in_background true twice, to run exactly these commands: 'sleep 12.1' and 'sleep 24.1'."
        + AS_SOON, then=[], rest=35),
    "background-shell-killed": dict(
        prompt=IN_BACKGROUND + "'sleep 301.2'." + AS_SOON, then=[(5, "kills the run", "KILL", "sleep 301.2")], rest=12),
    "background-watcher": dict(
        prompt="Use the Monitor tool, persistent, described as 'ticks', with exactly this command: "
        "'echo tick one; sleep 14.3; echo tick two; sleep 303.3'." + AS_SOON,
        then=[(24, "kills the watcher's command", "KILL", "sleep 303.3")], rest=12),
    "background-helper": dict(prompt=HELPER + "run the Bash command 'sleep 15.4', then reply DONE." + ONCE_STARTED, then=[], rest=28),
    "background-agent-killed": dict(
        prompt=IN_BACKGROUND + "'sleep 35.5'." + AS_SOON, then=[(5, "kills the agent", "KILL", "--settings")], rest=5),
}
SCENARIOS |= BACKGROUND


def record(name):
    root = pathlib.Path(tempfile.mkdtemp(prefix="cc-hooks-", dir="/tmp"))
    try:
        return run(name, SCENARIOS[name], root)
    finally:
        shutil.rmtree(root, ignore_errors=True)


def run(name, scenario, root):
    home, work, log = root / "home", root / "work", root / "hooks.jsonl"
    home.mkdir(), work.mkdir()
    (work / "secret.txt").write_text("one\n"), (work / "plain.txt").write_text("two\n")
    (root / "append.py").write_text(APPEND)
    trusted = {"hasTrustDialogAccepted": True, "hasCompletedProjectOnboarding": True}
    (home / ".claude.json").write_text(json.dumps({"hasCompletedOnboarding": True, "theme": "dark", "projects": {str(work): trusted}}))
    command = lambda hook: {"type": "command", "command": f"python3 -I {root}/append.py {hook} {log}"}
    (root / "settings.json").write_text(json.dumps({
        "hooks": {hook: [{"matcher": "", "hooks": [command(hook)]}] for hook in HOOKS},
        "permissions": {"ask": ["Bash(touch asked*)", "Read(./secret.txt)"]},
        "skipDangerousModePermissionPrompt": True,
    }))
    # Nothing of the calling session's reaches the recorded one, its hook credential least of all.
    env = {key: os.environ[key] for key in ("PATH", "CLAUDE_CODE_OAUTH_TOKEN")}
    env.update(HOME=str(home), CLAUDE_CONFIG_DIR=str(home), CLEAT_RUNTIME_DIR=str(root / "cleat"), LANG="C.UTF-8", TERM="xterm-256color",
               DISABLE_AUTOUPDATER="1", CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY="1", CLAUDE_CODE_NATIVE_CURSOR="1")

    def cleat(*args):
        return subprocess.run(["cleat", *args], env=env, capture_output=True, text=True, timeout=120).stdout

    def until(what, seconds, done):
        deadline = time.monotonic() + seconds
        while not done():
            if time.monotonic() > deadline:
                raise SystemExit(f"{name}: {what} never came:\n{cleat('capture', 'rec')}")
            time.sleep(0.3)

    recorded = lambda: log.read_text().splitlines() if log.exists() else []
    fired = lambda hook: sum(json.loads(line).get("hook") == hook for line in recorded())
    cleat("launch", "rec", "--size", "160x50", "--cwd", str(work), "--cmd",
          f"{claude} --model sonnet --dangerously-skip-permissions --settings {root}/settings.json")
    try:
        until("the composer", 40, lambda: "bypass permissions on" in cleat("capture", "rec"))
        time.sleep(2)
        cleat("send", "rec", "--submit", scenario["prompt"])
        if name in BACKGROUND:
            until("the turn's end", 60, lambda: fired("Stop"))
            for wait, person, signal, words in scenario["then"]:
                time.sleep(wait)
                mark(log, {"person": person})
                for pid, line in processes(str(work)):
                    if words in line and (words != "--settings" or line.startswith(claude)):
                        os.kill(pid, getattr(signals, f"SIG{signal}"))
            time.sleep(scenario["rest"])
            mark(log, {"running": sorted(line for _, line in processes(str(work)) if line.startswith("sleep "))})
            return written(name, name, log, root, home)
        until("the permission prompt", 60, lambda: fired("PermissionRequest") and "Do you want to proceed?" in cleat("capture", "rec"))
        time.sleep(scenario["settle"])
        mark(log, {"person": scenario["person"]})
        for keys in scenario["keys"]:
            cleat("send-keys", "rec", *keys)
            time.sleep(0.5)
        time.sleep(8)
    finally:
        cleat("kill", "rec", "--purge")
        for pid, line in processes(str(work)):
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signals.SIGKILL)
    return written(name, f"permission-{name}", log, root)


def mark(log, line):
    with open(log, "a") as marked:
        marked.write(json.dumps({**line, "at": now()}) + "\n")


def now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"


def processes(work):
    """The processes, by id and command line, that run in the scenario's own directory."""
    found = []
    for entry in pathlib.Path("/proc").glob("[0-9]*"):
        try:
            if os.readlink(entry / "cwd") == work:
                found.append((int(entry.name), (entry / "cmdline").read_bytes().replace(b"\0", b" ").decode().strip()))
        except OSError:
            pass
    return found


def written(name, file, log, root, home=None):
    lines = [json.loads(line) for line in log.read_text().splitlines()]
    if home:
        told = lambda entry: entry.get("type") == "queue-operation"
        entries = [json.loads(line) for path in home.glob("projects/*/*.jsonl") for line in path.read_text().splitlines()]
        lines += [{"transcript": entry, "at": entry["timestamp"]} for entry in entries if "timestamp" in entry and told(entry)]
        lines.sort(key=lambda line: line["at"])
    text = "".join(json.dumps(line) + "\n" for line in lines)
    (out / f"{file}.jsonl").write_text(text.replace(str(root), "{root}").replace(root.name, "{root-name}"))
    return f"{name}: {len(lines)} lines"


if __name__ == "__main__":
    with concurrent.futures.ThreadPoolExecutor() as pool:
        for told in pool.map(record, sys.argv[3:] or SCENARIOS):
            print(told)
