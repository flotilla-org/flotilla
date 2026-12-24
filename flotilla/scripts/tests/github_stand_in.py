#!/usr/bin/env python3
"""GitHub as the staging lane's `drive` uses it through `gh`, over a bare repository (#5214).

Put on PATH as `gh` it answers the driver's calls; imported, it opens pull requests and links
stacks. Its stacks behave as GitHub's did in the trial recorded in #5214's pull request:

- `gh pr comment` refuses an issue, whose number is one of the same series as a pull request's;
- `gh pr merge` refuses any pull request in a stack, also the last one left;
- `merge-async` pins the top layer's head, takes the open layers below it, and merges all or none,
  one squashed commit each. It refuses a draft, a layer whose head does not descend from the head
  below it, and one whose own change does not apply;
- the layers left above are rebased, under new heads, and the lowest then targets the stack's base.
  They keep their positions.
"""
import fcntl
import json
import os
from pathlib import Path
import re
import subprocess
import sys

IN_A_STACK = "This pull request is part of a stack and must be merged using the asynchronous merge REST API."


class Refused(Exception):
    pass


class GitHub:
    def __init__(self, root):
        self.root, self.repository = Path(root), Path(root) / "origin.git"
        path = self.root / "github.json"
        self.state = json.loads(path.read_text()) if path.exists() else {"pulls": {}, "issues": {}, "checks": {}, "merges": {}, "comments": [], "calls": [], "pushes": []}

    def save(self):
        (self.root / "github.json").write_text(json.dumps(self.state))

    def git(self, *arguments, check=True, **kwargs):
        done = subprocess.run(["git", "-C", self.repository, *arguments], check=False, capture_output=True, text=True, **kwargs)
        if check and done.returncode:
            raise RuntimeError(f"git {arguments}: {done.stderr}")
        return done.stdout.strip() if check else done

    def tip(self, branch):
        return self.git("rev-parse", f"refs/heads/{branch}")

    # What a person or a crew does.

    def next_number(self):
        return len(self.state["pulls"]) + len(self.state["issues"]) + 1

    def open(self, branch, base="main", draft=False):
        number = self.next_number()
        self.state["pulls"][str(number)] = {"number": number, "title": f"change {branch}", "branch": branch, "base": base, "draft": draft,
                                            "state": "open", "merge_commit": None, "stack": None}
        self.pushed(branch)
        return number

    def pushed(self, branch):
        for pull in self.state["pulls"].values():
            if pull["branch"] == branch and pull["state"] == "open":
                pull["head"] = self.tip(branch)
                self.git("update-ref", f"refs/pull/{pull['number']}/head", pull["head"])

    def link(self, *numbers):
        for position, number in enumerate(numbers, 1):
            self.pull(number)["stack"] = {"number": 100 + numbers[0], "position": position, "size": len(numbers)}

    def check(self, number, test="skipped on purpose"):
        """CI finishes on a pull request's head: `test` is what Test concluded. Skipped on purpose (#5207),
        the select job says so in a notice."""
        self.state["checks"][self.pull(number)["head"]] = {"Clippy": "success", "Buck2: select": "success", "Test": test}

    # What GitHub does.

    def pull(self, number):
        if str(number) not in self.state["pulls"]:
            raise Refused(f"GraphQL: Could not resolve to a PullRequest with the number of {number}. (repository.pullRequest)")
        return self.state["pulls"][str(number)]

    def comment(self, number, body):
        self.state["comments"].append({"number": number, "body": body})

    def shown(self, pull):
        stack = pull["stack"] and {**pull["stack"], "base": {"ref": "main"}}
        return {"number": pull["number"], "title": pull["title"], "draft": pull["draft"], "head": {"sha": pull["head"], "ref": pull["branch"]},
                "base": {"ref": pull["base"]}, "state": "open" if pull["state"] == "open" else "closed", "merged": pull["state"] == "merged",
                "merge_commit_sha": pull["merge_commit"], "stack": stack}

    def layers(self, pull):
        found = [p for p in self.state["pulls"].values() if p["stack"] and p["stack"]["number"] == pull["stack"]["number"] and p["state"] == "open"]
        return sorted(found, key=lambda p: p["stack"]["position"])

    def replay(self, pull, below, onto, message):
        """`pull`'s own change, what it adds to `below`, as one commit on `onto`; None if it conflicts."""
        tree = self.git("merge-tree", "--write-tree", f"--merge-base={below}", onto, pull["head"], check=False)
        return self.git("commit-tree", tree.stdout.split()[0], "-p", onto, "-m", message) if tree.returncode == 0 else None

    def squash(self, pulls):
        """Squashes each pull request onto main in turn, then moves main: all or none."""
        main, below, commits = self.tip("main"), None, []
        for pull in pulls:
            if pull["draft"] or pull["state"] != "open":
                raise Refused("Pull request must be open and not in draft mode in order to be merged.")
            if below and self.git("merge-base", "--is-ancestor", below["head"], pull["head"], check=False).returncode:
                raise Refused(f"Stack needs to be rebased: PR #{pull['number']}'s branch is not a linear descendant of PR #{below['number']}'s branch.")
            fork = below["head"] if below else self.git("merge-base", main, pull["head"])
            main = self.replay(pull, fork, main, f"{pull['title']} (#{pull['number']})")
            if main is None:
                raise Refused(f"Merge conflict: PR #{pull['number']} has a merge conflict that must be resolved.")
            commits.append(main)
            below = pull
        self.state["pushes"].append([self.tip("main"), main])  # one push, however many layers (#5214's trial)
        self.git("update-ref", "refs/heads/main", main)
        for pull, commit in zip(pulls, commits):
            pull.update(state="merged", merge_commit=commit)

    def merge_stack(self, top):
        layers = self.layers(top)
        count = layers.index(top) + 1
        self.squash(layers[:count])
        below, onto = top["head"], self.tip("main")
        for index, pull in enumerate(layers[count:]):
            if index == 0:
                pull["base"] = "main"
            rebased = self.replay(pull, below, onto, pull["title"])
            if rebased is None:
                break
            below, onto = pull["head"], rebased
            self.git("update-ref", f"refs/heads/{pull['branch']}", rebased)
            self.pushed(pull["branch"])

    def check_runs(self, head):
        """The check runs of a head's one workflow run, whose suite is numbered from the head."""
        first = int(head[:8], 16)
        return [{"id": first + i, "name": name, "status": "completed", "conclusion": c.split()[0], "started_at": "2026-01-01T00:00:00Z",
                 "check_suite": {"id": first}} for i, (name, c) in enumerate(self.state["checks"].get(head, {}).items())]

    def api(self, method, path, fields):
        path = re.sub(r"^repos/[^/]+/[^/]+/", "", path)
        if path == "rules/branches/main":
            return [{"type": "required_status_checks", "parameters": {"required_status_checks": [{"context": "Clippy"}, {"context": "Test"}]}}]
        if path == "pulls?state=open&per_page=100":
            return [self.shown(p) for p in self.state["pulls"].values() if p["state"] == "open"]
        if found := re.fullmatch(r"pulls/(\d+)", path):
            return self.shown(self.pull(found[1]))
        if (found := re.fullmatch(r"issues/(\d+)/comments", path)) and method == "POST":
            if found[1] not in self.state["pulls"] and found[1] not in self.state["issues"]:
                raise Refused("Not Found (HTTP 404)")
            return self.comment(int(found[1]), json.load(sys.stdin)["body"])
        if found := re.fullmatch(r"commits/(\w+)/check-runs\?per_page=100", path):
            return {"check_runs": self.check_runs(found[1])}
        if found := re.fullmatch(r"check-suites/(\d+)/check-runs\?check_name=Buck2%3A%20select&filter=all&per_page=100", path):
            head = next(head for head in self.state["checks"] if int(head[:8], 16) == int(found[1]))
            return {"check_runs": [run for run in self.check_runs(head) if run["name"] == "Buck2: select"]}
        if found := re.fullmatch(r"check-runs/(\d+)/annotations\?per_page=100", path):
            checks = next(c for head, c in self.state["checks"].items() if int(head[:8], 16) + list(c).index("Buck2: select") == int(found[1]))
            return [{"title": "Test skipped on purpose"}] if checks["Test"] == "skipped on purpose" else []
        # A batch's own Test passes at once; staging_rehearsal.py answers these from a real one instead.
        if path.startswith("actions/workflows/buck2.yml/runs?"):
            return {"workflow_runs": [{"id": 1, "html_url": "the run", "run_attempt": 1, "status": "completed"}]}
        if path.startswith("actions/runs/1/jobs?"):
            return {"jobs": [{"name": "Test", "conclusion": "success"}]}
        if path.startswith("actions/runs/1/artifacts?"):
            return {"artifacts": []}
        if found := re.fullmatch(r"pulls/(\d+)/merge-async(/\w+)?", path):
            pull = self.pull(found[1])
            if method == "PUT":
                assert fields["merge_method"] == "squash" and fields["merge_action"] == "direct_merge", fields
                if fields["sha"] != pull["head"]:
                    raise Refused("Pull request head branch was modified.")
                self.state["merges"][found[1]] = fields["sha"]
                return {"status": "pending", "details": {"uuid": "u1", "expected_head_sha": fields["sha"]}}
            try:
                if self.state["merges"][found[1]] != pull["head"]:
                    raise Refused("Pull request head branch was modified.")
                self.merge_stack(pull)
            except Refused as refusal:
                return {"status": "failed", "details": {"message": str(refusal)}}
            return {"status": "merged", "details": {"sha": pull["merge_commit"]}}
        raise AssertionError(f"the stand-in GitHub does not serve {method} {path}")

    def command(self, arguments):
        if arguments[0] == "pushed":  # not gh's: a push while the driver runs, which must hold the lock as gh does
            self.pushed(arguments[1])
            return ""
        if arguments[0] == "api":
            fields = dict(arguments[i + 1].split("=", 1) for i, a in enumerate(arguments) if a == "-f")
            words = [a for i, a in enumerate(arguments[1:], 1) if not a.startswith("-") and arguments[i - 1] not in ("-f", "-X")]
            method = arguments[arguments.index("-X") + 1] if "-X" in arguments else "GET"
            answer = self.api(method, words[0], fields)
            return json.dumps([answer] if "--slurp" in arguments else answer)
        if arguments[:2] == ["issue", "list"]:
            return json.dumps([{"number": issue["number"], "title": issue["title"]} for issue in self.state["issues"].values()])
        if arguments[:2] == ["issue", "create"]:
            number = self.next_number()
            self.state["issues"][str(number)] = {"number": number, "title": arguments[arguments.index("--title") + 1], "body": sys.stdin.read()}
            return f"https://github.com/flotilla-org/flotilla/issues/{number}"
        pull = self.pull(arguments[2])
        if arguments[:2] == ["pr", "comment"]:
            self.comment(pull["number"], sys.stdin.read())
            return ""
        assert arguments[:2] == ["pr", "merge"] and "--squash" in arguments, arguments
        if pull["stack"]:
            raise Refused(IN_A_STACK)
        assert arguments[arguments.index("--match-head-commit") + 1] == pull["head"]
        self.squash([pull])
        return ""


def main():
    root = Path(os.environ["REHEARSAL_ROOT"])
    with open(root / "github.lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        github = GitHub(root)
        github.state["calls"].append(sys.argv[1:])
        try:
            print(github.command(sys.argv[1:]))
        except Refused as refusal:
            if sys.argv[1] == "api":
                print(json.dumps({"status": "failed", "details": {"message": str(refusal)}}))
            sys.exit(f"gh: {refusal}")
        finally:
            github.save()


if __name__ == "__main__":
    main()
