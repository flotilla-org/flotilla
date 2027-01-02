#!/usr/bin/env python3
"""Run rigging-sqlite's suite in Durable Objects under workerd, Cloudflare's local runtime.

    run.py --workerd <binary> --package <directory of `wasm-bindgen --target web --out-name suite`>

Every case has an object of its own, with its storage on disk. The runtime is killed between one
step and the next, so what a case finds in its second step is what survived that. Buck runs this as
//rigging:rigging-sqlite-durable-object, which builds both; it needs no network.
"""
import argparse
import concurrent.futures
import pathlib
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "ci"))

from workerd import Runtime, lay_out  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--workerd", required=True, type=pathlib.Path)
    parser.add_argument("--package", required=True, type=pathlib.Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        directory = pathlib.Path(directory)
        config = lay_out(directory, args.package, HERE / "entry.mjs", "suite", "Suite")
        failed, step, steps = {}, 0, 1
        with open(directory / "log", "w+") as log:
            while step < steps:
                with Runtime(args.workerd.resolve(), config, log) as runtime:
                    listed, *cases = runtime.ask("").split()
                    if not listed.isdigit() or not cases:
                        failed["the list of cases"] = " ".join([listed, *cases])
                        break
                    steps = int(listed)
                    left = [case for case in cases if case not in failed]
                    with concurrent.futures.ThreadPoolExecutor() as pool:
                        replies = pool.map(lambda case: runtime.ask(f"{case}/{step}"), left)
                    failed.update({case: f"step {step}: {reply}" for case, reply in zip(left, replies) if reply != "ok"})
                step += 1
            for case in cases:
                print(f"{'FAILED' if case in failed else 'ok':6} {case}")
            if failed:
                print("\n" + "\n".join(f"{case}: {reply}" for case, reply in failed.items()))
                log.seek(0)
                print("\nworkerd said:\n" + log.read()[-8000:])
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
