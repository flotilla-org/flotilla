#!/usr/bin/env python3
"""The staging lane rehearsed whole in a scratch directory (#5207): the lane's own `drive`, a small
Buck repository, the real `flotilla-fake-forge` for its pull requests and issues, and the real Buck.

    FAKE_FORGE=<flotilla-fake-forge> python3 -m scripts.tests.staging_rehearsal [SCENARIO...]

The fake forge is a Forgejo, which has no stacks: the scenario with a `gh stack` in it has the
stand-in GitHub (github_stand_in.py) for its pull requests instead.

Three things are stood in for, each at the edge of the process that calls it:

- GitHub Actions (`Actions`): for each push to `staging` or `main` it runs the steps of buck2.yml's
  own select, test and Test jobs that decide, split, build and test, read from the workflow file, in
  a fresh clone. `gh` (a script on PATH) reads its runs and asks for reruns.
- the lane hosts and the build host's Docker (`build-generation`, `publish` and `ssh`): a trial
  passes unless the commit holds a file named `trial-breaks`.
- GitHub's side of a merge: after each pass, what the forge merged is squashed onto `main`, one
  push each, as GitHub does.

A trial does not end before it has seen the commit's Linux tests start, nor the tests' first attempt
before the trial has; each gives up after a while and says it saw nothing (`Rehearsal.overlapped`)."""
import concurrent.futures
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import urllib.request

from scripts.tests.github_stand_in import GitHub

FLOTILLA = Path(__file__).resolve().parents[2]
TREE = FLOTILLA.parent
WORKFLOW = TREE / ".github" / "workflows" / "buck2.yml"
REPOSITORY = "flotilla-org/flotilla"
STAGING, MAIN = "refs/heads/staging", "refs/heads/main"
PROJECTS = ("alpha", "beta", "gamma", "delta", "above")

BUCKCONFIG = """
[cells]
root = .
toolchains = toolchains
[cell_aliases]
prelude = root
[build]
execution_platforms = root//platforms:host
[parser]
target_platform_detector_spec = target:root//...->root//platforms:host
[project]
ignore = .git, buck-out
"""
RULES = """
def _host(ctx):
    configuration = ConfigurationInfo(constraints = {}, values = {})
    platform = ExecutionPlatformInfo(
        label = ctx.label.raw_target(),
        configuration = configuration,
        executor_config = CommandExecutorConfig(local_enabled = True, remote_enabled = False),
    )
    return [
        DefaultInfo(),
        platform,
        PlatformInfo(label = str(ctx.label.raw_target()), configuration = configuration),
        ExecutionPlatformRegistrationInfo(platforms = [platform]),
    ]

host = rule(impl = _host, attrs = {})

def _script_test(ctx):
    command = cmd_args("bash", ctx.attrs.script, hidden = ctx.attrs.srcs)
    return [DefaultInfo(), ExternalRunnerTestInfo(type = "custom", command = [command], run_from_project_root = True, use_project_relative_paths = True)]

script_test = rule(impl = _script_test, attrs = {"script": attrs.source(), "srcs": attrs.list(attrs.source())})

def _generated(ctx):
    out = ctx.actions.declare_output("out")
    ctx.actions.run(cmd_args("bash", "-c", "! grep broken $1 && cp $1 $2", "generated", ctx.attrs.src, out.as_output()), category = "generate")
    return [DefaultInfo(out)]

generated = rule(impl = _generated, attrs = {"src": attrs.source()})
"""
PROJECT_BUCK = """
load("//platforms:defs.bzl", "generated", "script_test")
script_test(name = "check", script = "check.sh", srcs = ["value"])
generated(name = "out", src = "input", visibility = ["PUBLIC"])
"""
# Its test needs what delta generates.
ABOVE_BUCK = """
load("//platforms:defs.bzl", "script_test")
script_test(name = "check", script = "check.sh", srcs = ["value", "//delta:out"])
"""

# `gh`, as far as the lane and the workflow use it: Actions' state, read from files.
GH = r'''#!/usr/bin/env python3
import io, json, os, re, shutil, sys, zipfile
from pathlib import Path
state, args = Path(os.environ["REHEARSAL_ACTIONS"]), sys.argv[1:]
runs = [json.loads(p.read_text()) for p in sorted(state.glob("run-*.json"))]
if args[:2] == ["run", "download"]:
    shutil.copytree(state / "artifacts" / args[2] / args[args.index("-n") + 1], args[args.index("-D") + 1], dirs_exist_ok=True)
    sys.exit()
def stand_in():
    os.execv(sys.executable, [sys.executable, os.environ["REHEARSAL_GITHUB"], *args])
path = args[-1]
if args[0] in ("pr", "issue") or path.endswith("/comments"): stand_in()
if "/actions/artifacts" in path:  # the times earlier runs recorded, which split the tests
    times = state / "times.json"
    if path.endswith("/zip"):
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as file: file.write(times, "times.json")
        sys.stdout.buffer.write(archive.getvalue())
    else:
        print(json.dumps({"artifacts": [{"id": 1, "created_at": "", "expired": False, "workflow_run": {"repository_id": 1, "head_repository_id": 1}}] * times.exists()}))
    sys.exit()
if "POST" in args:
    run = next(r for r in runs if r["id"] == int(re.search(r"/actions/runs/(\d+)/rerun-failed-jobs$", path)[1]))
    if run["status"] != "completed": sys.exit("gh: This workflow is already running (HTTP 403)")
    (state / f"rerun-{run['id']}-{run['run_attempt']}").touch()
    sys.exit()
if found := re.search(r"/actions/workflows/buck2.yml/runs\?head_sha=(\w+)&event=push&", path):
    answer = {"workflow_runs": [r for r in runs if r["head_sha"] == found[1]]}
elif found := re.search(r"/actions/runs/(\d+)/jobs\?filter=latest&", path):
    answer = {"jobs": [{"name": "Test", "conclusion": r["conclusion"]} for r in runs if r["id"] == int(found[1])]}
elif found := re.search(r"/actions/runs/(\d+)/artifacts\?", path):
    directory = state / "artifacts" / found[1]
    answer = {"artifacts": [{"name": p.name} for p in directory.iterdir()] if directory.is_dir() else []}
elif found := re.search(r"/commits/(\w+)/check-runs\?check_name=(Test|Buck2%3A%20select)&filter=latest", path):
    name, key = ("Test", "conclusion") if found[2] == "Test" else ("Buck2: select", "selected")
    answer = {"check_runs": [{"id": r["id"], "name": name, "conclusion": r.get(key)} for r in runs if r["head_sha"] == found[1]]}
else:
    stand_in()
print(json.dumps([answer] if "--slurp" in args else answer))
'''
BUILD_GENERATION = r'''#!/usr/bin/env python3
import subprocess, sys, os, time
from pathlib import Path
commit = sys.argv[sys.argv.index("--commit") + 1]
meeting = Path(os.environ["REHEARSAL_MEETING"])
(meeting / f"trial-{commit}").touch()
attempt = (meeting / "trial-outlasts-attempt").read_text()
deadline = time.monotonic() + 15
while time.monotonic() < deadline:
    if (meeting / f"tests-{commit}-{attempt}").exists():
        (meeting / f"trial-{commit}-saw-tests").touch()
        break
    time.sleep(0.05)
broken = subprocess.run(["git", "-C", os.environ["REHEARSAL_ORIGIN"], "cat-file", "-e", f"{commit}:trial-breaks"], capture_output=True).returncode == 0
print(f"generation-{'breaks' if broken else 'works'}-{commit[:12]}")
'''
SSH = r'''#!/usr/bin/env python3
import json, shlex, sys
generation = shlex.split(sys.argv[-1])[4]
print(f"/results/{generation}.json")
print(json.dumps({"generation": generation, "passed": "breaks" not in generation, "steps": []}))
'''


def step(job, identity):
    """The commands of one step of buck2.yml, by its job and id."""
    text = WORKFLOW.read_text()
    body = re.search(rf"^  {job}:\n(.*?)(?=^  \S|\Z)", text, re.S | re.M)[1]
    steps = re.split(r"^      - ", body, flags=re.M)[1:]
    found = next(s for s in steps if re.search(rf"^(?:        )?id: {identity}$", s, re.M))
    block = re.search(r"^        run: \|\n((?:          .*\n|\n)+)", found, re.M)
    script = textwrap.dedent(block[1]) if block else re.search(r"^        run: (.*)$", found, re.M)[1]
    assert "${{" not in script, f"{job}/{identity} takes an expression outside env, which a rehearsal cannot fill in"
    return script


class Actions(threading.Thread):
    """GitHub Actions for one repository: runs the own steps of the select job, the test jobs it
    splits the tests into and Test, per push; a rerun repeats the jobs that failed, and Test."""

    def __init__(self, rehearsal):
        super().__init__(daemon=True)
        self.rehearsal, self.state = rehearsal, rehearsal.root / "actions"
        self.state.mkdir()
        self.queue, self.stopping, self.failure = [], False, None
        self.seen = rehearsal.origin("rev-parse", STAGING)
        self.runs, self.plans = 0, {}
        self.lose_runners = 0  # how many of the next attempts end without a word

    def write(self, run):
        path = self.state / f"run-{run['id']}.json"
        path.with_suffix(".new").write_text(json.dumps(run))
        path.with_suffix(".new").replace(path)

    def run(self):
        try:
            while not self.stopping:
                tip = self.rehearsal.origin("rev-parse", STAGING)
                if tip != self.seen:
                    self.seen = tip
                    self.start_run(STAGING, tip)
                elif self.queue:
                    self.start_run(MAIN, self.queue[0], cancelled=len(self.queue) > 1)
                    self.queue.pop(0)
                for request in self.state.glob("rerun-*"):
                    request.unlink()
                    run = json.loads((self.state / f"run-{request.name.split('-')[1]}.json").read_text())
                    self.attempt({**run, "run_attempt": run["run_attempt"] + 1, "status": "in_progress", "conclusion": None})
                time.sleep(0.05)
        except Exception as error:  # noqa: BLE001 - shown by the pass that waits for it
            self.failure = error
            raise

    def start_run(self, ref, sha, cancelled=False):
        self.runs += 1
        if cancelled:  # a push of the same batch, seconds later, cancels its select job (buck2.yml's concurrency)
            self.write({"id": self.runs, "head_sha": sha, "ref": ref, "run_attempt": 1, "status": "completed", "conclusion": "skipped", "selected": "cancelled"})
            self.rehearsal.say(f"actions: main {sha[:12]}: cancelled by the next push, nothing runs")
            return
        self.attempt({"id": self.runs, "head_sha": sha, "ref": ref, "run_attempt": 1, "status": "in_progress", "conclusion": None,
                      "html_url": f"https://github.com/{REPOSITORY}/actions/runs/{self.runs}"})

    def attempt(self, run):
        self.write(run)
        meeting, sha = self.rehearsal.meeting, run["head_sha"]
        (meeting / f"tests-{sha}-{run['run_attempt']}").touch()
        name = f"{run['id']}-{run['run_attempt']}"
        with tempfile.TemporaryDirectory(dir=self.rehearsal.root) as directory:
            clone, temp = Path(directory, "clone"), Path(directory, "temp")
            temp.mkdir()
            environment = {**self.rehearsal.environment, "EVENT": "push", "REF": run["ref"], "PR": "", "BASE_REF": "", "GITHUB_REPOSITORY": REPOSITORY,
                           "RUNNER_TEMP": str(temp), "GITHUB_ENV": str(temp / "env"), "GITHUB_STEP_SUMMARY": str(temp / "summary"), "CI": "true",
                           "GITHUB_RUN_ATTEMPT": str(run["run_attempt"])}
            subprocess.run(["git", "clone", "-q", self.rehearsal.origin_path, clone], check=True, env=environment)
            subprocess.run(["git", "-C", clone, "checkout", "-q", "--detach", run["head_sha"]], check=True, env=environment)

            def perform(job, identity, temp=temp, **extra):
                outputs = temp / f"outputs-{job}-{identity}"
                outputs.touch()
                with open(self.rehearsal.root / f"run-{name}.log", "a") as log:
                    done = subprocess.run(["bash", "-e", "-c", step(job, identity)], cwd=clone, stdout=log, stderr=subprocess.STDOUT,
                                          env={**environment, "RUNNER_TEMP": str(temp), "GITHUB_OUTPUT": str(outputs), **extra})
                return done.returncode == 0, dict(line.split("=", 1) for line in outputs.read_text().splitlines())

            where = f"{'staging' if run['ref'] == STAGING else 'main'} {run['head_sha'][:12]}, attempt {run['run_attempt']}"
            plan, tested = self.rehearsal.root / f"plan-{run['id']}", ""
            if run["run_attempt"] == 1:  # it passed, so a rerun does not repeat it
                ok, selected = perform("select", "base")
                if ok and selected["test"] == "true":
                    ok, split = perform("select", "shards", BASE=selected["base"])
                    selected |= split
                    shutil.copytree(temp / "linux-test-plan", plan)
                if not ok:
                    raise AssertionError(f"the select job failed: {(self.rehearsal.root / f'run-{name}.log').read_text()}")
                run["selected"] = "success"
                self.write(run)
                self.plans[run["id"]] = selected, {shard["id"]: False for shard in json.loads(selected.get("shards", "[]"))}
            selected, passed = self.plans[run["id"]]
            if selected["test"] == "true" and run["ref"] == STAGING and run["run_attempt"] == 1 \
                    and '"targets"' not in self.rehearsal.origin("log", "-1", "--format=%B", sha):  # main alone has no trial
                deadline = time.monotonic() + 15
                while not (meeting / f"trial-{sha}").exists() and time.monotonic() < deadline:
                    time.sleep(0.05)
                if (meeting / f"trial-{sha}").exists():
                    (meeting / f"tests-{sha}-saw-trial").touch()
            if selected["test"] == "false":
                run["conclusion"] = "skipped"
            else:
                lost = run["ref"] == STAGING and self.lose_runners > 0
                self.lose_runners -= lost
                jobs = {}
                for shard in [] if lost else [shard for shard, ended in passed.items() if not ended]:
                    own, artifacts = temp / f"job-{shard}", self.state / "artifacts" / str(run["id"])
                    shutil.copytree(plan, own / "linux-test-plan")
                    for earlier in artifacts.glob(f"linux-test-report-{shard}-*") if run["run_attempt"] > 1 else []:
                        shutil.copytree(earlier, own / "linux-test-reports" / earlier.name)
                    given = {"temp": own, "SHARD": str(shard), "SPLIT": selected["attempt"], "GITHUB_ENV": str(own / "env")}
                    passed[shard] = perform("tests", "build", **given)[0] and perform("tests", "test", **given)[0]
                    jobs[shard] = (own / "shard" / "tests.txt").read_text().split()
                    report = own / "linux-test-report.json"
                    if report.exists() and run["ref"] == STAGING:
                        artifact = artifacts / f"linux-test-report-{shard}-{run['run_attempt']}"
                        artifact.mkdir(parents=True)
                        shutil.copy(report, artifact)
                ok, _ = perform("build-test", "passed", SELECT="success", SHARDS=selected["shards"], TESTS="success" if all(passed.values()) else "failure")
                run["conclusion"] = "success" if ok else "failure"
                tested = f" (against {selected['base'][:12]}, " + ("; ".join(f"job {shard}: {' '.join(tests) or 'no test'}" for shard, tests in jobs.items()) or "no job") + ")"
                run["tested"] = {**run.get("tested", {}), str(run["run_attempt"]): sorted(test for tests in jobs.values() for test in tests)}
                run["jobs"] = {**run.get("jobs", {}), str(run["run_attempt"]): list(jobs)}
            others = f"; the other jobs run, against {selected['base'][:12]}" if run["ref"] == MAIN else ""
            self.rehearsal.say(f"actions: Test on {where}: {run['conclusion']}{tested}{others}")
            if (clone / "buck-out").exists():
                subprocess.run(["buck2", "kill"], cwd=clone, env=environment, capture_output=True, check=True)
        self.write({**run, "status": "completed"})

    def all_runs(self, ref):
        runs = [json.loads(p.read_text()) for p in self.state.glob("run-*.json")]
        return sorted((r for r in runs if r["ref"] == ref), key=lambda r: r["id"])


class Rehearsal:
    def __init__(self, echo=False, stacks=False):
        self.temporary = tempfile.TemporaryDirectory(prefix="lane-")
        self.root = Path(self.temporary.name)
        self.echo, self.transcript, self.merged = echo, [], set()
        self.origin_path, self.work = self.root / "origin.git", self.root / "work"
        self.meeting, self.flaky = self.root / "meeting", self.root / "flaky"
        bin_path, lane = self.root / "bin", self.root / "lane"
        for directory in (self.meeting, bin_path, lane, self.root / "home", self.root / "state"):
            directory.mkdir()
        buck2 = shutil.which("buck2") or str(TREE / ".tools" / "bin" / "buck2")
        (bin_path / "buck2").symlink_to(buck2)
        self.trial_outlasts(1)
        for path, text in ((bin_path / "gh", GH), (bin_path / "ssh", SSH), (lane / "build-generation", BUILD_GENERATION), (lane / "publish", "")):
            path.write_text(text)
            path.chmod(0o755)
        shutil.copy(FLOTILLA / "scripts" / "staging-lane" / "drive", lane)
        gitconfig = self.root / "gitconfig"
        gitconfig.write_text(f'[user]\n name = rehearsal\n email = rehearsal@example.invalid\n[init]\n defaultBranch = main\n[advice]\n detachedHead = false\n'
                             f'[url "{self.origin_path}"]\n insteadOf = https://github.com/{REPOSITORY}.git\n')
        self.environment = {**{k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "GITHUB_", "GH_", "BUCK"))},
                            "PATH": f"{bin_path}:{os.environ['PATH']}", "HOME": str(self.root / "home"), "GIT_CONFIG_GLOBAL": str(gitconfig),
                            "GIT_CONFIG_NOSYSTEM": "1", "PYTHONDONTWRITEBYTECODE": "1", "REHEARSAL_ACTIONS": str(self.root / "actions"),
                            "REHEARSAL_MEETING": str(self.meeting), "REHEARSAL_ORIGIN": str(self.origin_path),
                            "REHEARSAL_ROOT": str(self.root), "REHEARSAL_GITHUB": str(Path(__file__).with_name("github_stand_in.py"))}
        subprocess.run(["git", "init", "-q", "--bare", self.origin_path], check=True, env=self.environment)
        self.origin("config", "uploadpack.allowAnySHA1InWant", "true")
        subprocess.run(["git", "clone", "-q", self.origin_path, self.work], check=True, env=self.environment, capture_output=True)
        self.seed()
        self.forge = None if stacks else self.start_forge()
        self.github = GitHub(self.root) if stacks else None
        self.actions = Actions(self)
        self.actions.start()
        (self.root / "publish.json").write_text(json.dumps({"channel": {"mode": "rehearsal"}, "hosts": ["b3", "b5"]}))
        self.config = {"repository": REPOSITORY, "branch": "staging", "base": "main", "promote": True, "work": str(self.root),
                       "publish": str(self.root / "publish.json"), "state_dir": str(self.root / "state"),
                       "decisions": str(self.root / "decisions.md"), "tests": {"minutes": 1, "poll_seconds": 0.1}}
        if self.forge:
            self.config["forge"] = {"kind": "forgejo", "api": f"http://127.0.0.1:{self.port}/rehearsal/api/v1", "repository": REPOSITORY,
                                    "token_file": str(self.root / "token")}
        else:
            self.github.git("config", "user.name", "GitHub")
            self.github.git("config", "user.email", "github@example.invalid")
        (self.root / "state" / "tested").write_text(self.origin("rev-parse", STAGING) + "\n")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.actions.stopping = True
        self.actions.join(60)
        if self.forge:
            self.forge.send_signal(signal.SIGTERM)
            self.forge.wait(30)
        self.temporary.cleanup()

    def say(self, line):
        self.transcript.append(line)
        if self.echo:
            print(line, flush=True)

    def git(self, *arguments):
        return subprocess.run(["git", "-C", self.work, *arguments], check=True, env=self.environment, capture_output=True, text=True).stdout.strip()

    def origin(self, *arguments):
        return subprocess.run(["git", "-C", self.origin_path, *arguments], check=True, env=self.environment, capture_output=True, text=True).stdout.strip()

    def commit(self, message, files):
        for path, text in files.items():
            target = self.work / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(text)
            target.chmod(0o755 if text.startswith("#!") else 0o644)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD")

    def seed(self):
        files = {".buckconfig": BUCKCONFIG, ".buckroot": "", "prelude.bzl": "", "platforms/defs.bzl": RULES, "toolchains/BUCK": "", ".gitignore": "buck-out\n",
                 "platforms/BUCK": 'load(":defs.bzl", "host")\nhost(name = "host", visibility = ["PUBLIC"])\n'}
        for name in ("affected_tests.py", "cache_guard.py", "linux_test.py", "test_shards.py", "timing.py"):
            files[f"buck2/{name}"] = (TREE / "buck2" / name).read_text()
        for project in PROJECTS:
            files |= {f"{project}/BUCK": ABOVE_BUCK if project == "above" else PROJECT_BUCK, f"{project}/value": "good\n", f"{project}/input": "fine\n",
                      f"{project}/check.sh": f"if [[ {project} == gamma ]] && rm {self.flaky} 2>/dev/null; then echo 'test gamma::sometimes ... FAILED'; exit 1; fi\n"
                                             f"grep -q good {project}/value || {{ echo 'test {project}::value_is_good ... FAILED'; exit 1; }}\n"}
        self.commit("the tree", files)
        self.git("push", "-q", "origin", "HEAD:main", "HEAD:staging")

    def start_forge(self):
        with socket.socket() as one, socket.socket() as two:
            one.bind(("127.0.0.1", 0))
            two.bind(("127.0.0.1", 0))
            self.port, self.admin_port = one.getsockname()[1], two.getsockname()[1]
        (self.root / "token").write_text("lane-token\n")
        (self.root / "admin-token").write_text("admin-token\n")
        (self.root / "forge.toml").write_text(f'public_url = "https://fake-forge.invalid"\nlisten = "127.0.0.1:{self.port}"\n'
                                              f'admin_listen = "127.0.0.1:{self.admin_port}"\nadmin_token_file = "admin-token"\n'
                                              '[forges.rehearsal]\ntoken_file = "token"\n')
        log = open(self.root / "forge.log", "w")
        forge = subprocess.Popen([os.environ["FAKE_FORGE"], "serve", "--config", self.root / "forge.toml"], stdout=log, stderr=log)
        log.close()
        deadline = time.monotonic() + 30
        while True:
            try:
                self.admin("GET", "/state")
                return forge
            except OSError:
                if forge.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError(f"the fake forge did not start: {(self.root / 'forge.log').read_text()}") from None
                time.sleep(0.05)

    def admin(self, method, path, body=None):
        request = urllib.request.Request(f"http://127.0.0.1:{self.admin_port}/admin/v1{path}", method=method,
                                         data=json.dumps(body).encode() if body is not None else None,
                                         headers={"Authorization": "Bearer admin-token", "Content-Type": "application/json"} if body is not None
                                         else {"Authorization": "Bearer admin-token"})
        with urllib.request.urlopen(request, timeout=10) as answer:
            return json.load(answer)

    def on_forge(self, method, path, body=None):
        return self.admin(method, f"/forges/rehearsal/repos/{REPOSITORY}{path}", body)

    def items(self):
        """Every issue and pull request on the forge, by number."""
        return {int(number): item for number, item in self.admin("GET", "/state")["rehearsal"]["repositories"][REPOSITORY]["items"].items()}

    def open_pull(self, title, files, number=None):
        """Opens a green pull request with these files changed on main; or gives one a new head."""
        self.git("fetch", "-q", "origin")
        self.git("checkout", "-q", "--detach", "origin/main")
        head = self.commit(title, files)
        branch = f"pull-{title.replace(' ', '-')}"
        self.git("push", "-q", "origin", f"+HEAD:refs/heads/{branch}")
        if number is None:
            number = self.on_forge("POST", "/pulls", {"head": branch, "base": "main", "title": title})["number"]
        self.on_forge("POST", f"/pulls/{number}/push", {"sha": head})
        self.on_forge("PUT", f"/pulls/{number}/checks", {"state": "success"})
        self.say(f"forge: #{number} {title} is open and green at {head[:12]}")
        return number

    def label(self, number, *labels):
        """Gives a pull request exactly these labels."""
        self.on_forge("PUT", f"/issues/{number}/labels", {"labels": labels})
        self.say(f"forge: #{number} is labelled {', '.join(labels) or 'nothing'}")

    def open_stack(self, *layers):
        """Opens and links one pull request per (title, files), each on the one before, on GitHub."""
        self.git("checkout", "-q", "--detach", "origin/main")
        base, numbers = "main", []
        for title, files in layers:
            branch = title.replace(" ", "-")
            head = self.commit(title, files)
            self.git("push", "-q", "origin", f"HEAD:refs/heads/{branch}")
            numbers.append(self.github.open(branch, base))
            self.github.check(numbers[-1])
            self.say(f"github: #{numbers[-1]} {title} is open on {base}, its Test skipped on purpose, at {head[:12]}")
            base = branch
        if len(numbers) > 1:
            self.github.link(*numbers)
        self.github.save()
        return numbers

    def push_main(self, message, files):
        """A push to main past the lane, by hand."""
        self.git("fetch", "-q", "origin")
        self.git("checkout", "-q", "--detach", "origin/main")
        commit = self.commit(message, files)
        self.git("push", "-q", "origin", "HEAD:main")
        self.say(f"by hand: pushed {commit[:12]} to main: {message}")
        return commit

    def lane(self, meanwhile=None):
        """One pass of the driver, then GitHub's side of what it merged. Returns the batch's record.
        `meanwhile` happens during its trial."""
        self.say("-- a pass of the lane")
        (self.root / "config.json").write_text(json.dumps(self.config))
        before = len(self.records())
        trials = set(self.meeting.glob("trial-*"))
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            running = pool.submit(subprocess.run, [sys.executable, self.root / "lane" / "drive", "--config", self.root / "config.json"],
                                  env=self.environment, capture_output=True, text=True)
            while meanwhile and set(self.meeting.glob("trial-*")) == trials and not running.done():
                time.sleep(0.05)
            if meanwhile:
                meanwhile()
            done = running.result()
        for line in done.stdout.splitlines():
            self.say(line)
        if done.returncode != 0 or self.actions.failure:
            raise AssertionError(f"the pass failed ({done.returncode}): {done.stderr}\n{self.actions.failure!r}")
        new = self.records()[before:]
        if self.github:  # it merged for itself
            pushed, self.github = len(self.github.state["pushes"]), GitHub(self.root)
            self.actions.queue += [sha for _, sha in self.github.state["pushes"][pushed:]]
        landed = []
        for promotion in (r for r in new if r["kind"] == "promotion" and self.forge):
            for pull in promotion["pulls"]:
                if pull["merged"]:
                    landed.append(self.squash(pull["number"], pull["head"]))
        self.actions.queue += landed
        while self.actions.queue:
            if self.actions.failure:
                raise AssertionError(repr(self.actions.failure))
            time.sleep(0.05)
        return next((r for r in new if r["kind"] in ("batch", "push")), None)

    def squash(self, number, head):
        self.git("fetch", "-q", "origin")
        self.git("checkout", "-q", "--detach", "origin/main")
        self.git("merge", "-q", "--squash", head)
        self.git("commit", "-q", "-m", f"squashed #{number}")
        self.git("push", "-q", "origin", "HEAD:main")
        self.merged.add(number)
        return self.git("rev-parse", "HEAD")

    def records(self):
        path = self.root / "state" / "batches.jsonl"
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def holds(self):
        return json.loads((self.root / "state" / "holds.json").read_text())

    def overlapped(self, commit):
        """Whether the commit's trial and its tests each saw the other running."""
        return all((self.meeting / saw).exists() for saw in (f"trial-{commit}-saw-tests", f"tests-{commit}-saw-trial"))

    def measured(self, tests):
        """What earlier runs recorded of these tests, in seconds: the split goes by it."""
        (self.root / "actions" / "times.json").write_text(json.dumps({"tests": tests, "builds": {}, "cases": {}}))

    def trial_outlasts(self, attempt):
        """From now on a trial ends only once this attempt of the commit's tests has started."""
        (self.meeting / "trial-outlasts-attempt").write_text(str(attempt))


def passes(lane):
    """A batch that passes merges. Main runs once for it, on its last commit, and without the Linux tests."""
    lane.open_pull("alpha two", {"alpha/value": "good two\n"})
    lane.open_pull("beta two", {"beta/value": "good two\n"})
    lane.lane()


def real_failure(lane):
    """A batch with a real failure: only the pull request that can cause it is held."""
    lane.open_pull("alpha two", {"alpha/value": "good two\n"})
    lane.open_pull("beta breaks", {"beta/value": "bad\n"})
    lane.open_pull("gamma two", {"gamma/value": "good two\n"})
    lane.lane()
    lane.lane()


def fails_once(lane):
    """A batch with a test that fails once: it merges, and the test's issue says so."""
    lane.open_pull("gamma two", {"gamma/value": "good two\n"})
    lane.flaky.touch()
    lane.trial_outlasts(2)  # the rerun does not wait for the trial to end
    lane.lane()
    lane.trial_outlasts(1)


def main_broken(lane):
    """A batch on a main that is itself broken: nobody is held, and the fix gets through."""
    lane.push_main("delta breaks", {"delta/input": "broken\n"})
    lane.open_pull("above two", {"above/value": "good two\n"})
    lane.lane()  # the batch fails to build what its test needs and none of it touches
    lane.lane()  # main alone fails too
    lane.lane()  # the same batch is not tried again
    lane.open_pull("delta mended", {"delta/input": "mended\n"})
    lane.lane()


def lands_in_part(lane):
    """A batch whose last pull request gets a new head while it is tested: only the first lands, so
    main has a tree nobody tested, and no later push cancels its run, which covers it."""
    lane.open_pull("alpha two", {"alpha/value": "good two\n"})
    beta = lane.open_pull("beta two", {"beta/value": "good two\n"})
    lane.lane(meanwhile=lambda: lane.open_pull("beta three", {"beta/value": "good three\n"}, beta))


def review_blocks(lane):
    """Reviews with blocking findings: one written before the batch, one during its trial. Neither pull
    request merges, a new head alone changes nothing, and both merge once the label is taken off."""
    alpha = lane.open_pull("alpha two", {"alpha/value": "good two\n"})
    beta = lane.open_pull("beta two", {"beta/value": "good two\n"})
    lane.open_pull("gamma two", {"gamma/value": "good two\n"})
    lane.label(alpha, "review: blocking")
    lane.lane(meanwhile=lambda: lane.label(beta, "review: blocking"))
    lane.open_pull("alpha three", {"alpha/value": "good three\n"}, alpha)
    lane.lane()
    lane.label(alpha)
    lane.label(beta)
    lane.lane()


def two_jobs_fail(lane):
    """A batch whose tests are split into jobs, two of which fail, each for another pull request: the
    rerun repeats those two alone, and the lane puts their reports together."""
    lane.measured({f"root//{project}:check": 3600.0 for project in PROJECTS})
    lane.open_pull("alpha two", {"alpha/value": "good two\n"})
    lane.open_pull("beta breaks", {"beta/value": "bad\n"})
    lane.open_pull("gamma breaks", {"gamma/value": "bad\n"})
    for _ in range(4):
        lane.lane()


def stack(lane):
    """A batch with a stack whose top layer fails, and a pull request beside it: only that layer is
    held. The two below it land in one push, and main runs only for the push after it, the batch's."""
    lane.open_stack(("alpha two", {"alpha/value": "good two\n"}), ("beta two", {"beta/value": "good two\n"}), ("gamma breaks", {"gamma/value": "bad\n"}))
    lane.open_stack(("delta two", {"delta/value": "good two\n"}))
    lane.lane()
    lane.lane()


SCENARIOS = {scenario.__name__: scenario for scenario in (passes, real_failure, fails_once, main_broken, lands_in_part, review_blocks, two_jobs_fail, stack)}


def show(name):
    with Rehearsal(stacks=name == "stack") as lane:
        SCENARIOS[name](lane)
        issues = [item for item in lane.items().values() if item["title"].startswith("Unreliable")] if lane.forge else []
        for issue in issues:
            lane.say(f"forge: issue #{issue['number']} {issue['title']}\n" + textwrap.indent(issue["body"], "    "))
        return f"== {name}: {SCENARIOS[name].__doc__}\n" + "\n".join(lane.transcript)


if __name__ == "__main__":
    with concurrent.futures.ThreadPoolExecutor(7) as pool:
        for text in pool.map(show, sys.argv[1:] or SCENARIOS):
            print(text, end="\n\n", flush=True)
