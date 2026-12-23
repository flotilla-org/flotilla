#!/usr/bin/env python3
"""When the Linux tests run, and what failed in them (#5207); buck2.yml runs each part.

    buck2/linux_test.py gate                          # do they run for this event, and against what
    buck2/linux_test.py asked --out DIR               # the targets a batch names, if it names some
    buck2/linux_test.py again --shard DIR --reports DIR --since N    # on a rerun, only what failed
    buck2/linux_test.py run build|tests --report FILE -- ARG...      # buck2 build|test ARG..., reported

The full Linux tests run once per staging batch (flotilla/docs/staging-lane.md):

- **A pull request** skips them unless it is labelled `ci:full`.
- **A push to `staging`** tests a batch against the main commit its own message names (the
  `Staging-Batch:` trailer), never against the previous push: that may be a batch that failed,
  whose changes this one still carries. A batch that names `targets` is main alone, asked whether
  those fail there too: it runs only them. A batch of no pull request is main's own tree: nothing.
- **A push to `main`** skips them when its tree is identical to a batch whose Test passed.
- Anything else, and any question that cannot be answered, runs them.

A batch lands on `main` as one push per pull request, and only the last has the batch's tree. So a
push that `main` has already moved on from runs nothing here, no macOS, Windows or Clippy job either:
the push after it does, measured from the last commit whose jobs did run (`last_run`). A push that is
a step of a passed batch waits up to $WAIT seconds for the next one. When none comes (the forge
refused it), it runs like any other, so `main`'s newest commit always runs.

`gate` writes `base`, `test`, `others` (whether the jobs beside the Linux tests run) and `attempt`
(the run's) to $GITHUB_OUTPUT. When it skips them it
leaves a notice titled "Test skipped on purpose" on its own check run. A job GitHub skipped because
an earlier one failed has the same `skipped` conclusion; the notice is how the staging lane tells
the two apart.

test_shards.py splits the tests into jobs, and each job reports for itself. `again` cuts a rerun
job's tests.txt down to those that failed in it before, and empties its targets.txt. The reports
from before attempt `--since`, when the split was made, are of other jobs and are not read.

`run` writes FILE: the job ($SHARD) and attempt, whether it passed, and each target that failed,
with the test cases its output names and the batch's pull requests that can affect it
(affected_tests.py over what each one changed). A run that failed without naming a target (a lost
runner, a crash) says so by an empty list, or by leaving no report at all.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path

import affected_tests

STAGING, MAIN = "refs/heads/staging", "refs/heads/main"
TRAILER = "Staging-Batch: "
CHECK, SELECT = "Test", "Buck2: select"
MOVED_ON = "Main moved on"
# A crash or a full disk can fail every case of a target; an issue's body has a size limit.
MAX_CASES = 10


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()


def gh(*args):
    return subprocess.run(["gh", *args], check=True, capture_output=True, text=True).stdout


def attempt():
    return int(os.environ.get("GITHUB_RUN_ATTEMPT", "1"))


def output(**values):
    path = os.environ.get("GITHUB_OUTPUT")
    lines = "".join(f"{name}={value}\n" for name, value in values.items())
    print(lines, end="")
    if path:
        with open(path, "a", encoding="utf-8") as file:
            file.write(lines)


def trailer(commit):
    """What a staging batch's own message says it holds, or None for any other commit."""
    for line in git("log", "-1", "--format=%B", commit).splitlines():
        if line.startswith(TRAILER):
            return json.loads(line[len(TRAILER):])
    return None


def newest_check(repository, commit, name):
    """A commit's newest check run of this name, or None."""
    answer = json.loads(gh("api", f"repos/{repository}/commits/{commit}/check-runs?check_name={urllib.parse.quote(name)}&filter=latest&per_page=100"))
    return max((run for run in answer["check_runs"] if run["name"] == name), key=lambda run: run["id"], default=None)


def test_passed(repository, commit):
    check = newest_check(repository, commit, CHECK)
    return check is not None and check["conclusion"] == "success"


def passed_batch(repository, commit):
    """The staging batch with this commit's tree whose Test passed, or None."""
    tree = git("rev-parse", f"{commit}^{{tree}}")
    for line in git("log", "--first-parent", "--format=%H %T", "refs/remotes/origin/staging").splitlines():
        batch, its_tree = line.split()
        if its_tree != tree:
            continue
        contents = trailer(batch)
        # Main alone was given some targets or none: its Test says nothing of the whole tree.
        if contents and contents["pulls"] and not contents.get("targets") and test_passed(repository, batch):
            return batch
    return None


def step_of_batch(repository, commit):
    """The staging batch whose Test passed that this commit's tree is a step of, or None: the batch
    was made by merging its pull requests one by one, as they are then squashed onto main."""
    tree = git("rev-parse", f"{commit}^{{tree}}")
    # One that is landing was tested lately.
    for batch in git("log", "--first-parent", "-n", "10", "--format=%H", "refs/remotes/origin/staging").splitlines():
        contents = trailer(batch)
        if contents and contents["pulls"] and tree in git("log", "--first-parent", "--format=%T", f"{contents['base']}..{batch}^2").split() \
                and test_passed(repository, batch):
            return batch
    return None


def moved_on(seconds):
    """Whether main holds something newer than this commit, or does within this time."""
    deadline = time.monotonic() + seconds
    while True:
        git("fetch", "--quiet", "origin", "main")
        if git("rev-parse", "FETCH_HEAD") != git("rev-parse", "HEAD"):
            return True
        if time.monotonic() >= deadline:
            return False
        time.sleep(5)


def last_run(repository):
    """The newest commit of main before this one whose jobs ran: what this run is measured from. One
    whose select job has not said so yet may still leave them to this run, so it does not count, and
    neither does a commit that was not the last of its push, as in a stack: it has no run."""
    commits = git("log", "--first-parent", "-n", "50", "--format=%H", "HEAD^").splitlines()
    for commit in commits:
        try:
            select = newest_check(repository, commit, SELECT)
            if select and select["conclusion"] == "success" \
                    and MOVED_ON not in gh("api", f"repos/{repository}/check-runs/{select['id']}/annotations?per_page=100", "--jq", ".[].title").splitlines():
                return commit
        except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
            print(f"could not read what ran on {commit}: {error}", file=sys.stderr)
            break
    return commits[-1]


def decide(event, ref, repository, pull=None, base_ref="main", wait=0):
    """(the commit to compare with, why Test is skipped or None, whether the other jobs run)."""
    if event == "pull_request":
        base = git("merge-base", f"origin/{base_ref}", "HEAD")
        try:
            labels = gh("pr", "view", pull, "--repo", repository, "--json", "labels", "--jq", ".labels[].name").splitlines()
        except (OSError, subprocess.CalledProcessError) as error:
            print(f"could not read the pull request's labels, so Test runs: {error}", file=sys.stderr)
            return base, None, True
        return base, None if "ci:full" in labels else "the staging lane tests this pull request in its batch; label it ci:full to run Test here", True
    if ref == STAGING:
        contents = trailer("HEAD")
        if contents is None:  # pushed by hand
            return git("merge-base", "origin/main", "HEAD"), None, False
        base = contents["base"]
        if subprocess.run(["git", "merge-base", "--is-ancestor", base, "HEAD"]).returncode != 0:
            sys.exit(f"linux_test: the batch names {base} as its base, which it does not contain")
        if event == "push" and not contents["pulls"] and not contents.get("targets"):
            return base, "the batch holds no pull request: it is main's own tree", False
        return base, None, False
    if ref != MAIN:
        return git("rev-parse", "HEAD^"), None, True
    base = last_run(repository)
    if event == "push":
        try:
            batch = passed_batch(repository, "HEAD")
            if moved_on(wait if not batch and step_of_batch(repository, "HEAD") else 0):
                return base, "main has moved on: the run of its newest commit covers this one", False
        except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
            print(f"could not read the staging batches or main, so Test runs: {error}", file=sys.stderr)
            return base, None, True
        if batch:
            return base, f"this tree is staging batch {batch}'s, whose Test passed", True
    return base, None, True


def gate(_args):
    env = os.environ
    base, skipped, others = decide(env["EVENT"], env["REF"], env["GITHUB_REPOSITORY"], env.get("PR"), env.get("BASE_REF") or "main", int(env["WAIT"]))
    if skipped:
        print(f"::notice title={CHECK} skipped on purpose::{skipped}")
    if env["REF"] == MAIN and not others:
        print(f"::notice title={MOVED_ON}::{skipped}")
    output(base=base, test="false" if skipped else "true", others="true" if others else "false", attempt=attempt())


def write_lines(path, lines):
    Path(path).write_text("".join(f"{line}\n" for line in lines), encoding="utf-8")


def asked(args):
    """Whether this commit is main asked about some targets; if so, writes them as the selection."""
    targets = (trailer("HEAD") or {}).get("targets") if os.environ["REF"] == STAGING else None
    if targets:
        # A target only the held pull requests have cannot fail on main.
        for name, template in (("targets", affected_tests.BUILD), ("tests", affected_tests.TESTS)):
            write_lines(Path(args.out) / f"{name}.txt", sorted(affected_tests.uquery(template.format("//...")) & set(targets)))
    print("true" if targets else "false")


def failed_before(reports, since):
    """The tests that failed in the newest attempt of this job that named any, or [] when all of the
    job is due: no attempt named one, or it failed to build, so its tests never ran."""
    newest = None
    for path in sorted(Path(reports).rglob("*.json")) if Path(reports).is_dir() else []:
        report = json.loads(path.read_text(encoding="utf-8"))
        if report["failed"] and report["attempt"] >= since and (newest is None or report["attempt"] > newest["attempt"]):
            newest = report
    return [entry["target"] for entry in newest["failed"]] if newest and newest["stage"] == "tests" else []


def again(args):
    failed = failed_before(args.reports, args.since)
    if failed:
        write_lines(Path(args.shard) / "tests.txt", failed)
        write_lines(Path(args.shard) / "targets.txt", [])
        print(f"a rerun: only the {len(failed)} tests that failed")


class Reading:
    """What Buck's output says about its tests: which failed, and the cases each one's output names.

    The console prefixes each line it prints with a time; the summary at the end has none."""

    RESULT = re.compile(r"^(?:\[[^\]]*\] )?\S+ (Pass|Fail|Timeout|Fatal|Skip|Omit|Infra Failure): (\S+)")
    CASE = re.compile(r"^(?:\[[^\]]*\] )?(?:test (\S+) \.\.\. FAILED|(?:FAIL|ERROR): (\w+ \([\w.]+\)))\s*$")
    SECTION = re.compile(r"^\d+ (?:TESTS?|BUILDS?|INFRA)\b.*[A-Z]$")
    LISTED = re.compile(r"^  \S+ (\S+//\S+) \(")

    def __init__(self):
        self.failed, self.cases = set(), {}
        self.current = None
        self.listing = False

    def line(self, text):
        result = self.RESULT.match(text)
        if result:
            self.current = result[2]
            if result[1] in ("Fail", "Timeout", "Fatal", "Infra Failure"):
                self.failed.add(result[2])
            return
        case = self.CASE.match(text)
        if case and self.current:
            cases = self.cases.setdefault(self.current, [])
            name = case[1] or case[2]
            if name not in cases:
                cases.append(name)
            return
        if self.SECTION.match(text):
            self.listing = "SKIP" not in text and "OMIT" not in text
        elif self.listing and self.LISTED.match(text):
            self.failed.add(self.LISTED.match(text)[1])


def build_failures(path):
    """Each target Buck's build report says failed, with the targets whose own actions failed: a
    broken library fails everything above it, and only what changed the library is to blame."""
    try:
        results = json.loads(Path(path).read_text(encoding="utf-8"))["results"]
    except (OSError, ValueError, KeyError):
        return {}
    failed = {}
    for target, result in results.items():
        if result.get("success") == "SUCCESS":
            continue
        errors = result.get("errors", []) + [e for c in result.get("configured", {}).values() for e in c.get("errors", [])]
        owners = {((e.get("action_error") or {}).get("key") or {}).get("owner", "").split(" ")[0] for e in errors} - {""}
        failed[target] = owners or {target}
    return failed


def affected_by_pull(contents):
    """Every target each of the batch's pull requests can affect. The batch is main with each one
    merged in turn, so a pull request's change is its merge against that merge's first parent."""
    merges = {}
    for line in git("log", "--merges", "--first-parent", "--format=%H %P", f"{contents['base']}..HEAD^2").splitlines():
        commit, first, *heads = line.split()
        for head in heads:
            merges[head] = (first, commit)
    # One main already holds was merged without a commit, and changes nothing.
    merged = [pull for pull in contents["pulls"] if pull["head"] in merges]
    found = affected_tests.affected_by_each([merges[pull["head"]] for pull in merged])
    return {pull["number"]: set() for pull in contents["pulls"]} | {pull["number"]: targets for pull, targets in zip(merged, found)}


def run(args):
    report = {"shard": os.environ["SHARD"], "attempt": attempt(), "stage": args.stage, "passed": False, "failed": []}
    reading = Reading()
    with tempfile.TemporaryDirectory() as scratch:
        built = os.path.join(scratch, "build-report.json")
        command = ["buck2", "test" if args.stage == "tests" else "build", "--build-report", built, *args.arguments]
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")

        def copy(source, sink):
            for text in source:
                sink.write(text)
                sink.flush()
                reading.line(text.rstrip("\n"))

        copies = [threading.Thread(target=copy, args=pair) for pair in ((process.stdout, sys.stdout), (process.stderr, sys.stderr))]
        for thread in copies:
            thread.start()
        for thread in copies:
            thread.join()
        status = process.wait()
        unbuilt = build_failures(built) if status else {}
    report["passed"] = status == 0
    if status:
        causes = {target: {target} for target in reading.failed}
        if args.stage == "tests":
            causes.update(unbuilt)
        else:
            causes.update({owner: {owner} for owners in unbuilt.values() for owner in owners})
        contents = trailer("HEAD") if os.environ["REF"] == STAGING else None
        by_pull = None
        if causes and contents:
            try:
                by_pull = affected_by_pull(contents)
            except (ValueError, subprocess.CalledProcessError) as error:
                # The report still names what failed; the lane then blames the whole batch.
                print(f"linux_test: could not ask Buck which pull requests affect the failures: {error!r}", file=sys.stderr)
        for target in sorted(causes):
            entry = {"target": target, "cases": reading.cases.get(target, [])[:MAX_CASES]}
            if by_pull is not None:
                entry["pulls"] = sorted(number for number, targets in by_pull.items() if causes[target] & targets)
            report["failed"].append(entry)
        for entry in report["failed"]:
            blamed = "" if "pulls" not in entry else f"; the batch's pull requests that can affect it: {', '.join('#%d' % n for n in entry['pulls']) or 'none'}"
            print(f"linux_test: {args.stage} failed: {entry['target']}{blamed}")
    Path(args.report).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return status


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("gate")
    commands.add_parser("asked").add_argument("--out", required=True)
    rerun = commands.add_parser("again")
    rerun.add_argument("--shard", required=True)
    rerun.add_argument("--reports", required=True)
    rerun.add_argument("--since", type=int, required=True)
    running = commands.add_parser("run")
    running.add_argument("stage", choices=["build", "tests"])
    running.add_argument("--report", required=True)
    # Buck's own arguments follow the first `--`, and may hold another.
    ours, separator, bucks = sys.argv[1:], "--", []
    if separator in ours:
        ours, bucks = ours[:ours.index(separator)], ours[ours.index(separator) + 1:]
    args = parser.parse_args(ours)
    args.arguments = bucks
    return {"gate": gate, "asked": asked, "again": again, "run": run}[args.command](args)


if __name__ == "__main__":
    sys.exit(main())
