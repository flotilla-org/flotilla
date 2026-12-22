#!/usr/bin/env python3
"""Record Claude Code's StopFailure hook payloads at a usage limit.

usage: record-stop-failure.py <claude-binary> <out-dir>

Serves a stand-in Messages API on loopback that refuses every request with a usage limit
(`429`, `anthropic-ratelimit-unified-status: rejected`) and runs `claude -p` against it three
times, each with a command hook on StopFailure that saves its stdin as it arrives:

- `weekly`: a subscription session (CLAUDE_CODE_OAUTH_TOKEN) whose weekly limit resets more
  than a day after the recording, at 18:00 UTC;
- `today`: the same, its limit resetting within the day, at the next half hour at least an
  hour away;
- `apikey`: an API-key session's refusal, which states no reset.

The subscription runs need CLAUDE_CODE_OAUTH_TOKEN in the environment; the token goes only to
the claude it runs and the stand-in on loopback, which reads no header but the path. The
apikey run uses a placeholder key. Only the local paths are masked: the session's home becomes
`/home/crew/.claude` and its working directory `/work`. Each file is written exactly as the hook
received it otherwise, and the recording time is printed for the test that reads them.
"""

import datetime
import http.server
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import threading

claude, out = sys.argv[1], pathlib.Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)
now = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0)
weekly = (now + datetime.timedelta(days=2)).replace(hour=18, minute=0, second=0)
today = (now + datetime.timedelta(hours=1)).replace(minute=30, second=0)
if today < now + datetime.timedelta(hours=1):
    today += datetime.timedelta(hours=1)
if today.date() != now.date():
    sys.exit("record before 22:00 UTC, so that the `today` reset falls within the day")


class StandIn(http.server.BaseHTTPRequestHandler):
    reset = None

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        self.rfile.read(length)
        if not self.path.startswith("/v1/messages"):
            self.send_response(404)
            self.end_headers()
            return
        body = json.dumps({
            "type": "error",
            "error": {"type": "rate_limit_error", "message": "This request would exceed your account's rate limit. Please try again later."},
        }).encode()
        self.send_response(429)
        self.send_header("content-type", "application/json")
        self.send_header("anthropic-ratelimit-unified-status", "rejected")
        if StandIn.reset is not None:
            self.send_header("anthropic-ratelimit-unified-reset", str(int(StandIn.reset.timestamp())))
            self.send_header("anthropic-ratelimit-unified-representative-claim", "seven_day")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.send_response(404)
        self.end_headers()

    def log_message(self, *args):
        pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), StandIn)
threading.Thread(target=server.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{server.server_address[1]}"


def record(name, reset, credential):
    StandIn.reset = reset
    home = pathlib.Path(tempfile.mkdtemp())
    work = pathlib.Path(tempfile.mkdtemp())
    saved = home / "stop-failure.json"
    settings = home / "settings.json"
    settings.write_text(json.dumps({"hooks": {"StopFailure": [{"hooks": [{"type": "command", "command": f"cat > {saved}"}]}]}}))
    env = {
        "HOME": str(home),
        "PATH": "/usr/bin:/bin",
        "TZ": "UTC",
        "CLAUDE_CONFIG_DIR": str(home),
        "DISABLE_AUTOUPDATER": "1",
        "ANTHROPIC_BASE_URL": base,
        **credential,
    }
    subprocess.run(
        [claude, "-p", "--model", "haiku", "--settings", str(settings), "Reply with just OK."],
        cwd=work, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=300,
    )
    payload = saved.read_text()
    payload = payload.replace(str(home.resolve()), "/home/crew/.claude").replace(str(home), "/home/crew/.claude")
    project = re.sub(r"[^A-Za-z0-9]", "-", str(work.resolve()))
    payload = payload.replace(project, "-work").replace(str(work.resolve()), "/work").replace(str(work), "/work")
    (out / f"stop-failure-{name}.json").write_text(payload)
    shutil.rmtree(home)
    shutil.rmtree(work)


token = os.environ.get("CLAUDE_CODE_OAUTH_TOKEN")
if not token:
    sys.exit("recording the subscription refusals needs CLAUDE_CODE_OAUTH_TOKEN")
record("weekly", weekly, {"CLAUDE_CODE_OAUTH_TOKEN": token})
record("today", today, {"CLAUDE_CODE_OAUTH_TOKEN": token})
record("apikey", None, {"ANTHROPIC_API_KEY": "sk-ant-api03-placeholder"})
server.shutdown()
print(f"recorded at {now.isoformat()}; weekly resets {weekly.isoformat()}, today resets {today.isoformat()}")
