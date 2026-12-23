#!/usr/bin/env python3
"""The Linux Test job's decisions and its report (#5207); buck2.yml runs each part.

    buck2/linux_test.py gate                          # does Test run for this event, and against what
    buck2/linux_test.py plan --base REV --out DIR [--reports DIR]    # what it builds and tests
    buck2/linux_test.py run build|tests --report FILE -- ARG...      # buck2 build|test ARG..., reported

The full Linux tests run once per staging batch (flotilla/docs/staging-lane.md):

- **A pull request** skips Test unless it is labelled `ci:full`.
- **A push to `staging`** tests a batch against the main commit its own message names (the
  `Staging-Batch:` trailer), never against the previous push: that may be a batch that failed,
  whose changes this one still carries. A batch that names `targets` is main alone, asked whether
  those fail there too: it runs only them. A batch of no pull request is main's own tree: nothing.
- **A push to `main`** skips Test when its tree is identical to a batch whose Test passed. Otherwise
  it is measured from what `main` held before the push: a stack lands as one push of several commits.
- Anything else, and any question that cannot be answered, runs Test.

`gate` writes `base` and `test` to $GITHUB_OUTPUT. When Test is skipped it leaves a notice titled
"Test skipped on purpose" on its own check run. A job GitHub skipped because an earlier one failed
has the same `skipped` conclusion; the notice is how the staging lane tells the two apart.

`plan` writes DIR/targets.txt and DIR/tests.txt, and `build` (`all`, or how many targets), `count`
(how many tests) and `scope` to $GITHUB_OUTPUT. A rerun of a batch's job, given the earlier
attempts' reports in --reports, takes only the tests that failed (`scope=failed`).

`run` writes FILE: whether it passed and each target that failed, with the test cases its output
names and the batch's pull requests that can affect it (Buck's `rdeps` over what each one changed).
A run that failed without naming a target (a lost runner, a crash) says so by an empty list, or by
leaving no report at all.
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

import affected_tests

STAGING, MAIN = "refs/heads/staging", "refs/heads/main"
TRAILER = "Staging-Batch: "
CHECK = "Test"
# A crash or a full disk can fail every case of a target; an issue's body has a size limit.
MAX_CASES = 10


def git(*args):
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout.strip()


def gh(*args):
    return subprocess.run(["gh", *args], check=True, capture_output=True, text=True).stdout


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


def test_passed(repository, commit):
    """Whether the newest Test check run of a commit succeeded."""
    answer = json.loads(gh("api", f"repos/{repository}/commits/{commit}/check-runs?check_name={CHECK}&filter=latest&per_page=100"))
    runs = [run for run in answer["check_runs"] if run["name"] == CHECK]
    return bool(runs) and max(runs, key=lambda run: run["id"])["conclusion"] == "success"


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


def decide(event, ref, repository, pull=None, base_ref="main", before=None):
    """(the commit to compare with, why Test is skipped or None)."""
    if event == "pull_request":
        base = git("merge-base", f"origin/{base_ref}", "HEAD")
        try:
            labels = gh("pr", "view", pull, "--repo", repository, "--json", "labels", "--jq", ".labels[].name").splitlines()
        except (OSError, subprocess.CalledProcessError) as error:
            print(f"could not read the pull request's labels, so Test runs: {error}", file=sys.stderr)
            return base, None
        return base, None if "ci:full" in labels else "the staging lane tests this pull request in its batch; label it ci:full to run Test here"
    if ref == STAGING:
        contents = trailer("HEAD")
        if contents is None:  # pushed by hand
            return git("merge-base", "origin/main", "HEAD"), None
        base = contents["base"]
        if subprocess.run(["git", "merge-base", "--is-ancestor", base, "HEAD"]).returncode != 0:
            sys.exit(f"linux_test: the batch names {base} as its base, which it does not contain")
        if event == "push" and not contents["pulls"] and not contents.get("targets"):
            return base, "the batch holds no pull request: it is main's own tree"
        return base, None
    base = git("rev-parse", "HEAD^")
    if before and subprocess.run(["git", "merge-base", "--is-ancestor", before, "HEAD^"], stderr=subprocess.DEVNULL).returncode == 0:
        base = before
    if event == "push" and ref == MAIN:
        try:
            batch = passed_batch(repository, "HEAD")
        except (OSError, subprocess.CalledProcessError, ValueError, KeyError) as error:
            print(f"could not read the staging batches, so Test runs: {error}", file=sys.stderr)
            return base, None
        if batch:
            return base, f"this tree is staging batch {batch}'s, whose Test passed"
    return base, None


def gate(_args):
    env = os.environ
    base, skipped = decide(env["EVENT"], env["REF"], env["GITHUB_REPOSITORY"], env.get("PR"), env.get("BASE_REF") or "main", env.get("BEFORE"))
    if skipped:
        print(f"::notice title={CHECK} skipped on purpose::{skipped}")
    output(base=base, test="false" if skipped else "true")


def failed_before(reports):
    """The tests the newest earlier attempt that named any failed, or [] when a full run is due: no
    attempt named one, or it failed to build, so its tests never ran."""
    newest = None
    for path in sorted(Path(reports).rglob("*.json")) if reports and Path(reports).is_dir() else []:
        report = json.loads(path.read_text(encoding="utf-8"))
        if report["failed"] and (newest is None or report["attempt"] > newest["attempt"]):
            newest = report
    return [entry["target"] for entry in newest["failed"]] if newest and newest["stage"] == "tests" else []


def plan(args):
    contents = trailer("HEAD") if os.environ["REF"] == STAGING else None
    asked = (contents or {}).get("targets")
    again = failed_before(args.reports)
    scope, build, tests = "selected", None, None
    if again:
        scope, build, tests = "failed", [], again
    elif asked:
        # A target only the held pull requests have cannot fail on main.
        scope = "asked"
        build = sorted(affected_tests.uquery("//...") & set(asked))
        tests = sorted(affected_tests.uquery(affected_tests.TESTS.format("//...")) & set(asked))
    else:
        tests = sorted(affected_tests.affected(args.base, "HEAD", affected_tests.TESTS))
        if os.environ["EVENT"] == "pull_request":
            build = sorted(affected_tests.affected(args.base, "HEAD", affected_tests.BUILD))
    out = Path(args.out)
    (out / "targets.txt").write_text("".join(f"{t}\n" for t in build or []))
    (out / "tests.txt").write_text("".join(f"{t}\n" for t in tests))
    output(build="all" if build is None else len(build), count=len(tests), scope=scope)
    summary = f"Building {'every target' if build is None else f'{len(build)} targets'} and testing {len(tests)} against {args.base} (scope: {scope})\n"
    print(summary, end="")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as file:
            file.write(summary)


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
    return {pull["number"]: affected_tests.affected(*merges[pull["head"]], affected_tests.BUILD) if pull["head"] in merges else set()
            for pull in contents["pulls"]}


def run(args):
    report = {"attempt": int(os.environ.get("GITHUB_RUN_ATTEMPT", "1")), "stage": args.stage, "passed": False, "failed": []}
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
    planning = commands.add_parser("plan")
    planning.add_argument("--base", required=True)
    planning.add_argument("--out", required=True)
    planning.add_argument("--reports")
    running = commands.add_parser("run")
    running.add_argument("stage", choices=["build", "tests"])
    running.add_argument("--report", required=True)
    # Buck's own arguments follow the first `--`, and may hold another.
    ours, separator, bucks = sys.argv[1:], "--", []
    if separator in ours:
        ours, bucks = ours[:ours.index(separator)], ours[ours.index(separator) + 1:]
    args = parser.parse_args(ours)
    args.arguments = bucks
    return {"gate": gate, "plan": plan, "run": run}[args.command](args)


if __name__ == "__main__":
    sys.exit(main())
