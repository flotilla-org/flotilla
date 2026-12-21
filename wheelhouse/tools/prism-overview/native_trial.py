"""Run one native client under the optional macOS process footprint probe."""
import os
import re
import signal
import subprocess


def run_client(command, env, log, timeout):
    measure = env.get('WH_MEASURE_FOOTPRINT') == '1'
    with log.open('w') as output:
        if not measure:
            subprocess.run(command, env=env, stdout=output, stderr=subprocess.STDOUT, timeout=timeout, check=True)
            return
        with subprocess.Popen(['/usr/bin/time', '-l', *command], env=env, stdout=output,
                              stderr=subprocess.STDOUT, start_new_session=True) as child:
            try:
                status = child.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                raise
            if status:
                raise subprocess.CalledProcessError(status, command)
    peak = re.search(r'(\d+) +peak memory footprint', log.read_text())
    if not peak:
        raise ValueError(f'{log} missing peak memory footprint')
    print(log.parent.name, 'peak process footprint MiB', round(int(peak[1]) / (1 << 20), 2))
