#!/usr/bin/env python3
"""Records real sessions of an ACP harness (OpenCode) for the feeder's tests to replay.

    OPENCODE_API_KEY=... python3 record.py --opencode PATH --out DIR [SCENARIO ...]

Each scenario runs alone in its own home and working directory, so they run side by side.
A recording is JSON Lines: {"t": seconds, "way": "in" | "out" | "exit", "line": the raw line}.
The key, the home and the working directory are written as {key}, {home} and {cwd}.
"""
import argparse, concurrent.futures, json, os, queue, shutil, subprocess, sys, tempfile, threading, time

MODEL = "opencode-go/deepseek-v4.1-flash"
CHILD_UPDATES = "opencode/child-session-updates"


class Session:
    """One recording; `start` may run several processes on the same home in turn."""

    def __init__(self, args, name, key, config=None):
        self.args, self.key, self.config = args, key, config
        self.root = os.path.realpath(tempfile.mkdtemp(prefix=f"acp-{name}-"))
        self.home, self.cwd = f"{self.root}/home", f"{self.root}/work"
        os.makedirs(self.home), os.makedirs(self.cwd)
        self.log, self.t0 = open(f"{args.out}/{name}.jsonl", "w"), time.time()

    def record(self, way, line):
        for secret, mask in ((self.key, "{key}"), (self.cwd, "{cwd}"), (self.home, "{home}")):
            line = line.replace(secret, mask) if secret else line
        self.log.write(json.dumps({"t": round(time.time() - self.t0, 3), "way": way, "line": line}) + "\n")
        self.log.flush()

    def start(self, children=False):
        env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": self.home, "TERM": "dumb"}
        if self.key:
            env["OPENCODE_API_KEY"] = self.key
        if self.config:
            env["OPENCODE_CONFIG_CONTENT"] = json.dumps(self.config)
        self.n, self.inbox, self.answer = 0, queue.Queue(), None
        self.p = subprocess.Popen([self.args.opencode, "acp"], cwd=self.cwd, env=env, stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        threading.Thread(target=self._read, args=(self.p, self.inbox), daemon=True).start()
        capabilities = {"fs": {"readTextFile": False, "writeTextFile": False}, "terminal": False}
        if children:
            capabilities["_meta"] = {CHILD_UPDATES: True}
        self.call("initialize", protocolVersion=1, clientCapabilities=capabilities, clientInfo={"name": "fearnought", "version": "0"})

    def _read(self, p, inbox):
        for line in p.stdout:
            self.record("out", line.rstrip("\n"))
            inbox.put(json.loads(line))
        inbox.put(None)

    def write(self, message):
        line = json.dumps({"jsonrpc": "2.0", **message})
        self.record("in", line)
        self.p.stdin.write(line + "\n")
        self.p.stdin.flush()

    def send(self, method, **params):
        self.n += 1
        self.write({"id": self.n, "method": method, "params": params})
        return self.n

    def wait(self, *ids, timeout=60, each=None):
        """The replies to `ids`; the harness's own requests get `self.answer`, an option kind."""
        got, end = {}, time.time() + timeout
        while any(i not in got for i in ids):
            m = self.inbox.get(timeout=max(0.1, end - time.time()))
            if m is None:
                raise RuntimeError("the harness exited")
            if "method" not in m:
                got[m["id"]] = m
                continue
            if "id" in m:
                option = next(o for o in m["params"]["options"] if o["kind"] == self.answer)
                self.write({"id": m["id"], "result": {"outcome": {"outcome": "selected", "optionId": option["optionId"]}}})
            if each:
                each(m)
        return got[ids[0]] if len(ids) == 1 else got

    def call(self, method, **params):
        return self.wait(self.send(method, **params))

    def new(self):
        self.sid = self.call("session/new", cwd=self.cwd, mcpServers=[])["result"]["sessionId"]
        return self.call("session/set_config_option", sessionId=self.sid, configId="model", value=MODEL)

    def prompt(self, text, method="session/prompt"):
        return self.send(method, sessionId=self.sid, prompt=[{"type": "text", "text": text}])

    def listen(self, seconds):
        end = time.time() + seconds
        while time.time() < end:
            try:
                self.inbox.get(timeout=0.5)
            except queue.Empty:
                pass

    def stop(self):
        self.p.stdin.close()
        try:
            code = self.p.wait(5)
        except subprocess.TimeoutExpired:
            self.p.kill()
            code = "killed"
        self.record("exit", str(code))


def on_tool(then):
    """Runs `then` once, when the first tool call starts running."""
    done = []

    def each(m):
        update = m["params"].get("update", {})
        if update.get("sessionUpdate") == "tool_call_update" and update.get("status") == "in_progress" and not done:
            done.append(True)
            time.sleep(1)
            then()
    return each


def tools(s):
    """A file edit and a shell command, then resume and load of the thread in new processes."""
    s.start(), s.new()
    s.wait(s.prompt("Write a file hello.txt containing exactly the word marmalade, then run `cat hello.txt` in the shell and tell me what it says."))
    s.stop(), s.start()
    s.call("session/resume", sessionId=s.sid, cwd=s.cwd, mcpServers=[])
    s.wait(s.prompt("Without using tools: which word did you write to the file earlier?"))
    s.stop(), s.start()
    s.call("session/load", sessionId=s.sid, cwd=s.cwd, mcpServers=[])
    s.stop()


def permission(s):
    """A permission allowed once, then one rejected."""
    s.start(), s.new()
    s.answer = "allow_once"
    s.wait(s.prompt("Run `echo first` in the shell and tell me the output."))
    s.answer = "reject_once"
    s.wait(s.prompt("Run `touch second` in the shell and tell me the output."))
    s.stop()


def cancel(s):
    """A running turn cancelled, then another turn."""
    s.start(), s.new()
    s.wait(s.prompt("Run `sleep 40` in the shell, then say finished."),
           each=on_tool(lambda: s.write({"method": "session/cancel", "params": {"sessionId": s.sid}})))
    s.wait(s.prompt("Say only: still here"))
    s.stop()


def steer(s):
    """In a running turn: a second prompt (refused) and a steer (taken); then a steer while idle."""
    s.start(), s.new()
    sent = []
    first = s.prompt("Run `sleep 6` in the shell, then reply with one line.")
    s.wait(first, each=on_tool(lambda: sent.extend([s.prompt("Say hello."), s.prompt("Also include the word TURNIP in that line.", "_session/steering")])))
    s.wait(s.prompt("hello", "_session/steering"))
    s.stop()


def subagent(s):
    """A background subagent that outlives the turn, and the parent's unprompted reply to it."""
    s.start(children=True), s.new()
    s.wait(s.prompt("Use your subagent tool to start one subagent that runs `echo turnip` and reports the output. Then tell me what it said in one line."))
    s.listen(15)
    s.stop()


def auth(s):
    s.start(), s.new()
    if s.key:
        s.wait(s.prompt("hi"))
    s.stop()


KEY = os.environ.get("OPENCODE_API_KEY")
SCENARIOS = {
    "tools-resume-load": (tools, KEY, None),
    "permission": (permission, KEY, {"permission": {"bash": "ask"}}),
    "cancel": (cancel, KEY, None),
    "steer": (steer, KEY, None),
    "subagent": (subagent, KEY, None),
    "refused-key": (auth, "sk-not-a-real-key", None),
    "no-key": (auth, None, None),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--opencode", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("scenarios", nargs="*", metavar="SCENARIO")
    args = parser.parse_args()
    if not KEY:
        sys.exit("OPENCODE_API_KEY is not set")
    os.makedirs(args.out, exist_ok=True)

    def run(name):
        scenario, key, config = SCENARIOS[name]
        session = Session(args, name, key, config)
        try:
            scenario(session)
            return f"{name}: recorded"
        except Exception as error:  # reported per scenario; the others still record
            return f"{name}: FAILED: {error!r}"
        finally:
            if session.p.poll() is None:
                session.p.kill()
            shutil.rmtree(session.root, ignore_errors=True)

    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        results = list(pool.map(run, args.scenarios or SCENARIOS))
    print("\n".join(results))
    sys.exit(any("FAILED" in result for result in results))


main()
