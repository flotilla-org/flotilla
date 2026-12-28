"""Trusted temporary GUI Mach service, private to this paired test."""
from contextlib import contextmanager
import os
from pathlib import Path
import plistlib
import re
import secrets
import subprocess
import tempfile
import time


@contextmanager
def publisher(binary, log, options):
    domain = f"gui/{os.getuid()}"
    name = "org.flotilla.helm-trial-" + secrets.token_hex(16)
    target = domain + "/" + name
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        folder = Path(tmp).resolve()
        owner = folder / "publisher"
        owner.write_bytes(binary.read_bytes())
        owner.chmod(0o500)
        control = folder / "demand"
        env = dict(HELM_CONTROL=str(control), HELM_SERVICE=name,
                   HELM_TOKEN=secrets.token_hex(24))
        job = folder / "trial.plist"
        job.write_bytes(plistlib.dumps(dict(
            Label=name, ProgramArguments=[str(owner), "publish"],
            EnvironmentVariables={**env, **options},
            ProcessType="Interactive", RunAtLoad=True,
            MachServices={name: True}, StandardErrorPath=str(log.resolve()))))
        subprocess.run(["launchctl", "bootstrap", domain, job], check=True)
        try:
            deadline = time.monotonic() + 25
            while not control.is_socket():
                if time.monotonic() >= deadline:
                    raise TimeoutError(f"publisher failed to open socket, see {log}")
                time.sleep(.05)
            status = subprocess.check_output(["launchctl", "print", target], text=True)
            pid = re.search(r"(?m)^\s*pid = (\d+)$", status)
            if not pid:
                raise RuntimeError("missing live publisher PID")
            yield dict(env, HELM_EXPECT_PID=pid[1])
        finally:
            subprocess.run(["launchctl", "bootout", target], check=True)
            if subprocess.run(["launchctl", "print", target], capture_output=True).returncode == 0:
                raise RuntimeError(f"service still registered: {name}")
