#!/usr/bin/env python3
"""Run the hub's suite against its Cloudflare program under workerd, Cloudflare's local runtime.

    run.py --workerd <binary> --package <`wasm-bindgen --target web --out-name hub`> --cases <tender-hub-cases>

Buck runs this as //rigging:tender-hub-durable-object, which builds all three; it needs no network.
"""
import argparse
import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / "ci"))

from workerd import Runtime, lay_out  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    for name in ("--workerd", "--package", "--cases"):
        parser.add_argument(name, required=True, type=pathlib.Path)
    args = parser.parse_args()
    cases = str(args.cases.resolve())
    secret, homes = subprocess.run([cases, "settings"], check=True, capture_output=True, text=True).stdout.splitlines()
    variables = {"HUB_SECRET": secret, "FIRST_HOMES": homes}
    with tempfile.TemporaryDirectory() as directory:
        config = lay_out(pathlib.Path(directory), args.package, HERE / "entry.mjs", "hub", "Place", variables)
        with open(pathlib.Path(directory) / "log", "w+") as log:
            failed = 0
            for part in ("first", "again"):
                with Runtime(args.workerd.resolve(), config, log) as runtime:
                    failed = failed or subprocess.run([cases, part, runtime.address]).returncode
            if failed:
                log.seek(0)
                print("\nworkerd said:\n" + log.read()[-8000:])
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
