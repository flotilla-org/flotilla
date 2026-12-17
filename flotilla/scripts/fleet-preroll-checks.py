#!/usr/bin/env python3
"""Read-only pre-roll refusals."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / 'ci/fleet-candidates'))
import cleat_pairing  # noqa: E402
import source_layout  # noqa: E402

SHA = re.compile(r'[0-9a-f]{40}')

# Executed by the remote Python, never by a remote shell with interpolated paths.
REMOTE = r'''
import base64, hashlib, json, os, pathlib, sys
request = json.loads(base64.b64decode(sys.argv[1]))
paths = [pathlib.Path(os.path.expanduser(p)) for p in request['paths']]
print(json.dumps([hashlib.sha256(p.read_bytes()).hexdigest() if p.is_file() else 'missing' for p in paths]))
'''


def remote(host, request, command):
    """Injected executable boundary: HOST COMMAND; stdin is a Python program."""
    payload = base64.b64encode(json.dumps(request).encode()).decode()
    # Carry the request in the Python program on stdin, not in the SSH command.
    program = REMOTE.replace('sys.argv[1]', repr(payload), 1)
    invocation = 'python3 -'
    if command:
        args = [command, host, invocation]
    elif host == 'raclette':
        args = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10', 'silo',
                'qm guest exec 106 --pass-stdin 1 -- /bin/sh -c ' + shlex.quote(invocation)]
    else:
        args = ['ssh', '-o', 'BatchMode=yes', '-o', 'ConnectTimeout=10', host, invocation]
    result = subprocess.run(args, input=program, text=True, capture_output=True, check=True, timeout=120)
    output = json.loads(result.stdout)
    if host == 'raclette' and not command:
        if not isinstance(output, dict) or output.get('exitcode') != 0:
            raise RuntimeError(f"raclette guest command refused: {output}")
        output = json.loads(output.get('out-data', 'null'))
    if not isinstance(output, list) or len(output) != len(request['paths']):
        raise RuntimeError(f'{host}: invalid hash response')
    return output


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_files(host, sources, paths, run):
    expected = [digest(p) for p in sources]
    try:
        actual = run(host, {'paths': paths})
    except subprocess.CalledProcessError as error:
        return [f'{host}: remote command failed: {error}; {error.stderr}']
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        return [f'{host}: remote command failed: {error}']
    errors = [f'{host}:{path}: installed sha256={got}, generation sha256={want}'
              for path, got, want in zip(paths, actual, expected) if got != want]
    return errors


def check_cleat_pairing(root, generation, manifest, git):
    """The generation's Cleat must be the Cleat its Flotilla pairs with.

    `root` is the generation's source checkout, so its layout is the
    generation's (see "Automatic pre-roll refusals" in docs/fleet-install.md).
    In flotilla's own repository the Cleat must contain the Cleat its Flotilla
    declares (#4051). In the tree (#4791) one commit builds both, so the
    manifest must record that tree commit as its Cleat source too.
    """
    try:
        document = json.loads(Path(manifest).read_text())
        if document.get('generation') != generation:
            return [f'{manifest}: manifest is for generation {document.get("generation")}, not {generation}']
        if source_layout.tree_of(root) is not None:
            flotilla, cleat = document['sources']['flotilla'], document['sources']['cleat']
            if not isinstance(flotilla, str) or not SHA.fullmatch(flotilla):
                return [f'cleat pairing: flotilla source must be an exact 40-character commit: {flotilla!r}']
            if cleat != flotilla:
                return [f'cleat pairing: the generation pins cleat {cleat}, not the tree commit {flotilla} '
                        'its flotilla is built from']
            return []
        cleat_pairing.require_pairing(cleat_pairing.declared_revision(root),
                                      cleat_pairing.normalize_pin(document['sources']['cleat']), git)
    except (cleat_pairing.PairingError, OSError, ValueError, KeyError, TypeError) as error:
        return [f'cleat pairing: {error}']
    return []


def check(root, generation, run, manifest=None, git=cleat_pairing.git_run):
    errors = check_cleat_pairing(root, generation, manifest, git) if manifest else []
    for host, names, directory in [
        ('raclette', ['lab-fleet-promote', 'lab-fleet-promote-follow', 'lab-fleet-finalize-darwin', 'generation_validation.py'], '/usr/local/sbin/'),
        ('comte', ['lab-darwin-sign', 'generation_validation.py'], '~/.local/libexec/'),
    ]:
        # Operator-owned lab tools are only read: never repaired.
        errors += check_files(host, [root / 'ci/fleet-candidates' / n for n in names],
                              [directory + n for n in names], run)
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('generation')
    parser.add_argument('--source-root', type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument('--host-command', help='injected executable accepting HOST COMMAND and Python program on stdin')
    parser.add_argument('--manifest', type=Path, required=True, help="the generation's generation.json, for its source pins")
    args = parser.parse_args()
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]{0,127}', args.generation):
        parser.error('invalid generation ID')
    try:
        errors = check(args.source_root, args.generation, lambda h, r: remote(h, r, args.host_command), args.manifest)
        if errors:
            print('pre-roll refused:\n' + '\n'.join(errors), file=sys.stderr)
            return 1
    except subprocess.CalledProcessError as error:
        print(f"pre-roll refused: remote command failed: {error}; {error.stderr}", file=sys.stderr)
        return 1
    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired) as error:
        print(f'pre-roll refused: {error}', file=sys.stderr)
        return 1
    print(f'pre-roll tool hashes match generation {args.generation}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
