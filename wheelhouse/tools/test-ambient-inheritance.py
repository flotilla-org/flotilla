"""Check a real connector spawned before Welcome, using a disposable Mac dashboard."""
import argparse
import json
import os
from pathlib import Path
import secrets
import select
import socket
import subprocess
import sys
import tempfile
import time

import workspace_seed


def exercise(binary, mode):
    with tempfile.TemporaryDirectory(dir="/tmp") as scratch:
        root = Path(scratch)
        dashboard = root / "dashboard"
        page = root / "local.html"
        page.write_text("Local connector fixture")
        slot = {"content": {"Local": {"Url": {"url": page.as_uri()}}}, "presentation": "web"}
        workspace_seed.seed(dashboard, root / "presentation/test.wheelhouse", [slot])
        (dashboard / "id").write_text("test")
        (root / "user").write_text("// uishell 0.1.0 user file\n")
        probe = root / "probe"
        probe.write_text(f"""#!{sys.executable}
import json, os, stat, time
from pathlib import Path
try:
    inherited = stat.S_ISSOCK(os.fstat(int(os.environ["PROBE_FD"])).st_mode)
except OSError:
    inherited = False
names = sorted(k for k in os.environ if k.startswith("WH_AMBIENT_") or k == "WHEELHOUSE_AMBIENT")
temp = Path(__file__).with_suffix(".tmp")
temp.write_text(json.dumps([names, inherited, os.getenv("PROBE_MARK")]))
temp.replace(temp.with_suffix(".json"))
time.sleep(20)
""")
        probe.chmod(0o700)
        owner, client = socket.socketpair()
        with owner, client:
            env = {k: v for k, v in os.environ.items() if not k.startswith("WH_AMBIENT_") and k != "WHEELHOUSE_AMBIENT"}
            env.update(WHEELHOUSE_LUCHS=str(probe), PROBE_MARK="preserved", PROBE_FD=str(client.fileno()))
            if mode:
                env.update(WHEELHOUSE_AMBIENT=mode, WH_AMBIENT_OWNER_FD=str(client.fileno()),
                           WH_AMBIENT_OWNER_WAKE="1", WH_AMBIENT_METAL_IDS=",1,", WH_AMBIENT_METAL_TOKEN=secrets.token_hex())
            args = [binary, f"--automation_socket:{root / 'listen'}"]
            args.extend(f"--{k}:{root / k}" for k in ("dashboard", "user", "project"))
            with subprocess.Popen(args, env=env, pass_fds=(client.fileno(),)) as host:
                client.close()
                try:
                    report = probe.with_suffix(".json")
                    deadline = time.monotonic() + 12
                    while not report.exists():
                        if host.poll() is not None or time.monotonic() >= deadline:
                            raise RuntimeError("connector did not start")
                        time.sleep(.05)
                    result = json.loads(report.read_text())
                    print(mode or "default", result, flush=True)
                    if result != [[], not mode, "preserved"]:
                        raise RuntimeError("connector inherited lease state or lost unrelated state")
                    if bool(select.select([owner], [], [], 0)[0]) != (mode == "lease2:bad prefix"):
                        raise RuntimeError("host did not retain exactly the valid owner streams")
                finally:
                    host.terminate()
                    try:
                        host.wait(timeout=8)
                    except subprocess.TimeoutExpired:
                        host.kill()
                        raise
                if host.returncode:
                    raise RuntimeError(f"host exited with {host.returncode}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve()
    for mode in ("", "lease2:test", "lease:test", "lease2:bad prefix"):
        exercise(binary, mode)
