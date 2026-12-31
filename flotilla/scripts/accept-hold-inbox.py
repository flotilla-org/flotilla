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


def rows(binary, table, *columns):
    return json.loads(run(binary, "--json", "table", table, "--columns", ",".join(["resource.home", "resource.name", *columns])))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["baseline", "hold", "resumed", "settled"])
    parser.add_argument("convoy")
    parser.add_argument("pr", type=int)
    parser.add_argument("evidence", type=Path, help="directory outside the checkout")
    parser.add_argument("--repo", default="flotilla-org/flotilla")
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
    for kind, columns in {"message": ["sender", "relation", "expectation", "body"], "artifact": ["convoy", "artifact_kind"]}.items():
        snapshots[kind] = rows(args.bin, kind, *columns)
        (args.evidence / f"{args.mode}-{kind}.json").write_text(json.dumps(snapshots[kind], indent=2))
    convoy = json.loads(run(args.bin, "--json", "convoy", args.convoy, "explain"))
    (args.evidence / f"{args.mode}-convoy.json").write_text(json.dumps(convoy, indent=2))
    holds = convoy.get("holds", [])
    if args.mode == "hold":
        assert len(holds) == 1, "expected one exercised hold"
        signals = [row for row in snapshots["message"] if row["sender"].endswith("/role:turn-rules")
                   and row["body"].get("tx", "").startswith("Automatic messages to ")
                   and f" in convoy {args.convoy}." in row["body"]["tx"]]
        assert len(signals) == 1, "expected one supervisor signal"
        assert signals[0]["relation"] == "System"
        assert signals[0]["expectation"] == "Nothing"
    elif args.mode == "resumed":
        assert not holds, "resume did not clear the hold"
    else:
        # An artifact names its convoy by address, `project:P/convoy:NAME`.
        ledgers = [row for row in snapshots["artifact"] if row["artifact_kind"] == "decision-ledger"
                   and (row["convoy"] == args.convoy or row["convoy"].endswith(f"/convoy:{args.convoy}"))]
        assert ledgers, "missing ledger artifact"
        assert any(ledger.get("claimed_at") and ledger.get("artifact_address") for ledger in convoy.get("decision_ledgers", [])), \
            "completion needs artifact evidence"
    print(f"{args.mode}: state and unchanged PR comments verified")


if __name__ == "__main__":
    main()
