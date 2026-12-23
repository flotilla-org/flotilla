#!/usr/bin/env python3
"""CI wall time and runner minutes per commit, from the GitHub Actions API (#5004).

    buck2/ci_usage.py SHA...                 # those commits' runs
    buck2/ci_usage.py --main N               # the last N pushes to main
    buck2/ci_usage.py --pr NUMBER            # every head commit of a pull request

For each commit: the wall time from its first job's start to its last job's
end, and the runner minutes of its jobs (each job's end less its start) by OS,
for every workflow run of the commit, and for the Buck2 workflow alone.
`test` is the Linux tests: the minutes from the Buck2 run's first job to the end
of its required check `Test`, the runner minutes of `Test`, of the test jobs it
waits for and of main's action cache job (#5292), and how many ran.
Skipped jobs take no runner. Needs `gh`, authenticated; GH_REPO names the
repository (default flotilla-org/flotilla). Use it before and after a CI change
and report both.
"""
import argparse
import datetime
import json
import os
import subprocess
import sys

REPO = os.environ.get("GH_REPO", "flotilla-org/flotilla")
TEST_JOBS = ("Test", "Buck2: tests ", "Buck2: action cache")


def gh(path):
    out = subprocess.run(["gh", "api", "--paginate", path], check=True, capture_output=True, text=True).stdout
    # --paginate concatenates JSON documents; split them.
    docs, decoder, i = [], json.JSONDecoder(), 0
    while i < len(out):
        while i < len(out) and out[i].isspace():
            i += 1
        if i >= len(out):
            break
        doc, i = decoder.raw_decode(out, i)
        docs.append(doc)
    return docs


def when(stamp):
    return datetime.datetime.fromisoformat(stamp.replace("Z", "+00:00"))


def os_of(job):
    labels = " ".join(job.get("labels") or []).lower()
    for name in ("windows", "macos", "darwin"):
        if name in labels:
            return "macos" if name == "darwin" else name
    return "linux"


def usage(sha, event=None):
    runs = [r for doc in gh(f"repos/{REPO}/actions/runs?head_sha={sha}&per_page=100") for r in doc["workflow_runs"]]
    if event:
        runs = [r for r in runs if r["event"] == event]
    total = {"linux": 0.0, "macos": 0.0, "windows": 0.0}
    buck = dict(total)
    starts, ends, buck_starts, buck_ends, pending = [], [], [], [], 0
    tests, test_end = [], None
    for run in runs:
        for doc in gh(f"repos/{REPO}/actions/runs/{run['id']}/jobs?per_page=100&filter=latest"):
            for job in doc["jobs"]:
                if job["conclusion"] == "skipped" or not job.get("started_at"):
                    continue
                if not job.get("completed_at"):
                    pending += 1
                    continue
                start, end = when(job["started_at"]), when(job["completed_at"])
                minutes = (end - start).total_seconds() / 60
                total[os_of(job)] += minutes
                starts.append(start)
                ends.append(end)
                if run["name"] == "Buck2":
                    buck[os_of(job)] += minutes
                    buck_starts.append(start)
                    buck_ends.append(end)
                    if job["name"].startswith(TEST_JOBS):
                        tests.append(minutes)
                    if job["name"] == "Test":
                        test_end = end
    wall = (max(ends) - min(starts)).total_seconds() / 60 if starts else 0
    buck_wall = (max(buck_ends) - min(buck_starts)).total_seconds() / 60 if buck_starts else 0
    test_wall = (test_end - min(buck_starts)).total_seconds() / 60 if test_end else 0
    return {"sha": sha[:10], "runs": len(runs), "pending_jobs": pending, "wall_min": round(wall, 1),
            "runner_min": {k: round(v, 1) for k, v in total.items()},
            "buck2_wall_min": round(buck_wall, 1), "buck2_runner_min": {k: round(v, 1) for k, v in buck.items()},
            "test": {"wall_min": round(test_wall, 1), "runner_min": round(sum(tests), 1), "jobs": len(tests)}}


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("sha", nargs="*")
    parser.add_argument("--main", type=int)
    parser.add_argument("--pr", type=int)
    args = parser.parse_args()
    shas, event = list(args.sha), None
    if args.main:
        commits = gh(f"repos/{REPO}/commits?sha=main&per_page={args.main}")[0]
        shas += [c["sha"] for c in commits[:args.main]]
        event = "push"
    if args.pr:
        shas += [c["sha"] for doc in gh(f"repos/{REPO}/pulls/{args.pr}/commits?per_page=100") for c in doc]
        event = "pull_request"
    if not shas:
        sys.exit(__doc__)
    for sha in shas:
        print(json.dumps(usage(sha, event)))


if __name__ == "__main__":
    main()
