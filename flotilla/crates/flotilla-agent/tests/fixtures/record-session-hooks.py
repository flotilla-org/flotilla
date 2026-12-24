#!/usr/bin/env python3
"""Record which session Claude Code's SessionStart and SessionEnd hooks name.

usage: record-session-hooks.py <claude-binary> <out-file>

Runs the real `claude` TUI on a pseudo-terminal against a stand-in Messages API on loopback that
answers every prompt "ok", with a placeholder API key, a home of its own for each scenario and a
command hook that saves each SessionStart, UserPromptSubmit and SessionEnd payload as it arrives.
Every later run in a scenario resumes the thread of its first, `--resume <id>`, as a crew's
relaunch does. The scenarios, recorded side by side:

- `resumed_then_exited`: a prompt; then resumed, a prompt, `/exit`;
- `cleared_then_killed`: a prompt, `/clear`, SIGTERM; no prompt follows the clear;
- `new_then_killed_before_a_prompt`: SIGTERM once its SessionStart has arrived;
- `resumed_then_killed_while_starting`: a prompt; then resumed and sent SIGTERM before its
  SessionStart. How early that is depends on the machine: each try waits 10 ms longer than the
  last, and the first that fires a SessionEnd with no SessionStart is kept.

Each scenario lists its runs, and each run what was passed to `--resume`, the hooks in the order
they arrived, each with whether its `transcript_path` existed once the run had ended. Session ids
are replaced throughout by `00000000-0000-4000-8000-…` numbers in order of appearance, and the
home and working directory by `/home/crew/.claude` and `/work`; nothing else is changed.
"""

import concurrent.futures
import fcntl
import http.server
import json
import os
import pathlib
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

claude, out = os.path.abspath(sys.argv[1]), pathlib.Path(sys.argv[2])
KEY = "sk-ant-api03-placeholder-placeholder-placeholder"
HOOKS = ["SessionStart", "UserPromptSubmit", "Stop", "SessionEnd"]


class StandIn(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length") or 0))
        if not self.path.startswith("/v1/messages") or "count_tokens" in self.path:
            self.send_response(404)
            self.end_headers()
            return
        model = json.loads(body).get("model", "claude-haiku-5-5")
        message = {"id": "msg_1", "type": "message", "role": "assistant", "model": model, "content": [],
                   "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 1, "output_tokens": 1}}
        events = [
            {"type": "message_start", "message": message},
            {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
            {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "ok"}},
            {"type": "content_block_stop", "index": 0},
            {"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": None}, "usage": {"output_tokens": 1}},
            {"type": "message_stop"},
        ]
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for event in events:
            self.wfile.write(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode())

    def do_GET(self):
        self.send_response(404)
        self.end_headers()

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
threading.Thread(target=server.serve_forever, daemon=True).start()


class Home:
    """One scenario's Claude Code home, its working directory and what its hooks saved."""

    def __init__(self):
        self.root = pathlib.Path(tempfile.mkdtemp()).resolve()
        self.home, self.work, self.saved = self.root / "home", self.root / "work", self.root / "saved"
        for directory in (self.home, self.work, self.saved):
            directory.mkdir()
        save = f"t=$(mktemp {self.saved}/.XXXXXX); cat > $t; mv $t {self.saved}/$(date +%s%N).json"
        hooks = {name: [{"hooks": [{"type": "command", "command": save, "timeout": 10}]}] for name in HOOKS}
        self.settings = self.home / "settings.json"
        self.settings.write_text(json.dumps({"hooks": hooks, "skipDangerousModePermissionPrompt": True}))
        (self.home / ".claude.json").write_text(json.dumps({
            "hasCompletedOnboarding": True, "theme": "dark",
            "customApiKeyResponses": {"approved": [KEY[-20:]], "rejected": []},
            "projects": {str(self.work): {"hasTrustDialogAccepted": True}},
        }))

    def hooks(self):
        return [json.loads(path.read_text()) for path in sorted(self.saved.glob("*.json"))]


class Run:
    """One `claude` on a pseudo-terminal, from its start to its end."""

    def __init__(self, home, resume=None):
        self.home, self.resume, self.before, self.screen = home, resume, len(home.hooks()), b""
        self.master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        env = {
            "HOME": str(home.home), "PATH": "/usr/bin:/bin", "TERM": "xterm-256color", "TZ": "UTC", "LANG": "C.UTF-8",
            "CLAUDE_CONFIG_DIR": str(home.home), "DISABLE_AUTOUPDATER": "1", "ANTHROPIC_API_KEY": KEY,
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
            "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{server.server_address[1]}",
        }
        args = [claude, "--model", "haiku", "--dangerously-skip-permissions", *(["--resume", resume] if resume else [])]
        self.process = subprocess.Popen(args, cwd=home.work, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
        os.close(slave)

    def read(self, seconds):
        until = time.monotonic() + seconds
        while (left := until - time.monotonic()) > 0:
            if not select.select([self.master], [], [], left)[0]:
                return
            try:
                self.screen += os.read(self.master, 65536)
            except OSError:
                time.sleep(max(0, until - time.monotonic()))
                return

    def hooks(self):
        return self.home.hooks()[self.before:]

    def until(self, hook, count=1):
        for _ in range(600):
            if sum(found["hook_event_name"] == hook for found in self.hooks()) >= count:
                self.read(1.5)
                return
            self.read(0.1)
        raise RuntimeError(f"no {hook} arrived; the screen:\n{self.screen[-4000:].decode(errors='replace')}")

    def type(self, text):
        os.write(self.master, text.encode())
        self.read(1)
        os.write(self.master, b"\r")

    def prompt(self, text):
        stops = sum(found["hook_event_name"] == "Stop" for found in self.hooks())
        self.type(text)
        self.until("Stop", stops + 1)

    def stop(self, sent=None):
        if sent is not None:
            os.killpg(self.process.pid, sent)
        for _ in range(200):
            if self.process.poll() is not None:
                break
            self.read(0.1)
        else:
            os.killpg(self.process.pid, signal.SIGKILL)
            raise RuntimeError("claude did not end")
        time.sleep(0.5)
        os.close(self.master)
        hooks = self.hooks()
        return {"resume": self.resume, "hooks": [
            {"hook": hook, "transcript": pathlib.Path(hook["transcript_path"]).exists() if hook.get("transcript_path") else None}
            for hook in hooks]}


def first(home):
    run = Run(home)
    run.until("SessionStart")
    run.prompt("Prompt 1.")
    return run


def resumed_then_exited(home):
    runs = [first(home).stop(signal.SIGTERM)]
    again = Run(home, runs[0]["hooks"][0]["hook"]["session_id"])
    again.until("SessionStart")
    again.prompt("Prompt 2.")
    again.type("/exit")
    return runs + [again.stop()]


def cleared_then_killed(home):
    run = first(home)
    run.type("/clear")
    run.until("SessionStart", 2)
    return [run.stop(signal.SIGTERM)]


def new_then_killed_before_a_prompt(home):
    run = Run(home)
    run.until("SessionStart")
    return [run.stop(signal.SIGTERM)]


def resumed_then_killed_while_starting(home):
    runs = [first(home).stop(signal.SIGTERM)]
    for waited in range(20, 500, 10):
        again = Run(home, runs[0]["hooks"][0]["hook"]["session_id"])
        again.read(waited / 1000)
        again = again.stop(signal.SIGTERM)
        if [found["hook"]["hook_event_name"] for found in again["hooks"]] == ["SessionEnd"]:
            return runs + [again]
    raise RuntimeError("no try ended between the hooks' loading and the SessionStart; run it again")


SCENARIOS = [resumed_then_exited, cleared_then_killed, new_then_killed_before_a_prompt, resumed_then_killed_while_starting]


def record(scenario):
    home = Home()
    text = json.dumps(scenario(home))
    slug = re.sub(r"[^A-Za-z0-9]", "-", str(home.work))
    text = text.replace(slug, "-work").replace(str(home.home), "/home/crew/.claude").replace(str(home.work), "/work")
    shutil.rmtree(home.root)
    return scenario.__name__, json.loads(text)


version = subprocess.run([claude, "--version"], capture_output=True, text=True, check=True).stdout.split()[0]
with concurrent.futures.ThreadPoolExecutor() as pool:
    recorded = dict(pool.map(record, SCENARIOS))
server.shutdown()
text = json.dumps({"harness": "claude-code", "version": version, "scenarios": recorded}, indent=1)
ids = {}
text = re.sub(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
              lambda found: ids.setdefault(found[0], f"00000000-0000-4000-8000-{len(ids) + 1:012}"), text)
out.write_text(text + "\n")
