"""Signed local Mac Wheelhouse comparison. See README.md for scope."""
from contextlib import contextmanager
import argparse
import os
from pathlib import Path
import plistlib
import secrets
import socket
import subprocess
import tempfile
import time
from types import SimpleNamespace

from delivery import launch, preflight
from replay_host import offer, sample, request, seed, window, walk, stats


@contextmanager
def metal(key, name, token, out, mode='g'):
    data, engine = preflight(key)
    domain = f'gui/{os.getuid()}'
    with tempfile.TemporaryDirectory(dir='/tmp') as tmp, socket.socket(socket.AF_UNIX) as control:
        folder = Path(tmp).resolve()
        path = folder / 'owner'
        control.bind(str(path))
        control.listen(1)
        control.settimeout(8)
        binary = folder / 'producer'
        binary.write_bytes(data)
        binary.chmod(0o500)
        job = folder / 'temporary.plist'
        job.write_bytes(plistlib.dumps(dict(
            Label=name, ProgramArguments=[str(binary), {'d':'direct','g':'metal','b':'bounded','t':'two','p':'completed','q':'signaled','r':'pipeline'}[mode], name, str(path)],
            ProcessType='Interactive', RunAtLoad=True, MachServices={name: True},
            StandardErrorPath=str(out / (name + '.log')))))
        subprocess.run(['launchctl', 'bootstrap', domain, job], check=True)
        try:
            with control.accept()[0] as conn:
                conn.settimeout(8)
                conn.sendall(token.encode())
                with conn.makefile('r') as f:
                    status, pid, revision = f.readline().split()
                    if status != 'ready' or engine != revision:
                        raise RuntimeError('unexpected native publisher')
                    def crash():
                        # Only the named, disposable service created above.
                        subprocess.run(['launchctl', 'kill', 'SIGKILL', domain + '/' + name], check=True)
                        if conn.recv(1):
                            raise RuntimeError('unexpected producer traffic')
                    yield SimpleNamespace(pid=int(pid), crash=crash)
        finally:
            subprocess.run(['launchctl', 'bootout', domain + '/' + name], check=True)


def recovery(args, out, dash, owner, prefix, token):
    sock, root, _ = dash
    view = next(n['id'] for n in walk(root) if n['kind'] == 'view')

    def invoke(cmd):
        request(sock, 'commands/invoke', {'command': 'command/' + cmd, 'target': view})

    with launch(args.approve, prefix + '-1'):
        offer(owner, 1)
        time.sleep(.6)
        sample(dash, out, 'original')
        with metal(args.approve, prefix + '-2', secrets.token_hex(16), out, mode=args.recovery_writer):
            offer(owner, 2, success=False)
            time.sleep(.5)
            sample(dash, out, 'denied')
        with metal(args.approve, prefix + '-3', token, out, mode=args.recovery_writer) as peer:
            offer(owner, 3)
            time.sleep(1)
            sample(dash, out, 'import')
            invoke('text')
            time.sleep(1)
            start = time.monotonic()
            before = [stats(proc)[0] for proc in (dash[2], peer)]
            time.sleep(1)
            after = [stats(proc)[0] for proc in (dash[2], peer)]
            end = time.monotonic()
            print('hidden', start, end, 'host/peer CPU', *(round(100*(b-a)/(end-start), 2)
                  for a, b in zip(before, after)), flush=True)
            invoke('focus_tab')
            time.sleep(3)
            sample(dash, out, 'resumed')
        time.sleep(2.4)
        sample(dash, out, 'lost', garden=True)
        with metal(args.approve, prefix + '-4', token, out, mode=args.recovery_writer):
            offer(owner, 4)
            time.sleep(1)
            sample(dash, out, 'restart')
            owner.close()
            time.sleep(2)
            sample(dash, out, 'revoked', garden=True)


def run(args):
    out = args.output.resolve()
    out.mkdir()
    prefix = 'ambient-' + secrets.token_hex(12)
    token = secrets.token_hex(16)
    args.order = 'c' + args.recovery_writer*3
    ids = ',' + ','.join(str(i) for i, m in enumerate(args.order, 1) if m in 'gdbtpqr') + ','
    owner, client = socket.socketpair()
    owner.settimeout(12)
    with owner, client, tempfile.TemporaryDirectory(dir='/tmp') as tmp, (out / 'host.log').open('w') as log:
        folder = Path(tmp)
        seed(folder)
        flags = ['--metal_presentation_log:' + str(out / 'shown.csv')]
        with window(args.binary, folder, 'lease:' + prefix, log, flags=flags,
                    owner=client, token=token, ids=ids) as dash:
            return recovery(args, out, dash, owner, prefix, token)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('--approve', required=True)
    parser.add_argument('--binary', type=Path, default=Path('wheelhouse/build/wheelhouse'))
    parser.add_argument('--recovery-writer', choices=list('dgptbqr'), default='d')
    run(parser.parse_args())
