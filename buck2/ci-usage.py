#!/usr/bin/env python3
"""CI wall time and runner time from the GitHub Actions API (#5004, step 0).

    buck2/ci-usage.py [--pushes N] [--prs N] [--json FILE] [--workflow NAME ...]

For the last N pushes to main and the last N pull-request heads, it reads every
workflow run for that commit and its jobs, and prints per commit:

- wall: first job start to last job end, across every workflow;
- runner minutes per OS (sum of job durations; Linux, macOS, Windows,
  self-hosted), the measure of resource use GitHub bills;
- wait: the longest a job waited from its run's creation to its start,
  which counts both runner queueing and waiting on the jobs it needs.

Then the median and range of each over the commits, and the same per workflow.
Runs still in progress are skipped. Needs `gh` authenticated; the repository is
flotilla-org/flotilla unless --repo names another.

Every PR of the Buck2 cut-over (#5004) reports this before and after.
"""
import argparse
import collections
import datetime as dt
import json
import statistics
import subprocess
import sys


def gh(path, repo):
    out = subprocess.run(["gh", "api", "-H", "Accept: application/vnd.github+json",
                          f"repos/{repo}/{path}"], check=True, capture_output=True, text=True).stdout
    return json.loads(out)


def ts(s):
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00"))


def os_of(labels):
    joined = " ".join(labels).lower()
    if "self-hosted" in joined:
        return "self-hosted"
    if "macos" in joined:
        return "macos"
    if "windows" in joined:
        return "windows"
    return "linux"


def runs_for(repo, event, count):
    """The last `count` distinct head commits for an event, each with its runs."""
    by_sha = collections.OrderedDict()
    page = 1
    while len(by_sha) < count + 1 and page <= 20:
        q = f"actions/runs?per_page=100&page={page}&event={event}"
        if event == "push":
            q += "&branch=main"
        runs = gh(q, repo)["workflow_runs"]
        if not runs:
            break
        for r in runs:
            by_sha.setdefault(r["head_sha"], []).append(r)
        page += 1
    done = [(sha, rs) for sha, rs in by_sha.items() if all(r["status"] == "completed" for r in rs)]
    return done[:count]


def measure(repo, runs, only):
    per_os = collections.Counter()
    per_wf = {}
    first = last = None
    queue = 0.0
    for r in runs:
        if only and r["name"] not in only:
            continue
        jobs = gh(f"actions/runs/{r['id']}/jobs?per_page=100&filter=latest", repo)["jobs"]
        wf_min = 0.0
        wf_first = wf_last = None
        for j in jobs:
            if not j.get("started_at") or not j.get("completed_at") or j.get("conclusion") == "skipped":
                continue
            s, e = ts(j["started_at"]), ts(j["completed_at"])
            if e <= s:
                continue
            mins = (e - s).total_seconds() / 60
            per_os[os_of(j.get("labels") or [])] += mins
            wf_min += mins
            if j.get("created_at"):
                queue = max(queue, (s - ts(j["created_at"])).total_seconds() / 60)
            first = s if first is None or s < first else first
            last = e if last is None or e > last else last
            wf_first = s if wf_first is None or s < wf_first else wf_first
            wf_last = e if wf_last is None or e > wf_last else wf_last
        if wf_first:
            per_wf[r["name"]] = {"wall": (wf_last - wf_first).total_seconds() / 60, "runner": wf_min}
    return {
        "wall": (last - first).total_seconds() / 60 if first else 0.0,
        "runner": dict(per_os),
        "runner_total": sum(per_os.values()),
        "queue_max": queue,
        "workflows": per_wf,
    }


def spread(values):
    values = [v for v in values if v is not None]
    if not values:
        return "-"
    return f"{statistics.median(values):.0f} ({min(values):.0f}-{max(values):.0f})"


def report(title, rows):
    print(f"\n## {title}: {len(rows)} commits\n")
    print("| commit | wall min | runner min | linux | macos | windows | max wait |")
    print("|---|---|---|---|---|---|---|")
    for sha, m in rows:
        rn = m["runner"]
        print(f"| {sha[:9]} | {m['wall']:.0f} | {m['runner_total']:.0f} | {rn.get('linux', 0):.0f} "
              f"| {rn.get('macos', 0):.0f} | {rn.get('windows', 0):.0f} | {m['queue_max']:.0f} |")
    ms = [m for _, m in rows]
    print(f"| **median (range)** | {spread([m['wall'] for m in ms])} | {spread([m['runner_total'] for m in ms])} "
          f"| {spread([m['runner'].get('linux', 0) for m in ms])} | {spread([m['runner'].get('macos', 0) for m in ms])} "
          f"| {spread([m['runner'].get('windows', 0) for m in ms])} | {spread([m['queue_max'] for m in ms])} |")
    names = sorted({n for m in ms for n in m["workflows"]})
    print("\n| workflow | runs | wall min | runner min |")
    print("|---|---|---|---|")
    for n in names:
        got = [m["workflows"][n] for m in ms if n in m["workflows"]]
        print(f"| {n} | {len(got)} | {spread([g['wall'] for g in got])} | {spread([g['runner'] for g in got])} |")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--repo", default="flotilla-org/flotilla")
    ap.add_argument("--pushes", type=int, default=20)
    ap.add_argument("--prs", type=int, default=20)
    ap.add_argument("--workflow", action="append", default=[], help="only these workflow names")
    ap.add_argument("--json", help="also write the measurements here")
    a = ap.parse_args()
    out = {}
    for title, event, count in (("Pushes to main", "push", a.pushes), ("Pull requests", "pull_request", a.prs)):
        if count <= 0:
            continue
        rows = [(sha, measure(a.repo, rs, set(a.workflow))) for sha, rs in runs_for(a.repo, event, count)]
        report(title, rows)
        out[event] = {sha: m for sha, m in rows}
    if a.json:
        with open(a.json, "w") as f:
            json.dump(out, f, indent=1)


if __name__ == "__main__":
    sys.exit(main())
