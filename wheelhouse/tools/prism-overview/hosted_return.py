"""Disposable observe-only Wheelhouse receiver for the Tide session trial."""
from contextlib import ExitStack
import importlib.util
import os
import subprocess


class HostedReturn:
    def __init__(self, stack, native, sender, root, evidence, *, control=subprocess.PIPE):
        from multiple import process, wait
        self.wait = wait
        # The pinned fixture stores its workspace configuration in module globals.
        # Give each receiver its own instance, including after a regrant.
        spec = importlib.util.spec_from_file_location('reverse', native.parent/'reverse/reverse.py')
        r = self.fixture = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(r)
        root.mkdir(mode=0o700)
        evidence.mkdir()
        r.root, r.OUT = root, evidence
        r.owner, _ = r.seeded()
        r.panel = r.owner + '/view/u:2'
        self.log = evidence/'sender.log'
        self.resources = stack.enter_context(ExitStack())
        log = self.resources.enter_context(self.log.open('w'))
        self.sender = self.resources.enter_context(process(
            [sender, root/'outer.sock'], stdout=log, stdin=control))
        self.until('ready')
        args = [r.terminal.WH/'build/wheelhouse', *[f'--{key}:{root}/{key}' for key in
                ('user', 'project', 'dashboard', 'automation_socket')]]
        env = dict(HOME=str(root), PATH='/usr/bin:/bin:/usr/sbin:/sbin',
                   SHELL='/bin/sh', USER=os.environ['USER'], TMPDIR=str(root))
        if control != subprocess.PIPE:
            env['WH_CAMERA_RECEIPTS'] = '1'
        self.draws = evidence/'receiver.log'
        trace = self.resources.enter_context(self.draws.open('w'))
        self.host = self.resources.enter_context(process(args, env=env, cwd=root, stderr=trace))
        assert self.until('connected ') == 'connected 2'
        wait(lambda: (root/'automation_socket').exists())
        placement = r.request('observed/placement')
        r.window = next(n['id'] for n in placement['nodes']
                        if any(m['id'] == r.panel for m in r.tree([n])))
        self.sequence = 0

    def until(self, prefix):
        def match():
            assert self.sender.poll() is None, self.log.read_text()
            return next((s for s in self.log.read_text().splitlines(keepends=True)
                         if s.endswith('\n') and s.startswith(prefix)), None)
        return self.wait(match).strip()

    def publish(self, jpeg):
        self.fixture.send(self.sender, jpeg)
        self.sequence += 1
        _, _, status, crc = self.until(f'frame {self.sequence} ').split()
        assert status == '0', self.log.read_text()
        if self.sequence == 1:
            self.until('viewport ')
            self.fixture.observe('hosted')
        # One frame in flight. A producer ACK alone says nothing about the tab.
        def admitted():
            assert self.host.poll() is None, self.draws.read_text()
            rows = [s.split() for s in self.draws.read_text().splitlines(keepends=True)
                    if s.startswith('return-draw ') and s.endswith('\n')]
            versions = set()
            for _, version, width, height, control in rows:
                assert (width, height, control) == ('960', '540', '0'), rows
                versions.add(int(version))
            assert versions <= set(range(1, self.sequence + 1)), rows
            return len(versions) == self.sequence
        self.wait(admitted)
        return crc

    def close(self):
        r = self.fixture
        receipt = r.request('intents/apply', dict(intent='close-tab', owner=r.owner, tab=r.panel))
        assert receipt['accepted']
        assert self.sender.wait(timeout=6) == 0
        r.observe('removed')
        events = self.log.read_text().splitlines()
        assert events[-2:] == ['host closed', 'drained'], events
        assert not {'toggle', 'button'}.intersection(events)
        assert self.host.poll() is None
        self.resources.close()
