#!/usr/bin/env python3
"""Operator acceptance against a candidate daemon and a disposable GitHub PR.

Use baseline before exercising four distinct settled-check episodes. Use hold
once held, resumed after an operator resume, and settled after the crew submits
its ledger and completes.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess


def run(*args):
    return subprocess.check_output(args, text=True)


def records(value):
    if isinstance(value, dict):
        if "metadata" in value and "spec" in value:
            yield value
        else:
            for child in value.values():
                yield from records(child)
    elif isinstance(value, list):
        for child in value:
            yield from records(child)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["baseline", "hold", "resumed", "settled"])
    parser.add_argument("convoy")
    parser.add_argument("pr", type=int)
    parser.add_argument("evidence", type=Path, help="directory outside the checkout")
    parser.add_argument("--repo", default="flotilla-org/flotilla")
    parser.add_argument("--namespace", default="flotilla")
    parser.add_argument("--bin", default="flotilla")
    args = parser.parse_args()
    token_file = os.environ.get("GITHUB_TOKEN_FILE", "")
    assert os.environ.get("GH_TOKEN") or (token_file and Path(token_file).is_file() and Path(token_file).stat().st_size), "injected GitHub credential required"
    run("gh", "auth", "status")
    args.evidence.mkdir(parents=True, exist_ok=True)
    comments = json.loads(run("gh", "api", "--paginate", "--slurp", f"repos/{args.repo}/issues/{args.pr}/comments"))
    baseline = args.evidence / "comments-before.json"
    if args.mode == "baseline":
        baseline.write_text(json.dumps(comments, indent=2))
        print("Baseline saved. Exercise the disposable convoy, then run hold.")
        return
    assert comments == json.loads(baseline.read_text()), "PR comments changed during acceptance"
    snapshots = {}
    for kind in ["Message", "Artifact"]:
        snapshots[kind] = json.loads(run(args.bin, "--json", "resource", "list", kind, "--namespace", args.namespace))
        (args.evidence / f"{args.mode}-{kind}.json").write_text(json.dumps(snapshots[kind], indent=2))
    convoy = json.loads(run(args.bin, "--json", "convoy", args.convoy, "explain"))
    (args.evidence / f"{args.mode}-convoy.json").write_text(json.dumps(convoy, indent=2))
    holds = convoy.get("holds", [])
    if args.mode == "hold":
        assert len(holds) == 1, "expected one exercised hold"
        signals = [record for record in records(snapshots["Message"]) if record["spec"]["sender"] == "system:turn-rules"
                   and record["spec"]["body"].startswith(f"Automatic turn delivery is held for {args.convoy}/")]
        assert len(signals) == 1, "expected one supervisor signal"
        assert signals[0]["spec"]["relation"] == "system"
        assert signals[0]["spec"]["expectation"]["kind"] == "none"
    elif args.mode == "resumed":
        assert not holds, "resume did not clear the hold"
    else:
        ledgers = [record for record in records(snapshots["Artifact"]) if record["spec"]["convoy"] == args.convoy and record["spec"]["kind"] == "decision-ledger"]
        assert ledgers, "missing ledger artifact"
        assert any(ledger.get("claimed_at") and ledger.get("artifact_address") for ledger in convoy.get("decision_ledgers", [])), \
            "completion needs artifact evidence"
    print(f"{args.mode}: state and unchanged PR comments verified")


if __name__ == "__main__":
    main()
