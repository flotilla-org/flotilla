#!/usr/bin/env python3
"""Check which terminal Views size their terminals, against a private Cleat daemon.

Runs the headless harness native/src/uishell/tests/terminal_size.c, which says
what it checks, twice: against the daemon, and through a socket that hides from
it that the daemon speaks more than the older protocol, in which a client has
its say in the size or none of a terminal's input.

`buck2 test //wheelhouse:terminal-size` builds the harness and Cleat and runs this.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import threading

SESSIONS = ('alpha', 'beta', 'gamma', 'delta', 'epsilon')
CLEAT_VARIABLES = ('CLEAT_SESSION', 'CLEAT_DAEMON', 'CLEAT_OUTPUT_DAEMON', 'CLEAT_RUNTIME_DIR')


def copy(source, target):
    try:
        while data := source.recv(65536):
            target.sendall(data)
        target.shutdown(socket.SHUT_WR)
    except OSError:
        pass


def serve_older(listener, daemon):
    """Joins each client to the daemon, taking from its request the newer protocols it offers."""
    while True:
        try:
            client, _ = listener.accept()
        except OSError:
            return
        request = b''
        while b'"protocols"' not in request:
            data = client.recv(65536)
            if not data:
                break
            request += data
        upstream = socket.socket(socket.AF_UNIX)
        upstream.connect(str(daemon))
        # A name the daemon doesn't know, of the same length.
        upstream.sendall(request.replace(b'"protocols"', b'"protocolz"', 1))
        for pair in ((client, upstream), (upstream, client)):
            threading.Thread(target=copy, args=pair, daemon=True).start()


def run(binary, cleat, older):
    environment = {name: value for name, value in os.environ.items() if name not in CLEAT_VARIABLES}
    # A socket's path is at most 108 bytes.
    with tempfile.TemporaryDirectory(prefix='wh-size-', dir='/tmp') as work:
        root = Path(work) / 'rt'
        root.mkdir()
        try:
            for session in SESSIONS:
                subprocess.run([cleat, '--runtime-root', root, 'launch', session, '--cmd', 'cat'],
                               env=environment, check=True, stdout=subprocess.DEVNULL)
            command = [binary, '--async_thread_count:1', f'--user:{work}/user', f'--cleat:{cleat}', f'--root:{root}']
            if older:
                listener = socket.socket(socket.AF_UNIX)
                listener.bind(f'{work}/older')
                listener.listen()
                threading.Thread(target=serve_older, args=(listener, root / 'default/socket'), daemon=True).start()
                command.append(f'--older_socket:{work}/older')
            return subprocess.run(command, env=environment, timeout=120).returncode
        finally:
            for session in SESSIONS:
                subprocess.run([cleat, '--runtime-root', root, 'kill', session], env=environment,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            pid = root / 'default/daemon.pid'
            if pid.exists():
                try:
                    os.kill(int(pid.read_text()), signal.SIGTERM)
                except ProcessLookupError:
                    pass


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--binary', type=Path, required=True, help='the compiled harness (//wheelhouse:terminal-size-harness)')
    parser.add_argument('--cleat', type=Path, required=True, help='the cleat binary')
    args = parser.parse_args()
    with ThreadPoolExecutor() as both:
        sys.exit(any(both.map(lambda older: run(args.binary.resolve(), args.cleat.resolve(), older), (False, True))))
