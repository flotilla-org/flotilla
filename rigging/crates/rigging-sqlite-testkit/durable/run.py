#!/usr/bin/env python3
"""Run rigging-sqlite's suite in Durable Objects under workerd, Cloudflare's local runtime.

    run.py --workerd <binary> --package <directory of `wasm-bindgen --target web --out-name suite`>

Every case has an object of its own, with its storage on disk. The runtime is killed between one
step and the next, so what a case finds in its second step is what survived that. Buck runs this as
//rigging:rigging-sqlite-durable-object, which builds both; it needs no network.
"""
import argparse
import concurrent.futures
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import urllib.request

HERE = pathlib.Path(__file__).resolve().parent


def configuration(package, storage):
    """workerd's configuration, for a file beside `package`. The first module is the main one."""
    scripts = ["entry.mjs", "suite.js"] + sorted(p.relative_to(package).as_posix() for p in package.glob("snippets/**/*.js"))
    files = [(name, "esModule") for name in scripts] + [("suite_bg.wasm", "wasm")]
    modules = ", ".join(f"(name = {json.dumps(name)}, {kind} = embed {json.dumps(f'{package.name}/{name}')})" for name, kind in files)
    return f"""using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [
    (name = "main", worker = .suite),
    (name = "storage", disk = (path = {json.dumps(str(storage))}, writable = true)),
  ],
  sockets = [(name = "http", address = "127.0.0.1:0", http = (), service = "main")],
);
const suite :Workerd.Worker = (
  modules = [{modules}],
  compatibilityDate = "2026-09-26",
  durableObjectNamespaces = [(className = "Suite", uniqueKey = "suite", enableSql = true)],
  durableObjectStorage = (localDisk = "storage"),
  bindings = [(name = "SUITE", durableObjectNamespace = "Suite")],
);
"""


class Runtime:
    """workerd serving `config`, killed on leaving."""

    def __init__(self, workerd, config, log):
        self.command, self.log = [str(workerd), "serve", str(config)], log

    def __enter__(self):
        read, write = os.pipe()
        self.process = subprocess.Popen(self.command + [f"--control-fd={write}"], pass_fds=[write], stdout=self.log, stderr=self.log)
        os.close(write)
        with os.fdopen(read) as control:
            for line in control:
                event = json.loads(line)
                if event.get("event") == "listen":
                    self.url = f"http://127.0.0.1:{event['port']}/"
                    return self
        self.process.wait()
        self.log.seek(0)
        raise SystemExit("workerd did not start:\n" + self.log.read())

    def __exit__(self, *_):
        self.process.kill()
        self.process.wait()

    def ask(self, path):
        try:
            with urllib.request.urlopen(self.url + path, timeout=60) as reply:
                return reply.read().decode()
        except OSError as error:
            return f"failed: {error}"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--workerd", required=True, type=pathlib.Path)
    parser.add_argument("--package", required=True, type=pathlib.Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        directory = pathlib.Path(directory)
        (directory / "storage").mkdir()
        # workerd embeds only what is under its configuration.
        shutil.copytree(args.package, directory / "package")
        shutil.copy(HERE / "entry.mjs", directory / "package")
        config = directory / "config.capnp"
        config.write_text(configuration(directory / "package", directory / "storage"))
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
