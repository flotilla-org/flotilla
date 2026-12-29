#!/usr/bin/env python3
"""Split the selected Linux tests into jobs that run side by side (#5292).

    buck2/test_shards.py times --out FILE
    buck2/test_shards.py plan --tests FILE --targets FILE --times FILE --out PLAN
    buck2/test_shards.py shard N --plan PLAN --out DIR
    buck2/test_shards.py measure --log-dir DIR --cases DIR --out FILE
    buck2/test_shards.py record --times FILE --out FILE MEASURED...
    buck2/test_shards.py packages [--check]

`plan` splits the tests and targets buck2/affected_tests.py selected, from
what each cost in earlier runs: a shard's cost is its tests' time and the
building they need, which its tests share, over the runner's cores. It takes
the fewest shards that each end within GOAL minutes, at most MAX_SHARDS, so a
small change runs in one job. No list says where a test goes. One that no run
has measured counts as NEW_TEST seconds, and its first run records its time. A
selected target that no selected test needs is built by one of the shards. It
writes the plan and, under GitHub Actions, the job's `shards` output: the
matrix, with the system packages each shard needs (SYSTEM).

`shard` writes shard N's tests.txt and targets.txt into DIR. `measure` reads
what a shard's tests and builds took from its Buck2 event logs, and what each test
of a sharded test binary took from the files buck2/rust_shard.py left in
--cases, which deals that binary's tests out by them. `record` joins
the shards' measurements to the earlier times (half old, half new, which
evens out a slow runner), and `times` fetches the earlier times: the newest
`linux-target-times` artifacts of this repository's runs, on any branch. With
none, or no answer from GitHub, every test counts alike, and the split is
uneven but whole. `packages` prints every package a shard can need, which
names CI's action cache (buck2/action-cache); `--check` fails when SYSTEM
names a target the tree no longer has, or a package crew vessels lack
(CREW_IMAGE).

Run it from the tree's root with buck2 on PATH.
"""
import argparse
import collections
import io
import json
import os
import subprocess
import sys
import zipfile
from pathlib import Path

sys.dont_write_bytecode = True  # no __pycache__ in the tree
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import timing  # noqa: E402

CORES = 4  # GitHub's ubuntu-latest for a public repository
GOAL = 15  # minutes of building and testing a shard should end within
MAX_SHARDS = 6  # the organisation's concurrent jobs are shared
NEW_TEST = 20.0  # seconds, for a test no run has measured
CACHED = 0.2  # seconds for an action from the cache, whose own time is mostly its wait for others
SHARED = 2.0  # seconds: cheaper targets do not decide where a test goes
WEIGHTS = (1, 3)  # tries at the split, by how far shared building outweighs evenness
MOVES = 100  # at most, after each try
# Read across branches: rename it (here and in buck2.yml) to change its shape, or to drop what earlier runs
# recorded. `linux-test-times` had lost the minutes of every build of one or more (#5494).
ARTIFACT = "linux-target-times"
KINDS = ("tests", "builds", "cases")

# The system packages a target needs, by a target below it: a shard installs
# those of its tests and no others. `browsers` stands for the libraries
# Playwright's Chromium loads. The runner's image has sshd and Xvfb.
PIPEWIRE = ["libpipewire-0.3-dev", "pkg-config"]
SYSTEM = {
    "root//jackstay:jackstay-build-script-run": PIPEWIRE,
    "root//wheelhouse:jackstay-libs": PIPEWIRE,
    "root//jackstay:jackstay-net--vp9-build-script-run": ["libvpx-dev", "pkg-config"],
    "root//jackstay:sdl2": ["libsdl2-dev"],
    "root//wheelhouse:system-libs": [
        "libx11-dev", "libxext-dev", "libxrandr-dev", "libxrender-dev", "libgl1-mesa-dev", "libegl1-mesa-dev",
        "libwayland-dev", "wayland-protocols", "libfreetype6-dev", "xvfb", "xauth"],
    "root//wheelhouse:wayland-protocols": ["libwayland-dev", "wayland-protocols"],
    "root//katzensteg:zig-packages": ["libsdl2-dev", "libyuv-dev", "libvulkan-dev", "libgl1-mesa-dev", "pkg-config"],
    "toolchains//node:playwright-1.64-chromium": ["browsers"],
}

# The layer of the crew image that installs them for a vessel.
CREW_IMAGE = Path("flotilla/stdlib/image-layers/rust/Dockerfile.fragment")


def missing_from(fragment, packages):
    """The packages a layer's Dockerfile fragment does not install, one a line.
    `browsers` is a set of libraries, which its layer lists by name."""
    installed = {line.strip(" ;\\") for line in fragment.splitlines()}
    return sorted(set(packages) - installed - {"browsers"})


def label(configured):
    """`root//a:b (cfg#hash) (rustc link)` as `root//a:b`."""
    return configured.split(" (", 1)[0]


# --- the graph ---------------------------------------------------------------

def graph(targets_file):
    """Every target the file's targets need, themselves included, with its
    direct dependencies. A target incompatible with this host is left out."""
    out = subprocess.run(["buck2", "cquery", "deps(%Ss)", f"@{targets_file}", "--output-attribute", r"^buck\.deps$", "--json"],
                         check=True, stdout=subprocess.PIPE, text=True).stdout
    deps = collections.defaultdict(set)
    for name, attributes in json.loads(out).items():
        deps[label(name)] |= {label(dep) for dep in attributes.get("buck.deps", [])}
    return deps


def closures(deps, targets):
    """Each target with everything it needs, itself included."""
    out = {}
    for target in targets:
        seen, stack = {target}, [target]
        while stack:
            for dep in deps.get(stack.pop(), ()):
                if dep not in seen:
                    seen.add(dep)
                    stack.append(dep)
        out[target] = seen
    return out


# --- the split ---------------------------------------------------------------

class Shard:
    """Bundles of (seconds of tests, targets to build, names) and their cost."""

    def __init__(self, build):
        self.build = build
        self.bundles = []
        self.uses = collections.Counter()
        self.cost = 0.0

    def added(self, bundles):
        new = set().union(*(b[1] for b in bundles)) if bundles else set()
        return sum(b[0] for b in bundles) + sum(self.build[t] for t in new if not self.uses[t])

    def removed(self, bundles):
        gone = collections.Counter(t for b in bundles for t in b[1])
        return sum(b[0] for b in bundles) + sum(self.build[t] for t, n in gone.items() if self.uses[t] == n)

    def add(self, bundles):
        self.cost += self.added(bundles)
        self.bundles += bundles
        self.uses.update(t for b in bundles for t in b[1])

    def remove(self, bundles):
        self.cost -= self.removed(bundles)
        gone = {id(b) for b in bundles}
        self.bundles = [b for b in self.bundles if id(b) not in gone]
        self.uses.subtract(t for b in bundles for t in b[1])


def bundle(units, build):
    """Units ({name: (seconds, targets)}) that need the same expensive targets,
    together, up to a minute of tests: what moves as one."""
    groups = collections.defaultdict(list)
    for name in sorted(units):
        groups[frozenset(t for t in units[name][1] if build[t] >= SHARED)].append(name)
    out = []
    for needs, names in sorted(groups.items(), key=lambda g: g[1]):
        seconds, held = 0.0, []
        for name in names:
            if held and seconds + units[name][0] > 60:
                out.append((seconds, needs, held))
                seconds, held = 0.0, []
            seconds += units[name][0]
            held.append(name)
        out.append((seconds, needs, held))
    return out


def split(bundles, build, count):
    """The bundles in `count` shards. The costliest first, each goes where the
    shard's cost, with the building it adds counted `weight` times more, stays
    least; then `ease` moves them. The weight that ends soonest is kept."""
    alone = {id(b): b[0] + sum(build[t] for t in b[1]) for b in bundles}
    order = sorted(bundles, key=lambda b: (-alone[id(b)], b[2]))
    best = None
    for weight in WEIGHTS if count > 1 else (0,):
        shards = [Shard(build) for _ in range(count)]
        for b in order:
            min(shards, key=lambda s: s.cost + s.added([b]) + weight * (s.added([b]) - b[0])).add([b])
        ease(shards)
        if best is None or max(s.cost for s in shards) < max(s.cost for s in best):
            best = shards
    return best


def ease(shards):
    """Move bundles off the costliest shard, alone or with every bundle there
    that needs the same target, while another shard takes them at less than
    its cost: of those moves the one that also leaves the least to do in all."""
    for _ in range(MOVES):
        source = max(shards, key=lambda s: s.cost)
        below = collections.defaultdict(list)
        for i, b in enumerate(source.bundles):
            below[i].append(b)
            for target in b[1]:
                below[target].append(b)
        best = None
        for group in {tuple(map(id, g)): g for g in below.values()}.values():
            less = source.removed(group)
            for shard in shards:
                if shard is source:
                    continue
                more = shard.added(group)
                gain = source.cost - max(source.cost - less, shard.cost + more)
                if gain > 1 and (best is None or gain + less - more > best[0]):
                    best = (gain + less - more, group, shard)
        if best is None:
            return
        source.remove(best[1])
        best[2].add(best[1])


def minutes(shard, units, build):
    """What the shard's building and testing should take."""
    names = [n for b in shard.bundles for n in b[2]]
    needs = set().union(*(units[n][1] for n in names))
    return (sum(units[n][0] for n in names) + sum(build[t] for t in needs)) / CORES / 60


def plan(tests, targets, deps, times):
    """The shards for the selected tests and targets, and the targets left out
    because they are incompatible with this host."""
    here = lambda names: sorted({t for t in names if t in deps})  # noqa: E731
    left_out = sorted((set(tests) | set(targets)) - set(deps))
    tests, targets = here(tests), here(targets)
    below = closures(deps, set(tests) | set(targets))
    # What no test needs, less what another such target already builds.
    covered = set().union(*(below[t] for t in tests)) if tests else set()
    rest = [t for t in targets if t not in covered]
    # Targets that need each other (configurations are merged here) both stay.
    rest = [t for t in rest if not any(t in below[r] and r not in below[t] for r in rest)]
    build = {t: times["builds"].get(t, 0.0) for t in set().union(*below.values())} if below else {}
    units = {t: (times["tests"].get(t, NEW_TEST), below[t]) for t in tests}
    units.update({t: (0.0, below[t]) for t in rest})
    if not units:
        return [], left_out
    bundles = bundle(units, build)
    for count in range(1, MAX_SHARDS + 1):
        shards = [s for s in split(bundles, build, count) if s.bundles]
        # With the cheap targets too, which are minutes together.
        if max(minutes(s, units, build) for s in shards) <= GOAL:
            break
    out = []
    for shard in sorted(shards, key=lambda s: -s.cost):
        names = {n for b in shard.bundles for n in b[2]}
        needs = set().union(*(below[n] for n in names))
        ours = sorted(names & set(tests))
        projects = collections.Counter()
        for t in ours or names:
            projects[t.partition("//")[2].partition(":")[0].partition("/")[0]] += units[t][0] + 0.01
        packages = sorted({p for t, wanted in SYSTEM.items() if t in needs for p in wanted})
        out.append({
            "id": len(out) + 1,
            "name": ", ".join(p for p, _ in projects.most_common(3)),
            "tests": ours,
            "targets": sorted(names),
            "packages": " ".join(p for p in packages if p != "browsers"),
            "browsers": "browsers" in packages,
            "test_minutes": round(sum(units[t][0] for t in ours) / 60, 1),
            "build_minutes": round((sum(build[t] for t in needs)) / 60, 1),
        })
    return out, left_out


# --- the times ---------------------------------------------------------------

def read_times(path):
    """A times file: seconds by test target (`tests`), built target (`builds`)
    and test of a sharded binary (`cases`, named by rust_shard.py's `case`)."""
    return json.loads(Path(path).read_text(encoding="utf-8"))


def overlay(tables):
    """Tables, oldest first, as one: a target's newest time."""
    out = {kind: {} for kind in KINDS}
    for table in tables:
        for kind in KINDS:
            out[kind].update(table[kind])
    return out


def record(old, measured):
    """The shards' measurements joined to the earlier times: the mean over
    the shards that built a target, half and half with its earlier time."""
    out = overlay([old])
    for kind in out:
        seen = collections.defaultdict(list)
        for table in measured:
            for target, seconds in table[kind].items():
                seen[target].append(seconds)
        for target, values in seen.items():
            mean = sum(values) / len(values)
            before = old[kind].get(target)
            out[kind][target] = round(mean if before is None else (before + mean) / 2, 1)
    return out


def fetch_times(repo):
    """The newest five tables of the repository's own runs, joined."""
    # The select job has no time limit of its own, and the times are not worth waiting for.
    def api(path):
        return subprocess.run(["gh", "api", path], check=True, stdout=subprocess.PIPE, timeout=60).stdout
    found = json.loads(api(f"repos/{repo}/actions/artifacts?name={ARTIFACT}&per_page=30"))["artifacts"]
    ours = [a for a in found if not a["expired"] and a["workflow_run"]["head_repository_id"] == a["workflow_run"]["repository_id"]]
    tables = []
    for artifact in sorted(ours, key=lambda a: a["created_at"])[-5:]:
        with zipfile.ZipFile(io.BytesIO(api(f"repos/{repo}/actions/artifacts/{artifact['id']}/zip"))) as archive:
            tables.append(json.loads(archive.read("times.json")))
    return overlay(tables)


def test_seconds(lines):
    """Each passed test target's run time, from `buck2 log show`'s lines."""
    out = {}
    for line in lines:
        if '"TestRun"' not in line or '"SpanEnd"' not in line:
            continue
        run = json.loads(line)["Event"]["data"]["SpanEnd"]["data"]["TestRun"]
        details = (run.get("command_report") or {}).get("details") or {}
        # One that failed may have ended early.
        if details.get("signed_exit_code") == 0:
            out[run["suite"]["suite_name"]] = details["metadata"]["execution_time_us"] / 1e6
    return out


def measure(log_dir, cases_dir):
    tests, builds, cases = {}, collections.Counter(), {}
    for path in sorted(cases_dir.glob("*.json")):
        cases.update(json.loads(path.read_text(encoding="utf-8")))
    for log in timing.logs_since(log_dir, 0):
        try:
            actions = timing.actions(log)
        except ValueError as error:
            # No time beats a wrong one, and neither fails the job.
            print(f"::warning::No build times from {log.name}: {error}")
            actions = []
        for seconds, executor, identity in actions:
            # An action's identity names its configuration; a test run's does not.
            if " (" in identity:
                builds[label(identity)] += CACHED if executor == "Cache" else seconds
        tests.update(test_seconds(timing.run("log", "show", str(log)).splitlines()))
    return {"tests": {t: round(s, 1) for t, s in tests.items()}, "builds": {t: round(s, 1) for t, s in builds.items()},
            "cases": cases}


# --- commands ----------------------------------------------------------------

def lines_of(path):
    return [line for line in Path(path).read_text(encoding="utf-8").split() if line]


def write(path, text):
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text(text, encoding="utf-8")


def plan_command(args):
    tests, targets = lines_of(args.tests), lines_of(args.targets)
    every = Path(args.out).with_suffix(".selected.txt")
    write(every, "".join(f"{t}\n" for t in sorted(set(tests) | set(targets))))
    times = read_times(args.times)
    shards, left_out = plan(tests, targets, graph(every) if tests or targets else {}, times)
    write(args.out, json.dumps(shards, indent=1))
    unmeasured = [t for s in shards for t in s["tests"] if t not in times["tests"]]
    report = [f"{len(shards)} test jobs for {sum(len(s['tests']) for s in shards)} test targets, {len(unmeasured)} of them not timed before",
              "", "| job | tests | test min | build min | expected min | packages |", "|---|---:|---:|---:|---:|---|"]
    for s in shards:
        report.append(f"| {s['id']}: {s['name']} | {len(s['tests'])} | {s['test_minutes']} | {s['build_minutes']} | "
                      f"{(s['test_minutes'] + s['build_minutes']) / CORES:.1f} | {s['packages']}{' browsers' if s['browsers'] else ''} |")
    print("\n".join(report))
    print(f"{len(left_out)} selected targets are for other platforms:", *left_out)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            summary.write("\n".join(report) + "\n")
    if os.environ.get("GITHUB_OUTPUT"):
        matrix = [{k: s[k] for k in ("id", "name", "packages", "browsers")} for s in shards]
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            output.write(f"shards={json.dumps(matrix)}\n")


def shard_command(args):
    [shard] = [s for s in json.loads(Path(args.plan).read_text(encoding="utf-8")) if s["id"] == args.number]
    for name in ("tests", "targets"):
        write(Path(args.out) / f"{name}.txt", "".join(f"{t}\n" for t in shard[name]))
        print(f"{len(shard[name])} {name}")


def times_command(args):
    times = overlay([])
    try:
        times = fetch_times(os.environ.get("GITHUB_REPOSITORY", "flotilla-org/flotilla"))
    except (subprocess.SubprocessError, OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        print(f"::warning::No recorded test times, so the test jobs are split unevenly: {error!r}")
    print(f"times of {len(times['tests'])} tests and {len(times['builds'])} built targets")
    write(args.out, json.dumps(times))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name, options in {"times": ["out"], "plan": ["tests", "targets", "times", "out"], "shard": ["plan", "out"],
                          "measure": ["log-dir", "cases", "out"], "record": ["times", "out"], "packages": []}.items():
        command = commands.add_parser(name)
        for option in options:
            command.add_argument(f"--{option}", required=True)
        if name == "shard":
            command.add_argument("number", type=int)
        if name == "packages":
            command.add_argument("--check", action="store_true")
        if name == "record":
            command.add_argument("measured", nargs="*")
    args = parser.parse_args()
    if args.command == "times":
        times_command(args)
    elif args.command == "plan":
        plan_command(args)
    elif args.command == "shard":
        shard_command(args)
    elif args.command == "measure":
        write(args.out, json.dumps(measure(Path(args.log_dir), Path(args.cases))))
    elif args.command == "record":
        write(args.out, json.dumps(record(read_times(args.times), [read_times(m) for m in args.measured])))
    else:
        if args.check:
            subprocess.run(["buck2", "uquery", f"set({' '.join(SYSTEM)})"], check=True, stdout=subprocess.DEVNULL)
            missing = missing_from(CREW_IMAGE.read_text(encoding="utf-8"), sum(SYSTEM.values(), []))
            if missing:
                sys.exit(f"{CREW_IMAGE} does not install {' '.join(missing)}, which SYSTEM names")
        print(*sorted({p for wanted in SYSTEM.values() for p in wanted if p != "browsers"}))


if __name__ == "__main__":
    main()
