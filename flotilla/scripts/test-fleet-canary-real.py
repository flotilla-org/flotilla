#!/usr/bin/env python3
"""The whole canary against binaries built from this checkout, short of Docker.

flotillad, drydockd, its provider host, the vessel agent and Cleat are the real ones. drydock's `local`
module makes the vessel, a directory of this machine, where a host's drydockd would make a container;
a stand-in on a Unix socket answers for the Docker engine the canary asks for leftovers."""
import contextlib
import http.server
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

SCRIPTS = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('fleet_canary', SCRIPTS / 'fleet-canary.py')
canary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(canary)

PROGRAMS = ('flotilla', 'flotillad', 'flotilla-table', 'flotilla-mcp', 'flotilla-vessel', 'drydockd', 'drydock-host', 'drydock-agent', 'cleat')
SKILLS = 'https://github.com/rjwittams/rjw-skills.git'
IMAGE = 'forgejo.lab.flotilla.work/lab/crew@sha256:' + 'a' * 64
ELSEWHERE = 'docker.io/library/crew@sha256:' + 'a' * 64
# Where a vessel that is a directory of this machine keeps what one in a container keeps inside it.
CONTAINED = Path('/tmp/flotilla-config')


class Engine(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    """A Docker engine's API, as far as listing containers by label and removing them. Removing one ends
    what runs in the vessels beside its socket."""
    daemon_threads = True

    def __init__(self, path):
        self.held = {}
        super().__init__(str(path), Answer)
        threading.Thread(target=self.serve_forever, daemon=True).start()


class Answer(http.server.BaseHTTPRequestHandler):
    def address_string(self):
        return 'canary'

    def log_message(self, *_):
        pass

    def answer(self, status, body=None):
        self.send_response(status)
        self.end_headers()
        if body is not None:
            self.wfile.write(json.dumps(body).encode())

    def do_GET(self):
        url = urlsplit(self.path)
        assert url.path == '/containers/json', url
        query = parse_qs(url.query)
        assert query['all'] == ['1'], 'a stopped container is a leftover too'
        wanted, = json.loads(query['filters'][0])['label']
        self.answer(200, [{'Id': name} for name, label in self.server.held.items() if label == wanted])

    def do_DELETE(self):
        self.server.held.pop(urlsplit(self.path).path.rpartition('/')[2])
        subprocess.run(['pkill', '-KILL', '-f', f'^{Path(self.server.server_address).parent}/vessels/'], check=False)
        self.answer(204)


class LocalCanary(canary.Canary):
    """The canary, whose vessel here shares this machine's files and its Git configuration: it clones
    the scratch repository from its path, and needs no name in /etc/hosts."""

    def repository_reach(self, port):
        return ''


def stage(root, binaries):
    """A generation of the built programs, as far as the canary and its daemons read one."""
    release = root / 'release'
    guest = release / 'share/flotilla/guest-tools/linux-amd64'
    for directory in (release / 'bin', guest / 'bin', guest / 'lib', guest / 'share/terminfo/x'):
        directory.mkdir(parents=True)
    for name, binary in binaries.items():
        shutil.copy2(binary, release / 'bin' / name)
        if name in ('flotilla-vessel', 'drydock-agent', 'flotilla-table', 'flotilla-mcp', 'cleat'):
            # A guest file is capped at 128 MiB, which a debug build passes.
            subprocess.run(['strip', '-o', guest / 'bin' / name, binary], check=True)
    # Buck's outputs may be read-only, and a test writes over one.
    for path in [*(release / 'bin').iterdir(), *(guest / 'bin').iterdir()]:
        path.chmod(0o755)
    # The Cleat Buck builds here carries its terminal library; a candidate's loads this one.
    shutil.copy2('/bin/true', guest / 'lib/libghostty-vt.so.0')
    terminfo = next(path for path in map(Path, ('/usr/share/terminfo', '/lib/terminfo', '/usr/lib/terminfo'))
                    if (path / 'x/xterm-256color').is_file())
    shutil.copy2(terminfo / 'x/xterm-256color', guest / 'share/terminfo/x/xterm-ghostty')
    (guest / 'share/terminfo/LICENSE').write_text('Stand-in.\n')
    sys.path.insert(0, str(SCRIPTS.parent / 'ci/fleet-candidates'))
    sys.dont_write_bytecode = True
    import generation_validation as generation
    sources = {name: '1' * 40 for name in ('flotilla', 'cleat', 'mattpocock-skills', 'rjw-skills')}
    files = [{'path': str(path.relative_to(guest)), 'size_bytes': path.stat().st_size,
              'sha256': generation.hashlib.sha256(path.read_bytes()).hexdigest()}
             for path in sorted(guest.rglob('*')) if path.is_file()]
    (guest.parent / 'catalog.json').write_text(json.dumps({
        'schema_version': 1, 'sources': sources, 'cohort': '1',
        'layers': generation.load_guest_layers(SCRIPTS.parent / 'stdlib/guest-layers'),
        'platforms': {generation.GUEST_TARGET: {'root': generation.GUEST_TREE, 'files': files}}}))
    (release / 'manifest.json').write_text(json.dumps({'sources': sources, 'guest_tools_cohort': '1'}))
    (release / '.generation.json').write_text(json.dumps({'sources': sources, 'source_run': {'api_run_id': 1}}))
    for tool in ('cargo', 'rustc'):
        stand_in = release / 'bin' / tool
        stand_in.write_text(f'#!/bin/sh\necho "{tool} 1.99.0 (stand-in)"\n')
        stand_in.chmod(0o755)
    shutil.copyfile(SCRIPTS / 'fleet-canary-agent.sh', release / 'fleet-canary-agent.sh')
    # The generation's skill bundle; its pinned source is read from a repository of this machine.
    source = root / 'rjw-skills'
    skill = source / 'skills/consistency-review/SKILL.md'
    skill.parent.mkdir(parents=True)
    skill.write_text('---\nname: consistency-review\ndescription: Stand-in.\n---\n# Consistency review\n')
    git = ['git', '-C', source, '-c', 'user.name=Canary', '-c', 'user.email=canary@localhost']
    for command in (['init', '-q'], ['add', '.'], ['commit', '-q', '-m', 'skills']):
        subprocess.run([*git, *command], check=True)
    revision = subprocess.check_output([*git, 'rev-parse', 'HEAD'], text=True).strip()
    skills = release / 'share/flotilla/skills'
    shutil.copytree(source / 'skills', skills / 'skills')
    (skills / '.flotilla-skill-catalog.json').write_text(json.dumps([
        {'source': 'rjw-skills', 'repository': 'rjwittams/rjw-skills', 'revision': revision,
         'name': 'consistency-review', 'path': 'skills/consistency-review'}]))
    (skills / '.flotilla-sources.json').write_text(json.dumps({'schema_version': 5, 'sources': [
        {'name': 'rjw-skills', 'repository': SKILLS, 'revision': revision}]}))
    # Whatever Git would ask of a git:// service, the lab's among them, is noted, and not answered.
    asked = release / 'git-proxy'
    asked.write_text(f'#!/bin/sh\necho "$@" >> {root}/git-asked\n')
    asked.chmod(0o755)
    (release / 'gitconfig').write_text(
        f'[url "{source.as_uri()}"]\n\tinsteadOf = {SKILLS}\n[core]\n\tgitproxy = {asked}\n')
    return release


def environment(release, root, isolated=canary.isolated_environment):
    return {**isolated(release, root), 'GIT_CONFIG_SYSTEM': str(release / 'gitconfig')}


def provider(root, release, engine):
    """The host's crew provider, making vessels of directories below `root`."""
    return canary.CrewProvider('crews', {'module': 'local', 'settings': {
        'root': str(root / 'vessels'), 'agent': str(release / 'bin/drydock-agent')}, 'storage_host': 'this-host'}, engine.server_address)


def processes_of(root):
    """The processes, other than this one, started with something of `root`. A container ends what runs
    in it; a vessel that is a directory leaves its Cleat, which is ended here."""
    found = []
    for process in Path('/proc').glob('[0-9]*'):
        with contextlib.suppress(OSError):
            if (int(process.name) != os.getpid() and str(root).encode() in
                    (process / 'cmdline').read_bytes() + (process / 'environ').read_bytes()):
                command = (process / 'cmdline').read_bytes().replace(b'\0', b' ').decode()
                if command.startswith(f'{CONTAINED}/vessel-layers/'):
                    os.kill(int(process.name), signal.SIGKILL)
                else:
                    found.append(command)
    return found


def ended(probe, aliases=True):
    """Every process of the probe is gone, one just killed taking a moment to be, and every name for
    its directory elsewhere."""
    assert not aliases or not [alias for alias in Path('/tmp').glob('flt-e-*') if os.readlink(alias).startswith(str(probe))]
    deadline = time.monotonic() + 5
    while left := processes_of(probe):
        assert time.monotonic() < deadline, left
        time.sleep(0.1)


@contextlib.contextmanager
def vessel_state():
    """Remove what vessels made meanwhile keep outside their own directory."""
    kept = [CONTAINED / name for name in ('crew-sockets', 'vessel-layers', 'agent-homes/requesters', 'agent-material/requesters')]
    before = {path for directory in kept if directory.is_dir() for path in directory.iterdir()}
    made = []
    try:
        yield made
    finally:
        for path in {path for directory in kept if directory.is_dir() for path in directory.iterdir()} - before:
            # Another run beside this one makes its own: only those of this one's vessels go.
            if any(name in path.name for name in made):
                subprocess.run(['chmod', '-R', 'u+w', path], check=False)
                shutil.rmtree(path, ignore_errors=True)


def named(probe):
    """What names, in their paths, the state of each vessel and convoy the probe's records tell of."""
    logs = ''.join(path.read_text(errors='replace') for path in [*probe.glob('*.log'), *probe.glob('crew-report.json')])
    return re.findall(r'(?<=local-)[0-9a-f]{12}|convoy-[0-9a-f]{32}', logs)


def run(root, release, engine, *, made, expect=None, image=IMAGE):
    """One canary from its preparation to its cleanup; the failure it named, if it failed."""
    probe = Path(tempfile.mkdtemp(prefix='probe.', dir=root))
    (probe / 'config').mkdir()
    # Containers and CI runners need not have 20 GiB free.
    (probe / 'config/daemon.toml').write_text('[admission]\nfree_space_floor_gib = 1\n')
    failure = None
    with (probe / 'commands.log').open('w') as log:
        commands = canary.Commands(environment(release, probe), log)
        gate = LocalCanary(release, probe, commands, timeout=60, image=image, provider=provider(root, release, engine))
        # A container only Docker knows of, and one of the fleet's beside it.
        engine.held.update({'left-behind': f'{canary.OWNER_LABEL}={gate.instance}', 'fleet-crew': f'{canary.OWNER_LABEL}=b3-docker'})
        if expect is None:
            del engine.held['left-behind']
        try:
            gate.exercise()
        except canary.CanaryFailure as error:
            failure = str(error)
        finally:
            made += named(probe)
            gate.stop()
            canary.kill_processes_of(probe)
    if (failure is None) != (expect is None) or any(words not in failure for words in expect or ()):
        for name in ('drydockd.log', 'flotillad.log'):
            print(f'--- {name}\n' + (probe / name).read_text()[-6000:], file=sys.stderr)
        raise AssertionError(f'expected {expect}, and the canary said {failure}')
    assert engine.held == {'fleet-crew': f'{canary.OWNER_LABEL}=b3-docker'}, engine.held
    ended(probe)
    # The lab's Forgejo is out of reach of many a machine, and a start would wait for what it asked there.
    asked = root / 'git-asked'
    assert not asked.exists(), f'the canary asked another machine for its repository: {asked.read_text()}'
    assert not list((root / 'vessels').glob('local-*')), 'drydockd kept a vessel'
    return probe


# Another flotilla's crews run on an engine whose `docker` is on the PATH of the canary's daemons. They
# advertise none of it and never call it, so nothing there is listed or removed.
def passes(root, release, engine, made):
    called = root / 'docker-calls'
    docker = release / 'bin/docker'
    docker.write_text(f'''#!/bin/sh
echo "$@" >> {called}
case $1 in
  ps) printf '%064d\\tenv-of-a-live-crew\\n' 7 ;;
  info) echo '{{}}' ;;
  *) echo 'Docker version 29.0.0, build 1' ;;
esac
''')
    docker.chmod(0o755)
    advertised = []
    ready = LocalCanary.provider_ready

    def provider_ready(self):
        advertised[:] = [(row['key'], row['class']) for row in self.rows('host_observation_providers')]
        return ready(self)
    try:
        with patch.object(LocalCanary, 'provider_ready', provider_ready):
            probe = run(root, release, engine, made=made)
    finally:
        docker.unlink()
    assert not called.exists(), called.read_text()
    assert advertised and not [row for row in advertised if 'docker' in row[0] or row[1] == 'Container'], advertised
    report = json.loads((probe / 'crew-report.json').read_text())
    # The vessel's discovery offers the canary's adapter only from its environment.
    assert report['environment']['FLOTILLA_FLEET_CANARY'] == '1', report


# An image in another registry, on a host that has no token for the lab's.
def passes_without_the_labs_registry(root, release, engine, made):
    with patch.dict(os.environ, {'HOME': str(root / 'no-credentials')}):
        run(root, release, engine, made=made, image=ELSEWHERE)


# A candidate whose agent does not start in a vessel: the canary says so, and leaves nothing.
def names_an_agent_that_does_not_start(root, release, engine, made):
    agents = [release / 'bin/drydock-agent', release / 'share/flotilla/guest-tools/linux-amd64/bin/drydock-agent']
    kept = [agent.read_bytes() for agent in agents]
    try:
        for agent in agents:
            agent.write_text('#!/bin/sh\necho "agent refused by test" >&2\nexit 1\n')
        run(root, release, engine, made=made, expect=['vessel Realised', 'agent refused by test'])
    finally:
        for agent, content in zip(agents, kept):
            agent.write_bytes(content)


# A crew that ends at every launch: the canary says so, and does not wait for more.
def names_a_terminal_that_does_not_start(root, release, engine, made):
    agent = release / 'fleet-canary-agent.sh'
    kept = agent.read_bytes()
    try:
        agent.write_text('#!/bin/sh\nexit 1\n')
        run(root, release, engine, made=made, expect=['terminal_session', 'failed: ', 'exited with code 1 at launch', 'is not launched again'])
    finally:
        agent.write_bytes(kept)


@contextlib.contextmanager
def crew_running(root, release, engine, made):
    """The canary as its own process, with its crew running: that process, and the canary's directory."""
    driver = '''
import importlib.util, sys
from pathlib import Path
from unittest.mock import patch
spec = importlib.util.spec_from_file_location('real', sys.argv[1])
real = importlib.util.module_from_spec(spec)
spec.loader.exec_module(real)
root, release = map(Path, sys.argv[2:])
engine = type('Engine', (), {'server_address': str(root / 'engine.sock')})
canary = real.canary
with patch.object(canary, 'Canary', real.LocalCanary), patch.object(canary, 'isolated_environment', real.environment), \\
        patch.object(canary, 'live_registry_spec', lambda log: None), \\
        patch.object(canary, 'live_canary_image', lambda log, default: real.IMAGE), \\
        patch.object(canary, 'crew_provider', lambda home: real.provider(root, release, engine)), \\
        patch.object(canary, 'verify_baseline', lambda report: print('crew running', flush=True) or real.time.sleep(60)):
    sys.exit(canary.main([str(release)]))
'''
    process = subprocess.Popen([sys.executable, '-c', driver, __file__, root, release], stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True, start_new_session=True)
    try:
        said = process.stdout.readline()
        probe = Path(said.partition('logs: ')[2].partition(';')[0])
        engine.held['left-behind'] = said.strip().rpartition(' ')[2]
        assert process.stdout.readline() == 'crew running\n', process.communicate()[1]
        made += named(probe)
        yield process, probe
    finally:
        if process.poll() is None:
            process.kill()
        process.communicate()


# Nothing of a canary killed outright runs on: neither its daemons nor what they started. Its container
# stays on the engine, under its label.
def leaves_no_process_when_killed(root, release, engine, made):
    with crew_running(root, release, engine, made) as (process, probe):
        process.kill()
        process.wait()
        # What runs in the vessel is its container's to end, and stays with it.
        subprocess.run(['pkill', '-KILL', '-f', f'^{root}/vessels/'], check=False)
        ended(probe, aliases=False)
    assert engine.held.pop('left-behind').startswith(f'{canary.OWNER_LABEL}=fleet-canary-'), engine.held
    for alias in Path('/tmp').glob('flt-e-*'):
        if os.readlink(alias).startswith(str(probe)):
            alias.unlink()
    shutil.rmtree(probe)


# A service manager stops the canary, its drydockd and its flotillad at once, with a crew running.
def leaves_nothing_when_interrupted(root, release, engine, made):
    with crew_running(root, release, engine, made) as (process, probe):
        for name in ('drydockd', 'flotillad'):
            subprocess.run(['pkill', '-TERM', '-f', f'{release}/bin/{name} .*{probe}'], check=True)
        process.send_signal(signal.SIGTERM)
        _, stderr = process.communicate(timeout=60)
    assert process.returncode == 128 + signal.SIGTERM, (process.returncode, stderr)
    assert 'canary stopped by SIGTERM' in stderr, stderr
    assert engine.held == {'fleet-crew': f'{canary.OWNER_LABEL}=b3-docker'}, engine.held
    assert not probe.exists(), probe
    ended(probe)


def main():
    binaries = dict(zip(PROGRAMS, (Path(path).resolve() for path in sys.argv[1:]), strict=True))
    # The production socket uses a short /tmp path regardless of TMPDIR.
    with tempfile.TemporaryDirectory(prefix='canary-test.', dir='/tmp') as directory, vessel_state() as made:
        root = Path(directory)
        home = root / 'host-home'
        token = home / '.config/flotilla/credentials/lab-forgejo-registry-pull.token'
        token.parent.mkdir(parents=True)
        token.write_text('test-registry-token\n')
        release = stage(root, binaries)
        engine = Engine(root / 'engine.sock')
        try:
            with patch.dict(os.environ, {'HOME': str(home)}):
                for scenario in (passes, passes_without_the_labs_registry, names_an_agent_that_does_not_start,
                                 names_a_terminal_that_does_not_start, leaves_no_process_when_killed, leaves_nothing_when_interrupted):
                    started = time.monotonic()
                    scenario(root, release, engine, made)
                    print(f'{scenario.__name__}: {time.monotonic() - started:.1f}s', flush=True)
        finally:
            engine.shutdown()
            subprocess.run(['chmod', '-R', 'u+w', root], check=False)
    print('real-daemon canary contract passed')


if __name__ == '__main__':
    main()
