"""Exercise visible lease expiry in the signed Mac dashboard with a live, suspended writer."""
import argparse
from contextlib import contextmanager, nullcontext, ExitStack
import os
from pathlib import Path
import secrets
import select
import signal
import socket
import tempfile
import time

from delivery import launch, preflight
from replay_metal import metal, sample, request, walk, seed, window


def expect(owner, kind, generation):
    data = bytearray()
    while len(data) < 2:
        part = owner.recv(2-len(data))
        if not part:
            raise EOFError("lease closed mid-event")
        data.extend(part)
    print("event", chr(data[0]), data[1], flush=True)
    if data != kind.encode() + bytes([generation]):
        raise RuntimeError(f"expected {kind} for generation {generation}")


def quiet(owner, seconds):
    if select.select([owner], [], [], seconds)[0]:
        raise RuntimeError(f"unexpected lease traffic {owner.recv(2)!r}")


@contextmanager
def suspended(peer, *, child=False):
    os.kill(peer.pid, signal.SIGSTOP)
    try:
        if child and not os.WIFSTOPPED(os.waitpid(peer.pid, os.WUNTRACED)[1]):
            raise RuntimeError('child exited before suspension')
        yield
    finally:
        os.kill(peer.pid, signal.SIGCONT)


@contextmanager
def occupy(name):
    # The sole control peer gets an offer before the five-second handshake
    # deadline. Leave the independent XPC service running.
    directory = Path(os.environ.get('XDG_RUNTIME_DIR') or tempfile.gettempdir())
    path = directory / f'jackstay-{os.geteuid()}' / (name + '.sock')
    with socket.socket(socket.AF_UNIX) as peer:
        peer.settimeout(2)
        peer.connect(str(path))
        if not peer.recv(1):
            raise RuntimeError('control peer was not admitted')
        yield


def replay(args, dash, owner, prefix, token):
    sock, root, host = dash
    view = next(n['id'] for n in walk(root) if n['kind'] == 'view')

    def invoke(cmd):
        request(sock, 'commands/invoke', {'command': 'command/' + cmd, 'target': view})

    with metal(args.approve, prefix + '-1', token, args.output, 'r') as live:
        owner.sendall(bytes([1]))
        expect(owner, 'A', 1)
        time.sleep(.5)
        sample(dash, args.output, 'live')
        with launch(args.approve, prefix + '-2') as pending:
            with suspended(pending):
                owner.sendall(bytes([2]))
                quiet(owner, .35)
                invoke('text')
                expect(owner, 'R', 2)
                quiet(owner, 2)
        blocked = args.occupy or args.expire
        with occupy(prefix + '-1') if blocked else nullcontext():
            resumed = time.monotonic()
            invoke('focus_tab')
            if blocked:
                quiet(owner, 4.5 if args.expire else .6)
                sample(dash, args.output, 'blocked', garden=True)
        if args.expire:
            # Hold a second handshake across the eight-second first-image
            # deadline. A retry must not extend it.
            time.sleep(.05)
            with occupy(prefix + '-1'):
                expect(owner, 'T', 1)
                elapsed = time.monotonic() - resumed
                if not 8 <= elapsed < 9:
                    raise RuntimeError(f'first-image deadline changed: {elapsed}')
                print('first image timeout', elapsed)
            quiet(owner, 2.5)
            sample(dash, args.output, 'late', garden=True)
            return
        quiet(owner, 3)
        sample(dash, args.output, 'visible')
        with suspended(live):
            # No captures or input until a real host event. A timeout in
            # the test is a failure and never triggers a replacement.
            start = time.monotonic()
            expect(owner, 'T', 1)
            detected = time.monotonic()
            os.kill(live.pid, 0)
        # Give the expired peer longer than the old two-second retry delay.
        quiet(owner, 2.5)
        sample(dash, args.output, 'expired', garden=True)
        with launch(args.approve, prefix + '-3'):
            offered = time.monotonic()
            owner.sendall(bytes([3]))
            expect(owner, 'A', 3)
            adopted = time.monotonic()
            print('expiry ms', round(1000*(detected-start), 2),
                  'CPU offer to receipt ms', round(1000*(adopted-offered), 2), flush=True)
            quiet(owner, 2)
            sample(dash, args.output, 'rescued')
            owner.close()
            time.sleep(2)
            sample(dash, args.output, 'revoked', garden=True)
        if host.poll() is not None:
            raise RuntimeError('dashboard exited')
        time.sleep(.5)
        sample(dash, args.output, 'late', garden=True)


@contextmanager
def dashboard(args):
    preflight(args.approve)
    args.output.mkdir()
    owner, client = socket.socketpair()
    owner.settimeout(12)
    prefix = 'ambient-' + secrets.token_hex(12)
    token = secrets.token_hex(16)
    with owner, client, tempfile.TemporaryDirectory(dir='/tmp') as tmp, (args.output/'host.log').open('w') as log:
        folder = Path(tmp)
        seed(folder)
        flags = ['--metal_presentation_log:' + str(args.output/'shown.csv')]
        with window(args.binary, folder, 'lease2:' + prefix, log, owner=client,
                    token=token, ids=',1,', flags=flags) as dash:
            yield dash, owner, prefix, token


def disconnected(args):
    # Use the ordinary receiver and the stock producer extent. No HD probe
    # log or fault switches are needed to judge the owner events and images.
    with dashboard(args) as (dash, owner, prefix, token):
        endpoint = prefix + '-1'
        retry = args.output / 'retry'
        retry.mkdir()
        with ExitStack() as replacement, ExitStack() as original:
            live = original.enter_context(metal(args.approve, endpoint, token, args.output, 'r'))
            owner.sendall(bytes([1]))
            expect(owner, 'A', 1)
            quiet(owner, .5)
            sample(dash, args.output, 'attached')
            # The only suspended process is the test dashboard we just launched.
            with suspended(dash[2], child=True) if args.race else nullcontext():
                start = time.monotonic()
                live.crash()
                if not args.race:
                    expect(owner, 'D', 1)
                    print('disconnect seconds', time.monotonic() - start, flush=True)
                original.close()
                retired = time.monotonic()
                peer = replacement.enter_context(metal(args.approve, endpoint, token, retry, 'r'))
                if peer.pid == live.pid:
                    raise RuntimeError('expected a new process')
                print('publisher pids', live.pid, peer.pid, 'bootout', retired-start,
                      'ready', time.monotonic()-start, flush=True)
                if args.race:
                    quiet(owner, 0)
            if args.race:
                elapsed = time.monotonic()-start
                print('resume seconds', elapsed, flush=True)
                if elapsed >= 1.0:
                    raise RuntimeError('replacement missed the reconnect window')
                expect(owner, 'D', 1)
                print('disconnect seconds', time.monotonic()-start, flush=True)
            quiet(owner, 2.5)
            sample(dash, args.output, 'retired', garden=True)
        peer_log = (retry / (endpoint + '.log')).read_text()
        if 'first native frame' in peer_log or 'idle after' in peer_log:
            raise RuntimeError('unoffered publisher received demand')
        with launch(args.approve, prefix + '-2'):
            owner.sendall(bytes([2]))
            expect(owner, 'A', 2)
            quiet(owner, .5)
            sample(dash, args.output, 'replacement')
            owner.close()
            time.sleep(1)
            sample(dash, args.output, 'revoked', garden=True)


def run(args):
    if args.disconnect or args.race:
        return disconnected(args)
    with dashboard(args) as session:
        replay(args, *session)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('--approve', required=True)
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--race', action='store_true', help='replace Metal service before the dashboard can observe loss')
    scenario.add_argument('--disconnect', action='store_true', help='check explicit release after abrupt Metal producer loss')
    scenario.add_argument('--occupy', action='store_true', help='hold the control slot across re-show')
    scenario.add_argument('--expire', action='store_true', help='hold control through the first-frame deadline')
    parser.add_argument('--binary', required=True, type=Path)
    args = parser.parse_args()
    args.output = args.output.resolve()
    run(args)
