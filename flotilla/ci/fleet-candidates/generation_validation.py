#!/usr/bin/env python3
"""Canonical validation for fleet candidates and promoted generations."""

import argparse
import base64
import contextlib
import copy
import datetime
import hashlib
import http.client
import io
import json
import os
import plistlib
import re
import secrets
import shlex
import shutil
import socket
import ssl
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zlib
from pathlib import Path, PurePosixPath
from xml.parsers.expat import ExpatError

PLATFORMS = ("linux-x86_64-gnu2.36", "darwin-aarch64")
SOURCE_NAMES = ("flotilla", "cleat", "mattpocock-skills", "rjw-skills")
SKILLS_PREFIX = ("share", "flotilla", "skills")
# Credential-free `CODEX_HOME` template seeding each crew's scratch
# (flotilla-org/flotilla#1913). `scripts/fleet-install` points
# `FLOTILLA_CODEX_HOME_TEMPLATE` at this directory inside the generation.
#
# Adding a payload path was a one-time crossing while the *installed*
# generation's validator verified the incoming payload (ADR 0037): hosts on a
# validator predating a path refused it. An installer carrying #4862 verifies
# an incoming payload with the incoming generation's own validator, so from
# those installers on a new path or a new skill manifest schema needs no
# crossing. A host still on an older installer crosses deliberately (stage the
# incoming generation and run its own `install.sh`, or point
# `FLEET_GENERATION_VALIDATOR` at the incoming validator).
CODEX_HOME_PREFIX = ("share", "flotilla", "codex-home")
CODEX_HOME_CONFIG_FILE = "config.toml"
# Host-owned credential material, delivered to crews separately as a read-only
# `0400` copy of the central login. A generation must never carry one.
CODEX_CREDENTIAL_FILE = "auth.json"
# The CODEX_HOME template is deliberately absent here: `build-candidate.sh`
# hard-requires it, so no generation can be *produced* without one, and by
# ADR 0037 this same validator also verifies the generation a failed health
# check rolls *back* to. Requiring the path would retroactively invalidate
# every generation built before it existed, so a host whose first template-
# carrying generation failed health confirmation could not roll back off it.
# Enforce at production, tolerate at consumption.
REQUIRED_PAYLOAD = {
    "bin/flotilla", "bin/flotillad", "bin/cleat", "install.sh", "generation_validation.py",
    "share/flotilla/skills/.flotilla-sources.json",
}
# Produced together by build-candidate.sh, optional when decoding a previous
# generation so health rollback remains valid (ADR 0047).
CANARY_PAYLOAD = {
    "fleet-canary.py", "fleet-canary-agent.sh",
    # ADR 0047: retired payload accepted for rollback through the compatibility
    # roll; new candidates do not package it. Remove in generation 3.
    "crew-image-baseline.yaml",
}
# `bin/drydockd` is drydock's daemon, run beside flotillad as its own service, and
# `bin/drydock-host` the provider host it supervises. Like the CODEX_HOME template
# they are required at production (`produced-payload`, run by build-candidate.sh)
# and tolerated at consumption, so health rollback to a generation built before
# them still validates. Remove from the tolerance (move to REQUIRED_PAYLOAD) one
# roll after every installed generation carries them.
# `bin/tender` is the per-account Tender daemon (rigging's `tender serve`), run beside
# flotillad as its own service; it follows the same rule.
# `bin/fearnought` is the command that reads and drives a crew's conversation (#5411). Nothing on a
# host runs it as a service; it follows the same rule.
PRODUCED_PAYLOAD = {"bin/drydockd", "bin/drydock-host", "bin/fearnought", "bin/tender"}
# drydock's TypeScript host: an executable wrapper beside drydockd (where it
# finds `drydock-host-typescript`) and the tree it runs, with
# production dependencies installed and no symlinks. Required at production,
# tolerated at consumption for health rollback, like `bin/drydock-host`; the
# wrapper is a script, so it is not a Darwin signing target.
TYPESCRIPT_HOST_WRAPPER = "bin/drydock-host-typescript"
# Sibling binaries (#4249): `bin/flotilla-<command>` beside `bin/flotilla`, which hands
# `flotilla <command>` to it. The allowlist is `crates/flotilla-client/src/sibling.rs`; the
# producer reads it (`siblings`) and ships exactly those siblings (`produced-payload --sibling`).
# Every other door accepts any sibling path, so a later sibling needs no validator crossing, and,
# like `bin/drydock-host`, a generation built before a sibling shipped still validates for
# rollback. Each is native and executable, signed on Darwin, and copied to the stable root there.
SIBLING_PATTERN = re.compile(r"^bin/flotilla-[a-z][a-z0-9]*(?:-[a-z0-9]+)*$")
# Linux guest tools that share the prefix but are no siblings of the host `flotilla`.
NOT_SIBLINGS = {"bin/flotilla-vessel"}
# The `Sibling::<Name> => "<command>",` arms of `Sibling::command`, one per line.
SIBLING_ARM = re.compile(r'^\s*Sibling::\w+ => "(.*)",$')
TYPESCRIPT_HOST_TREE = "share/flotilla/drydock-host-typescript"
TYPESCRIPT_HOST_ENTRIES = {f"{TYPESCRIPT_HOST_TREE}/dist/main.js", f"{TYPESCRIPT_HOST_TREE}/package.json"}
SHA_PATTERN = re.compile(r"^[0-9a-f]{40}$")
DIGEST_PATTERN = re.compile(r"^[0-9a-f]{64}$")
GENERATION_PATTERN = re.compile(r"^(\d{8}T\d{6}Z-r\d+-f([0-9a-f]{12})-c([0-9a-f]{12}))$")
FLOTILLA_REPOSITORY = "https://github.com/flotilla-org/flotilla.git"


class AncestryError(ValueError):
    pass


def git_run(args, **kwargs):
    return subprocess.run(["git", *args], capture_output=True, text=True, **kwargs)


@contextlib.contextmanager
def fetched_history(repository, commits, label, run=git_run):
    """A scratch clone holding the history of `commits`, without blobs.

    `run` is the git process boundary: it takes an argument vector and optional
    `cwd` and `check` keywords (as subprocess.run does) and returns a completed process.
    """
    with tempfile.TemporaryDirectory() as scratch:
        for args in (["init", "--quiet"], ["remote", "add", "origin", repository]):
            run(args, cwd=scratch, check=True)
        for commit in commits:
            fetched = run(["fetch", "--quiet", "--filter=tree:0", "--no-tags", "origin", commit], cwd=scratch)
            if fetched.returncode != 0:
                raise AncestryError(f"cannot fetch {label} {commit}: {fetched.stderr.strip()}")
        yield scratch


def is_ancestor(scratch, ancestor, descendant, label, run=git_run):
    verdict = run(["merge-base", "--is-ancestor", ancestor, descendant], cwd=scratch)
    if verdict.returncode not in (0, 1):
        raise AncestryError(f"cannot compare {label} {descendant} with {ancestor}: {verdict.stderr.strip()}")
    return verdict.returncode == 0


def commits_between(scratch, ancestor, descendant, label, run=git_run):
    counted = run(["rev-list", "--count", f"{ancestor}..{descendant}"], cwd=scratch)
    if counted.returncode != 0:
        raise AncestryError(f"cannot count {label} commits {ancestor}..{descendant}: {counted.stderr.strip()}")
    return int(counted.stdout.strip())


def compare_revisions(repository, live, incoming, label, run=git_run):
    """How `incoming` moves from `live`: ("same"|"forward"|"rollback"|"diverged", commit count)."""
    if live == incoming:
        return "same", 0
    with fetched_history(repository, (live, incoming), label, run) as scratch:
        if is_ancestor(scratch, live, incoming, label, run):
            return "forward", commits_between(scratch, live, incoming, label, run)
        if is_ancestor(scratch, incoming, live, label, run):
            return "rollback", commits_between(scratch, incoming, live, label, run)
    return "diverged", 0
# Component metadata is embedded in the signed v2 pin list, so compatibility
# claims are authenticated together with the identity and archive digest.
COMPONENT_PATTERN = re.compile(r"^[a-z][a-z0-9-]*$")
FACT_PATTERN = re.compile(r"^([a-z][a-z0-9-]*(?::[a-z0-9][a-z0-9_.-]*)+)(?:=(0|[1-9][0-9]*))?$")
REQUIREMENT_PATTERN = re.compile(r"^([a-z][a-z0-9-]*(?::[a-z0-9][a-z0-9_.-]*)+)(?:(=|>=)(0|[1-9][0-9]*))?$")
INDEPENDENT_PLATFORM = "platform-independent"



GUEST_PREFIX = 'share/flotilla/guest-tools'
GUEST_CATALOG = f'{GUEST_PREFIX}/catalog.json'
GUEST_TARGET = 'linux/amd64'
GUEST_TREE = f'{GUEST_PREFIX}/linux-amd64'
# Guest composition (#3874) lives in the flotilla source's stdlib declaration
# (`stdlib/guest-layers/*.json`); this module holds no tool inventory. Production
# reads that declaration and embeds it in the catalog as `layers`; every later
# door validates against the embedded copy, which the archive digest
# authenticates. The Rust runtime applies the same rules to its compiled copy.
GUEST_MACHINE = 62  # ELF x86-64, the admitted linux/amd64 guest target
# ADR 0047: catalogs produced before #3874 embed no `layers`; they validate
# against the composition they were built with. Remove one roll after every
# installed generation's catalog embeds `layers`.
LEGACY_GUEST_LAYERS = [{
    'schema_version': 1, 'name': 'flotilla-tools',
    'members': [
        {'role': 'agent', 'file': 'bin/drydock-agent', 'format': 'elf'},
        {'role': 'cli', 'file': 'bin/flotilla-vessel', 'install': 'bin/flotilla', 'format': 'elf'},
        {'role': 'cleat', 'file': 'bin/cleat', 'install': 'bin/cleat', 'format': 'elf',
         'loads': {'libraries': ['libghostty-vt.so.0'], 'runpath': '$ORIGIN/../lib'}},
        {'role': 'cleat-library', 'file': 'lib/libghostty-vt.so.0', 'install': 'lib/libghostty-vt.so.0', 'format': 'elf'},
        {'role': 'terminfo', 'tree': 'share/terminfo', 'install': 'share/terminfo',
         'requires': [{'path': 'x/xterm-ghostty', 'format': 'terminfo'}, {'path': 'LICENSE'}]},
    ],
    'environment': {'path': ['bin'], 'variables': {'TERMINFO_DIRS': ['share/terminfo', '/usr/share/terminfo']}},
}]
# The drydock tools image a release's agent came from (#5465): registry/name@sha256.
TOOLS_IMAGE_PATTERN = re.compile(
    r'(?P<registry>[a-z0-9][a-z0-9.-]*(?::[0-9]+)?)/(?P<name>[a-z0-9]+(?:[._/-][a-z0-9]+)*)@(?P<digest>sha256:[0-9a-f]{64})')
GUEST_MEMBER_KEYS = {'role', 'file', 'tree', 'install', 'format', 'loads', 'requires'}


def is_tools_image(reference):
    return isinstance(reference, str) and TOOLS_IMAGE_PATTERN.fullmatch(reference) is not None


def guest_path(path):
    return (isinstance(path, str) and bool(path) and not path.startswith('/') and '\\' not in path
            and not path.endswith('/') and all(part not in ('', '.', '..') for part in path.split('/')))


def guest_overlaps(left, right, containing):
    inside = lambda child, parent: child == parent or child.startswith(parent + '/')
    return left == right or (containing and (inside(left, right) or inside(right, left)))


def guest_library(install, runpath, library):
    """The install path `library` resolves to through an origin-relative runpath."""
    if not runpath.startswith('$ORIGIN') or '/' not in install:
        return None
    resolved = install.split('/')[:-1]
    for part in runpath[len('$ORIGIN'):].split('/'):
        if part in ('', '.'):
            continue
        if part == '..':
            if not resolved:
                return None
            resolved.pop()
        else:
            resolved.append(part)
    return '/'.join(resolved + [library])


def check_guest_layer(layer):
    """Static declaration rules, matching `Composition::validate` in Rust."""
    name = layer.get('name') if isinstance(layer, dict) else None
    def refuse(message):
        raise ValueError(f'guest layer `{name}`: {message}')
    if not isinstance(layer, dict) or set(layer) - {'schema_version', 'name', 'members', 'environment'}:
        refuse('malformed declaration')
    if layer.get('schema_version') != 1:
        refuse(f"unsupported declaration schema {layer.get('schema_version')}")
    members = layer.get('members')
    if not isinstance(name, str) or not name or not isinstance(members, list) or not members:
        refuse('a layer has a name and at least one member')
    roles, sources, installs = set(), [], []
    for member in members:
        if not isinstance(member, dict) or set(member) - GUEST_MEMBER_KEYS:
            refuse('malformed member')
        role = member.get('role')
        if not isinstance(role, str) or not role or role in roles:
            refuse(f'empty or duplicate role `{role}`')
        roles.add(role)
        if ('file' in member) == ('tree' in member):
            refuse(f'member `{role}` names exactly one of `file` or `tree`')
        tree = 'tree' in member
        source = member['tree'] if tree else member['file']
        for path in [source] + ([member['install']] if 'install' in member else []):
            if not guest_path(path):
                refuse(f'member `{role}` path `{path}` must be relative and normalised')
        if any(guest_overlaps(source, other, tree or other_tree) for other, other_tree in sources):
            refuse(f'member `{role}` source `{source}` overlaps another member')
        sources.append((source, tree))
        install = member.get('install')
        if install is not None:
            if install == 'tools' or install.startswith('tools/'):
                refuse(f'member `{role}` installs under the reserved `tools` directory')
            if any(guest_overlaps(install, other, True) for other in installs):
                refuse(f'member `{role}` install `{install}` overlaps another member')
            installs.append(install)
        if tree and ('format' in member or 'loads' in member):
            refuse(f'tree member `{role}` declares formats per required entry')
        if not tree and member.get('requires'):
            refuse(f'file member `{role}` cannot require entries')
        if member.get('format', 'elf') not in ('elf', 'terminfo'):
            refuse(f'member `{role}` has an unknown format')
        for entry in member.get('requires', []):
            if not isinstance(entry, dict) or set(entry) - {'path', 'format'} or not guest_path(entry.get('path')) \
                    or entry.get('format', 'terminfo') != 'terminfo':
                refuse(f"member `{role}` required entry `{entry.get('path') if isinstance(entry, dict) else entry}` must be a normalised non-native path")
        loads = member.get('loads')
        if loads is not None:
            if member.get('format') != 'elf':
                refuse(f'member `{role}` loads libraries but is not native')
            if install is None:
                refuse(f'member `{role}` loads libraries but is not published')
            if not isinstance(loads, dict) or set(loads) != {'libraries', 'runpath'} or not loads['libraries']:
                refuse(f'member `{role}` declares an empty library list')
            for library in loads['libraries']:
                resolved = guest_library(install, loads['runpath'], library)
                if resolved is None:
                    refuse(f"member `{role}` runpath `{loads['runpath']}` is not origin-relative")
                if not any('file' in other and other.get('format') == 'elf' and other.get('install') == resolved for other in members):
                    refuse(f'member `{role}` loads `{library}`, but no published native member installs `{resolved}`')
    environment = layer.get('environment', {})
    if not isinstance(environment, dict) or set(environment) - {'path', 'variables'}:
        refuse('malformed environment')
    variables = environment.get('variables', {})
    for entry in environment.get('path', []) + [value for values in variables.values() for value in values]:
        if not (isinstance(entry, str) and entry.startswith('/')) and not guest_path(entry):
            refuse(f'environment entry `{entry}` must be absolute or a normalised install path')
    for variable in variables:
        if variable == 'PATH' or not re.fullmatch(r'[A-Za-z0-9_]+', variable):
            refuse(f'environment variable `{variable}` is not a settable name')


def load_guest_layers(directory):
    """The source declarations under `stdlib/guest-layers`, checked. A source
    that predates the declaration (#3874) was built against the legacy
    composition; the ADR 0047 shim above covers it for one roll."""
    if not Path(directory).exists():
        return copy.deepcopy(LEGACY_GUEST_LAYERS)
    layers = [json.loads(path.read_text()) for path in sorted(Path(directory).glob('*.json'))]
    if not layers:
        raise ValueError(f'no guest layer declarations in {directory}')
    for layer in layers:
        check_guest_layer(layer)
    return layers


def guest_native(content, name, loads=None):
    if len(content) < 64 or content[:6] != b'\x7fELF\x02\x01' or struct.unpack_from('<H', content, 18)[0] != GUEST_MACHINE:
        raise ValueError(f'{GUEST_TARGET}: invalid ELF64 little-endian amd64 artifact {name}')
    # Validate the dynamic loader contract directly, without executing guest bytes.
    offset = struct.unpack_from('<Q', content, 32)[0]
    size, count = struct.unpack_from('<HH', content, 54)
    if size < 56 or offset + size * count > len(content):
        raise ValueError(f'{GUEST_TARGET}: invalid program headers: {name}')
    if loads is None:
        return
    segments = [struct.unpack_from('<IIQQQQQQ', content, offset + size * i) for i in range(count)]
    loads_segments = [p for p in segments if p[0] == 1]
    dynamic = next((p for p in segments if p[0] == 2), None)
    if dynamic is None or dynamic[2] + dynamic[5] > len(content) or dynamic[5] % 16:
        raise ValueError(f'{GUEST_TARGET}: {name} lacks dynamic loader metadata')
    tags = [struct.unpack_from('<QQ', content, i) for i in range(dynamic[2], dynamic[2] + dynamic[5], 16)]
    strings = next((value for tag, value in tags if tag == 5), None)
    load = next((p for p in loads_segments if strings is not None and p[3] <= strings < p[3] + p[5]), None)
    if load is None:
        raise ValueError(f'{GUEST_TARGET}: {name} lacks dynamic string table')
    base = load[2] + strings - load[3]
    def string(index):
        start = base + index
        end = content.find(b'\0', start)
        if start >= len(content) or end < 0:
            raise ValueError(f'{GUEST_TARGET}: invalid {name} loader string')
        return content[start:end]
    terminated = next((i for i, (tag, _) in enumerate(tags) if tag == 0), len(tags))
    tags = tags[:terminated]
    needed = {string(value) for tag, value in tags if tag == 1}
    paths = [string(value) for tag, value in tags if tag in (15, 29)]
    if not all(library.encode() in needed for library in loads['libraries']) \
            or not any(loads['runpath'].encode() in p.split(b':') for p in paths):
        raise ValueError(f'{GUEST_TARGET}: incompatible {name} library layout')


def guest_composition(catalog):
    """The composition a validated catalog was built against."""
    return catalog.get('layers', LEGACY_GUEST_LAYERS)


def guest_owner(layers, name):
    for layer in layers:
        for member in layer['members']:
            if member.get('file') == name or ('tree' in member and name.startswith(member['tree'] + '/')):
                return member
    return None


def validate_guest_tools(contents, sources, cohort=None, required=False, layers=None):
    """Validate the guest payload. `layers` is the source declaration at
    production; later doors validate against the catalog's embedded copy."""
    present = {name for name in contents if name.startswith(GUEST_PREFIX + '/')}
    if not present and not required:
        return None
    if GUEST_CATALOG not in contents:
        raise ValueError(f'{GUEST_TARGET}: missing guest catalog')
    try:
        catalog = json.loads(contents[GUEST_CATALOG])
    except (ValueError, UnicodeError) as error:
        raise ValueError(f'{GUEST_TARGET}: malformed guest catalog') from error
    if not isinstance(catalog, dict) or catalog.get('schema_version') != 1 or catalog.get('sources') != sources:
        raise ValueError(f'{GUEST_TARGET}: inconsistent guest catalog sources')
    identity = catalog.get('cohort')
    if not isinstance(identity, str) or not identity or (cohort is not None and identity != cohort):
        raise ValueError(f'{GUEST_TARGET}: inconsistent guest catalog cohort')
    if not isinstance(catalog.get('platforms'), dict) or set(catalog['platforms']) != {GUEST_TARGET}:
        raise ValueError('unsupported guest catalog platform matrix')
    if layers is not None and catalog.get('layers') != layers:
        raise ValueError(f'{GUEST_TARGET}: guest catalog composition differs from the source declaration')
    if 'tools_image' in catalog and not is_tools_image(catalog['tools_image']):
        raise ValueError(f'{GUEST_TARGET}: malformed guest catalog tools image')
    composition = guest_composition(catalog)
    if not isinstance(composition, list) or not composition:
        raise ValueError(f'{GUEST_TARGET}: malformed guest catalog composition')
    for layer in composition:
        try:
            check_guest_layer(layer)
        except (ValueError, TypeError, AttributeError) as error:
            raise ValueError(f'{GUEST_TARGET}: invalid guest catalog composition: {error}') from error
    entry = catalog['platforms'][GUEST_TARGET]
    if not isinstance(entry, dict) or entry.get('root') != GUEST_TREE or not isinstance(entry.get('files'), list) or len(entry['files']) > 16384:
        raise ValueError(f'{GUEST_TARGET}: invalid guest catalog layout')
    declared = set()
    for item in entry['files']:
        if not isinstance(item, dict) or not isinstance(item.get('path'), str):
            raise ValueError(f'{GUEST_TARGET}: malformed guest artifact')
        name = item['path']
        parts = Path(name).parts
        if not parts or name.startswith('/') or '..' in parts or name in declared:
            raise ValueError(f'{GUEST_TARGET}: unsafe or duplicate guest artifact {name}')
        member = guest_owner(composition, name)
        if member is None:
            raise ValueError(f'{GUEST_TARGET}: undeclared guest artifact {name}')
        declared.add(name)
        content = contents.get(f'{GUEST_TREE}/{name}')
        if content is None or len(content) != item.get('size_bytes') or hashlib.sha256(content).hexdigest() != item.get('sha256'):
            raise ValueError(f'{GUEST_TARGET}: missing or invalid guest artifact {name}')
        if 'file' in member and member.get('format') == 'elf':
            try:
                guest_native(content, name, member.get('loads'))
            except (ValueError, struct.error) as error:
                raise ValueError(f'{GUEST_TARGET}: invalid native artifact {name}: {error}') from error
        terminfo = member.get('format') == 'terminfo' or any(
            name == f"{member['tree']}/{required_entry['path']}" and required_entry.get('format') == 'terminfo'
            for required_entry in member.get('requires', []))
        if terminfo and content[:2] not in (b'\x1a\x01', b'\x1e\x02'):
            raise ValueError(f'{GUEST_TARGET}: invalid compiled terminfo {name}')
    for layer in composition:
        for member in layer['members']:
            needed = [member['file']] if 'file' in member else [f"{member['tree']}/{e['path']}" for e in member.get('requires', [])]
            missing = next((name for name in needed if name not in declared), None)
            if missing is not None:
                raise ValueError(f"{GUEST_TARGET}: missing {member['role']} artifact {missing}")
    if present != {GUEST_CATALOG} | {f'{GUEST_TREE}/{name}' for name in declared}:
        raise ValueError(f'{GUEST_TARGET}: incomplete or unindexed guest payload')
    return catalog


def check_guest_members(root, layers):
    """Every member the guest layers declare, present in the built bundle: each
    file (an ELF one meeting its loader contract) and each tree's required
    entries. Names every problem at once, before anything is packaged."""
    root = Path(root)
    problems = []
    for layer in layers:
        check_guest_layer(layer)
        for member in layer['members']:
            if 'file' in member:
                path = root / member['file']
                if not path.is_file():
                    problems.append(f"{member['role']}: {member['file']} is missing")
                elif member.get('format') == 'elf':
                    try:
                        guest_native(path.read_bytes(), member['file'], member.get('loads'))
                    except (ValueError, struct.error) as error:
                        problems.append(f"{member['role']}: {error}")
            else:
                for entry in member.get('requires', []):
                    name = f"{member['tree']}/{entry['path']}"
                    if not (root / name).is_file():
                        problems.append(f"{member['role']}: {name} is missing")
    if problems:
        raise ValidationError(f'{GUEST_TARGET}: the bundle lacks what its guest layers declare:\n  ' + '\n  '.join(problems))


def produce_guest_tools(root, sources, cohort, layers, tools_image=None):
    """Copy every declared member from the built bundle into the guest tree and
    index it, embedding the source declaration the payload was built against and
    the address of the drydock tools image its agent came from, when it has one."""
    import shutil
    root = Path(root)
    destination = root / GUEST_TREE
    if destination.exists():
        raise ValueError('guest payload already exists')
    check_guest_members(root, layers)
    for layer in layers:
        check_guest_layer(layer)
        for member in layer['members']:
            if 'file' in member:
                target = destination / member['file']
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(root / member['file'], target)
            else:
                shutil.copytree(root / member['tree'], destination / member['tree'], symlinks=False)
    files = []
    for path in sorted(destination.rglob('*')):
        if path.is_file():
            content = path.read_bytes()
            files.append({'path': str(path.relative_to(destination)), 'size_bytes': len(content),
                          'sha256': hashlib.sha256(content).hexdigest()})
    catalog = {'schema_version': 1, 'sources': sources, 'cohort': cohort, 'layers': layers,
               'platforms': {GUEST_TARGET: {'root': GUEST_TREE, 'files': files}}}
    if tools_image:
        catalog['tools_image'] = tools_image
    (root / GUEST_CATALOG).write_text(json.dumps(catalog, sort_keys=True, indent=2) + '\n')
    contents = {str(path.relative_to(root)): path.read_bytes() for path in (root / GUEST_PREFIX).rglob('*') if path.is_file()}
    validate_guest_tools(contents, sources, cohort, required=True, layers=layers)


class ValidationError(ValueError):
    pass


# Release archives are written at gzip level 6: level 9 costs about three times
# the CPU for about 3% smaller output on these bundles.
ARCHIVE_GZIP_LEVEL = 6


def gunzip_bounded(data, limit, chunk=64 * 1024 * 1024):
    """Inflate a whole gzip stream in one pass, refusing output beyond `limit`.

    tarfile over an "r:gz" stream inflates again from the start on every
    backwards seek, so callers that read members out of order decompress once
    here and read the tar through BufferFile. The result is a bytearray grown a
    chunk at a time, so the whole tar is never held twice. Concatenated members
    and trailing zero padding are accepted, as gzip.GzipFile accepts them;
    anything else after the stream, or a stream that ends early, is refused.
    """
    output = bytearray()
    pending = data
    members = 0
    while pending:
        inflater = zlib.decompressobj(wbits=31)
        while True:
            try:
                piece = inflater.decompress(pending, min(chunk, limit + 1 - len(output)))
            except zlib.error as error:
                raise ValidationError(f"invalid gzip stream: {error}") from error
            output += piece
            if len(output) > limit:
                raise ValidationError("gzip stream expands beyond the size limit")
            pending = inflater.unconsumed_tail
            if inflater.eof or not (pending or piece):
                break
        if not inflater.eof:
            raise ValidationError("gzip stream is truncated")
        members += 1
        pending = inflater.unused_data.lstrip(b"\0")
    if not members:
        raise ValidationError("gzip stream is empty")
    return output


class BufferFile(io.RawIOBase):
    """A seekable read-only file over a buffer, without copying it as BytesIO does."""

    def __init__(self, buffer):
        super().__init__()
        self._view = memoryview(buffer)
        self._position = 0

    def readable(self):
        return True

    def seekable(self):
        return True

    def readinto(self, target):
        count = min(len(target), max(0, len(self._view) - self._position))
        target[:count] = self._view[self._position:self._position + count]
        self._position += count
        return count

    def seek(self, offset, whence=io.SEEK_SET):
        base = {io.SEEK_SET: 0, io.SEEK_CUR: self._position, io.SEEK_END: len(self._view)}[whence]
        if base + offset < 0:
            raise ValueError("negative seek position")
        self._position = base + offset
        return self._position

    def tell(self):
        return self._position


def require_sources(value):
    if not isinstance(value, dict) or set(value) != set(SOURCE_NAMES):
        raise ValidationError("invalid source set")
    if any(not isinstance(pin, str) or not SHA_PATTERN.fullmatch(pin) for pin in value.values()):
        raise ValidationError("invalid source pin")
    return value


def require_digest(value, description="digest"):
    if not isinstance(value, str) or not DIGEST_PATTERN.fullmatch(value):
        raise ValidationError(f"invalid {description}")
    return value


def require_size(value, description="size", *, allow_zero=False):
    minimum = 0 if allow_zero else 1
    if not isinstance(value, int) or isinstance(value, bool) or value < minimum:
        raise ValidationError(f"invalid {description}")
    return value


def allowed_payload(path, platform=None):
    if path.startswith(GUEST_PREFIX + "/"):
        return True
    # Optional for prior-generation rollback; the producer always ships these.
    if path in {"bin/flotilla-vessel", "bin/drydock-agent"}:
        return platform.startswith("linux-")
    if path in REQUIRED_PAYLOAD or path in CANARY_PAYLOAD or path in PRODUCED_PAYLOAD or path == TYPESCRIPT_HOST_WRAPPER:
        return True
    if is_sibling(path):
        return True
    pure = PurePosixPath(path)
    if path.startswith(TYPESCRIPT_HOST_TREE + "/"):
        return all(part not in ("", ".", "..") for part in path.split("/"))
    library = (len(pure.parts) == 2 and pure.parts[0] == "lib"
               and (pure.suffix == ".dylib" or pure.name.endswith(".so") or ".so." in pure.name))
    if platform == "darwin-aarch64" and library:
        library = pure.suffix == ".dylib"
    codex_home = len(pure.parts) >= 4 and pure.parts[:3] == CODEX_HOME_PREFIX
    # The single chokepoint for the credential-free contract: every consumer of
    # a generation payload (candidate build, promotion, Darwin signing, release
    # verification, install) rejects a `CODEX_HOME` template carrying a
    # credential, not just the builder that assembled it. Every component is
    # checked, not just the leaf: `seed_scratch` copies the template wholesale,
    # so a *directory* named `auth.json` lands in the crew's home as one too.
    if codex_home and CODEX_CREDENTIAL_FILE in pure.parts[len(CODEX_HOME_PREFIX):]:
        return False
    # Optional on consumption for previous-generation health rollback; the
    # producer requires cleat's compiled database before publishing a candidate.
    terminfo = len(pure.parts) >= 3 and pure.parts[:2] == ("share", "terminfo")
    return (library
            or terminfo
            or codex_home
            or (len(pure.parts) >= 4 and pure.parts[:3] == SKILLS_PREFIX))


def validate_skill_bundle(document, sources):
    entries = document.get("sources") if isinstance(document, dict) else None
    if (not isinstance(document, dict) or set(document) != {"schema_version", "sources"}
            or document.get("schema_version") != 5 or not isinstance(entries, list) or not entries):
        raise ValidationError("invalid v5 skill bundle")
    names = set()
    for source in entries:
        if not isinstance(source, dict) or not {"name", "repository", "revision"}.issubset(source) or set(source) - {"name", "repository", "revision", "paths", "credential", "moved_from"}:
            raise ValidationError("invalid skill source")
        name = source.get("name")
        repository = source.get("repository")
        if (not isinstance(name, str) or not name or name in {".", ".."} or any(c in name for c in "/\\\r\n")
                or name in names or not isinstance(repository, str) or not repository
                or source.get("revision") != sources.get(name)):
            raise ValidationError("skill bundle source pins do not match the fleet generation")
        credential = source.get("credential")
        if credential is not None and (not isinstance(credential, str) or not credential or any(c in credential for c in "/\\\r\n")):
            raise ValidationError(f"skill source {name} has invalid credential")
        validate_skill_paths(name, source.get("paths", ["skills"]))
        # Where the source lived before a layout move (#4847): it authorizes only
        # selections frozen there, never a new catalog entry.
        moved_from = source.get("moved_from", [])
        if not isinstance(moved_from, list):
            raise ValidationError(f"skill source {name} has invalid moved_from")
        for former in moved_from:
            if (not isinstance(former, dict) or "repository" not in former or set(former) - {"repository", "paths"}
                    or not isinstance(former["repository"], str) or not former["repository"]):
                raise ValidationError(f"skill source {name} has invalid moved_from")
            validate_skill_paths(name, former.get("paths", ["skills"]))
        names.add(name)
    return entries


def validate_skill_paths(name, paths):
    if (not isinstance(paths, list) or not paths or not all(isinstance(path, str) for path in paths)
            or len(paths) != len(set(paths))):
        raise ValidationError(f"skill source {name} has invalid or duplicate paths")
    for path in paths:
        pure = PurePosixPath(path)
        if (not path or pure.is_absolute() or path.endswith("/") or any(c in path for c in "\\\r\n*?[]")
                or any(part in {"", ".", ".."} for part in path.split("/"))):
            raise ValidationError(f"skill source {name} has invalid path: {path}")


def validate_skill_source_paths(document, catalog_output=None):
    catalog = []
    entries = document.get("sources") if isinstance(document, dict) else None
    pins = {source.get("name"): source.get("revision") for source in entries or [] if isinstance(source, dict)}
    if set(pins) != set(SOURCE_NAMES):
        raise ValidationError("invalid source set")
    entries = validate_skill_bundle(document, pins)
    with tempfile.TemporaryDirectory(prefix="fleet-skill-sources-") as temporary:
        for source in entries:
            name = source["name"]
            revision = source["revision"]
            paths = source.get("paths", ["skills"])
            checkout = Path(temporary) / name
            checkout.mkdir()
            commands = (
                (("git", "-C", str(checkout), "init", "--quiet"), None),
                (("git", "-C", str(checkout), "remote", "add", "origin", source["repository"]), None),
                (("git", "-C", str(checkout), "sparse-checkout", "set", "--no-cone", "--stdin"),
                 "".join(f"/{path}/\n" for path in paths)),
                (("git", "-C", str(checkout), "fetch", "--quiet", "--depth=1", "--filter=blob:none", "--no-tags", "origin", revision), None),
                (("git", "-C", str(checkout), "checkout", "--quiet", "--detach", "FETCH_HEAD"), None),
            )
            skipped = False
            # Non-interactive git everywhere: without this, an unauthenticated
            # fetch of a private source FAILS FAST on Linux but HANGS on macOS
            # (osxkeychain helper / terminal prompt), which stalled the Darwin
            # candidate lane for 70 minutes on 2026-08-26. The skip path below
            # only works if the failure is allowed to surface.
            git_env = dict(os.environ, GIT_TERMINAL_PROMPT="0", GIT_ASKPASS="/usr/bin/false", GCM_INTERACTIVE="never")
            for command, stdin in commands:
                if command[0] == "git":
                    config = ("-c", "credential.helper=")
                    # Catalog production must authenticate private sources with an
                    # explicit one-shot read credential, never an ambient helper.
                    if catalog_output is not None and source.get("credential"):
                        if not os.environ.get("GH_TOKEN") and not os.environ.get("GITHUB_TOKEN_FILE"):
                            raise ValidationError(f"catalog source {name} needs injected read credentials")
                        helper = '!f() { [ "$1" = get ] || exit 0; token="$GH_TOKEN"; if [ -n "$GITHUB_TOKEN_FILE" ]; then IFS= read -r token <"$GITHUB_TOKEN_FILE" || :; fi; [ -n "$token" ] || exit 1; printf "username=x-access-token\\npassword=%s\\n" "$token"; }; f'
                        config += ("-c", f"credential.helper={helper}")
                    command = command[:1] + config + command[1:]
                try:
                    subprocess.run(command, input=stdin, text=True, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=git_env)
                except subprocess.CalledProcessError as error:
                    detail = error.stderr.strip().splitlines()[-1] if error.stderr.strip() else "git command failed"
                    # Ruled 2026-08-26: the candidates job is credential-free, so
                    # sources requiring authentication cannot be verified here.
                    # Skip them LOUDLY by name; credentialed verification belongs
                    # to the rehearsal gate (#1804/#1805). Vessel staging remains
                    # the enforcement point for these sources.
                    if "could not read Username" in detail or "Authentication failed" in detail or "terminal prompts disabled" in detail:
                        print(
                            f"generation validation: SKIPPED unverifiable skill source {name} at {revision}: "
                            f"requires authentication and this job is credential-free ({detail})",
                            file=sys.stderr,
                        )
                        skipped = True
                        break
                    raise ValidationError(f"skill source {name} at pinned revision {revision} could not be fetched: {detail}") from error
            if skipped:
                if catalog_output is not None:
                    raise ValidationError(f"skill catalog requires credentialed verification of {name}")
                continue
            resolved = subprocess.run(("git", "-C", str(checkout), "rev-parse", "FETCH_HEAD"), text=True,
                                      check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout.strip()
            if resolved != revision:
                raise ValidationError(f"skill source {name} fetch did not resolve pinned revision {revision}")
            for declared_path in paths:
                path = checkout / declared_path
                if not path.is_dir():
                    raise ValidationError(f"skill source {name} declared path {declared_path} is missing at pinned revision {revision}")
                if not any(path.rglob("SKILL.md")):
                    raise ValidationError(f"skill source {name} declared path {declared_path} has no SKILL.md at pinned revision {revision}")
                if catalog_output is None:
                    continue
                for skill_file in sorted(path.rglob("SKILL.md")):
                    if not skill_file.resolve().is_relative_to(checkout.resolve()):
                        raise ValidationError(f"skill escapes source checkout: {skill_file}")
                    lines = skill_file.read_text().splitlines()
                    if not lines or lines[0] != "---" or "---" not in lines[1:]:
                        raise ValidationError(f"skill lacks frontmatter: {skill_file}")
                    fields = lines[1:lines[1:].index("---") + 1]
                    names = [line.split(":", 1)[1].split("#", 1)[0].strip().strip("\"'") for line in fields if line.startswith("name:")]
                    if len(names) != 1 or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", names[0]):
                        raise ValidationError(f"invalid skill frontmatter name: {skill_file}")
                    from urllib.parse import urlparse
                    repo = urlparse(source["repository"]).path.strip("/").removesuffix(".git")
                    if "://" not in source["repository"] and ":" in source["repository"]:
                        repo = source["repository"].split(":", 1)[1].strip("/").removesuffix(".git")
                    if len(repo.split("/")) != 2:
                        raise ValidationError(f"skill repository must have owner/repo identity: {source['repository']}")
                    if any(character in str(skill_file.parent.relative_to(checkout)) for character in "\r\n\t"):
                        raise ValidationError(f"unsafe skill catalog path: {skill_file}")
                    entry = {"source": name, "repository": repo, "revision": revision, "name": names[0],
                             "path": str(skill_file.parent.relative_to(checkout))}
                    if entry in catalog:
                        continue
                    catalog.append(entry)
    if catalog_output is not None:
        Path(catalog_output).write_text(json.dumps(catalog, indent=2, sort_keys=True) + "\n")



def is_sibling(path):
    """Whether generation-relative `path` is a sibling binary of `bin/flotilla`."""
    return path not in NOT_SIBLINGS and SIBLING_PATTERN.fullmatch(path) is not None


def sibling_paths(paths):
    return sorted(str(path) for path in paths if is_sibling(str(path)))


# A generation's payload, grouped into the components a host installs and restarts separately.
# Every path belongs to exactly one: the first whose rule matches, else `other`. flotilla's CLI,
# daemon, vessel CLI and siblings are one component, since the siblings must match the CLI's build.
COMPONENT_NAMES = ("flotilla", "tender", "fearnought", "cleat", "drydock-agent", "drydockd", "drydock-host", "skills",
                   "codex-home", "guest-tools", "installer", "other")
INSTALLER_PAYLOAD = {"install.sh", "generation_validation.py"} | CANARY_PAYLOAD


def component_of(path):
    """The component generation-relative `path` belongs to."""
    pure = PurePosixPath(path)
    if path in {"bin/flotilla", "bin/flotillad", "bin/flotilla-vessel"} or is_sibling(path):
        return "flotilla"
    if path == "bin/tender":
        return "tender"
    if path == "bin/fearnought":
        return "fearnought"
    if path == "bin/cleat" or pure.parts[:1] == ("lib",) or pure.parts[:2] == ("share", "terminfo"):
        return "cleat"
    if path == "bin/drydock-agent":
        return "drydock-agent"
    if path == "bin/drydockd":
        return "drydockd"
    if path in {"bin/drydock-host", TYPESCRIPT_HOST_WRAPPER} or path.startswith(TYPESCRIPT_HOST_TREE + "/"):
        return "drydock-host"
    if pure.parts[:3] == SKILLS_PREFIX:
        return "skills"
    if pure.parts[:3] == CODEX_HOME_PREFIX:
        return "codex-home"
    if path.startswith(GUEST_PREFIX + "/"):
        return "guest-tools"
    if path in INSTALLER_PAYLOAD:
        return "installer"
    return "other"


def component_digests(files):
    """Each component's content digest over a release manifest's `files` entries.

    The digest is the sha256 of the component's sorted `path<TAB>sha256<TAB>size` lines, so it
    changes exactly when one of its files is added, removed or changed. A component the release
    does not ship is absent. Any generation's manifest has `files`, so this reads old ones too.
    """
    lines = {}
    for entry in files:
        if not isinstance(entry, dict) or not isinstance(entry.get("path"), str):
            raise ValidationError("release manifest file entries must name a path")
        path = entry["path"]
        lines.setdefault(component_of(path), []).append(f"{path}\t{entry.get('sha256')}\t{entry.get('size_bytes')}\n")
    return {
        name: {"sha256": hashlib.sha256("".join(sorted(lines[name])).encode()).hexdigest(), "files": len(lines[name])}
        for name in COMPONENT_NAMES if name in lines
    }


def release_components(root):
    """A release's component digests, computed from its `manifest.json` (recorded ones must agree)."""
    manifest = json.loads((Path(root) / "manifest.json").read_text())
    computed = component_digests(manifest.get("files") or [])
    recorded = manifest.get("components")
    if recorded is not None and recorded != computed:
        raise ValidationError(f"release {root} records component digests that differ from its files")
    return computed


def component_diff(current, incoming):
    """(changed, unchanged) component names between two releases; a component only one ships is changed."""
    old = release_components(current) if current and (Path(current) / "manifest.json").is_file() else {}
    new = release_components(incoming)
    names = [name for name in COMPONENT_NAMES if name in old or name in new]
    changed = [name for name in names if old.get(name, {}).get("sha256") != new.get(name, {}).get("sha256")]
    return changed, [name for name in names if name not in changed]


def share_unchanged(current, incoming):
    """Replace each file of an unchanged component in the staged `incoming` release with a hard link
    to the same file of the installed `current` one, after checking the current file's bytes still
    match its digest. Prints the components shared; a file that cannot be shared stays a copy."""
    current, incoming = Path(current), Path(incoming)
    _, unchanged = component_diff(current, incoming)
    manifest = json.loads((incoming / "manifest.json").read_text())
    shared = []
    for name in unchanged:
        entries = [entry for entry in manifest["files"] if component_of(entry["path"]) == name]
        linked = 0
        for entry in entries:
            source, target = current / entry["path"], incoming / entry["path"]
            try:
                if (not source.is_file() or source.is_symlink() or source.stat().st_size != entry["size_bytes"]
                        or hashlib.sha256(source.read_bytes()).hexdigest() != entry["sha256"]):
                    continue
                temporary = target.with_name(f".{target.name}.shared")
                if os.stat(source).st_mode & 0o111 != target.stat().st_mode & 0o111:
                    continue
                os.link(source, temporary)
                os.replace(temporary, target)
                linked += 1
            except OSError:
                continue
        if entries and linked == len(entries):
            shared.append(name)
    print(" ".join(shared))


def sibling_allowlist(source):
    """The commands `flotilla` hands to siblings, read from the text of `sibling.rs`."""
    commands = []
    for line in Path(source).read_text().splitlines():
        arm = SIBLING_ARM.fullmatch(line)
        if arm is None:
            continue
        command = arm.group(1)
        if not is_sibling(f"bin/flotilla-{command}") or command in commands:
            raise ValidationError(f"sibling allowlist {source} names an invalid or duplicate command: {command!r}")
        commands.append(command)
    if not commands:
        raise ValidationError(f"sibling allowlist {source} names no sibling")
    return commands


def validate_produced_payload(bundle, siblings=()):
    """Refuse a freshly assembled bundle missing a payload every new generation ships, or whose
    siblings are not exactly the `siblings` (commands) it was built with."""
    expected = {f"bin/flotilla-{command}" for command in siblings}
    for rel in sorted(PRODUCED_PAYLOAD | expected):
        path = Path(bundle) / rel
        if not path.is_file() or not os.access(path, os.X_OK):
            raise ValidationError(f"bundle is missing executable {rel}")
    shipped = set(sibling_paths(path.relative_to(bundle) for path in (Path(bundle) / "bin").iterdir()))
    if shipped != expected:
        raise ValidationError(f"bundle siblings {sorted(shipped)} differ from the allowlist {sorted(expected)}")
    validate_typescript_host(bundle)


def validate_typescript_host_paths(paths):
    """A generation carrying any of the TypeScript host carries all of it."""
    paths = set(paths)
    present = TYPESCRIPT_HOST_WRAPPER in paths or any(path.startswith(TYPESCRIPT_HOST_TREE + "/") for path in paths)
    if present and not ({TYPESCRIPT_HOST_WRAPPER} | TYPESCRIPT_HOST_ENTRIES).issubset(paths):
        raise ValidationError("incomplete drydock TypeScript host payload")


def validate_typescript_host(bundle):
    """Refuse a freshly assembled bundle whose TypeScript host cannot run."""
    bundle = Path(bundle)
    wrapper = bundle / TYPESCRIPT_HOST_WRAPPER
    if not wrapper.is_file() or not os.access(wrapper, os.X_OK):
        raise ValidationError(f"bundle is missing executable {TYPESCRIPT_HOST_WRAPPER}")
    tree = bundle / TYPESCRIPT_HOST_TREE
    for rel in sorted(TYPESCRIPT_HOST_ENTRIES):
        if not (bundle / rel).is_file():
            raise ValidationError(f"bundle is missing {rel}")
    if not (tree / "node_modules").is_dir():
        raise ValidationError("drydock TypeScript host has no installed production dependencies")
    for path in tree.rglob("*"):
        if path.is_symlink():
            raise ValidationError(f"drydock TypeScript host entry is a symlink: {path.relative_to(bundle)}")
        # The tree is pure JS: Darwin signing covers no native code inside it.
        if path.suffix == ".node":
            raise ValidationError(f"drydock TypeScript host carries native code: {path.relative_to(bundle)}")


def validate_codex_home_template(root):
    """Gate the assembled `CODEX_HOME` template before it becomes payload.

    `CodexMaterialAdapter::seed_scratch` copies this directory into every
    crew's writable `CODEX_HOME`, so a credential at any depth (file *or*
    directory named `auth.json`), a symlink escaping the generation, or a
    special file here would reach every crew on the fleet.
    """
    root = Path(root)
    if not root.is_dir() or root.is_symlink():
        raise ValidationError("codex home template is missing or is not a directory")
    if not (root / CODEX_HOME_CONFIG_FILE).is_file():
        raise ValidationError(f"codex home template has no {CODEX_HOME_CONFIG_FILE}")
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root)
        if path.is_symlink():
            raise ValidationError(f"codex home template entry is a symlink: {relative}")
        if not path.is_file() and not path.is_dir():
            raise ValidationError(f"codex home template entry is not a regular file or directory: {relative}")
        # Directories are checked too, so an empty one named `auth.json` — which
        # contributes no payload file of its own — cannot slip past the walk.
        if not allowed_payload(str(PurePosixPath(*CODEX_HOME_PREFIX, *relative.parts))):
            raise ValidationError(f"codex home template must be credential-free, but carries {relative}")


def validate_component(document):
    """Read a component manifest; builders must measure provides from payload.

    Identity is (component, source_sha, platform, recipe_sha256). The recipe
    hashes canonical build inputs including toolchain pins and build features;
    archive_sha256 identifies the installed bytes, not a build cache.
    """
    fields = {"schema_version", "kind", "component", "source_sha", "platform",
              "recipe_sha256", "archive_sha256", "provides", "requires"}
    if (not isinstance(document, dict) or not fields.issubset(document)
            or set(document) - fields - {"version"}
            or type(document.get("schema_version")) is not int or document["schema_version"] != 1
            or document.get("kind") != "fleet-component"):
        raise ValidationError("invalid component manifest")
    name = document["component"]
    if not isinstance(name, str) or not COMPONENT_PATTERN.fullmatch(name):
        raise ValidationError("invalid component name")
    sha = document["source_sha"]
    if not isinstance(sha, str) or not SHA_PATTERN.fullmatch(sha):
        raise ValidationError(f"invalid {name} source pin")
    if document["platform"] not in (*PLATFORMS, INDEPENDENT_PLATFORM):
        raise ValidationError(f"invalid {name} platform")
    require_digest(document["recipe_sha256"], f"{name} recipe hash")
    require_digest(document["archive_sha256"], f"{name} archive digest")
    if "version" in document and (not isinstance(document["version"], str) or not document["version"].strip()):
        raise ValidationError(f"invalid {name} version label")
    for field, pattern in (("provides", FACT_PATTERN), ("requires", REQUIREMENT_PATTERN)):
        values = document[field]
        if (not isinstance(values, list) or any(not isinstance(value, str) or not pattern.fullmatch(value) for value in values)
                or len(values) != len(set(values))):
            raise ValidationError(f"invalid or duplicate {name} {field}")
    keys = set()
    for fact in document["provides"]:
        key = FACT_PATTERN.fullmatch(fact).group(1)
        if not key.startswith(name + ":") or key in keys:
            raise ValidationError(f"foreign or conflicting {name} provides: {fact}")
        keys.add(key)
    return document


def validate_composition(components, platform):
    """Refuse missing facts in one platform's validated effective pin set.

    Callers must run validate_component on every pin and refuse duplicate
    component names. Ownership checks then make fact-key collisions impossible: no other
    component can provide facts in a pin's namespace.
    """
    facts = {}
    for component in components:
        for fact in component["provides"]:
            match = FACT_PATTERN.fullmatch(fact)
            facts[match.group(1)] = match.group(2)
    for component in components:
        for requirement in component["requires"]:
            key, operator, number = REQUIREMENT_PATTERN.fullmatch(requirement).groups()
            met = key in facts
            if operator is not None:
                measured = facts.get(key)
                met = measured is not None and (int(measured) >= int(number) if operator == ">=" else int(measured) == int(number))
            if not met:
                raise ValidationError(f"{platform}: {component['component']} requires {requirement}, not provided by pinned components")


def validate_generation_v2(document, generation, platform=None, require_installable=False):
    fields = {"schema_version", "kind", "generation", "peer_protocol_version", "signing", "platforms", "platform_independent"}
    if set(document) != fields:
        raise ValidationError("invalid v2 generation fields")
    if document["signing"] != {"scheme": "cms-detached", "signature": "generation.json.cms"}:
        raise ValidationError("invalid v2 generation signing contract")
    version = document["peer_protocol_version"]
    require_size(version, "peer_protocol_version")
    platforms = document["platforms"]
    if not isinstance(platforms, dict) or not platforms or not set(platforms).issubset(PLATFORMS):
        raise ValidationError("invalid v2 platform set")
    shared = document["platform_independent"]
    if not isinstance(shared, list):
        raise ValidationError("invalid platform-independent pin list")

    def pins(values, expected_platform):
        if not isinstance(values, list):
            raise ValidationError(f"invalid {expected_platform} pin list")
        names = set()
        for value in values:
            component = validate_component(value)
            if component["platform"] != expected_platform:
                raise ValidationError(f"component {component['component']} platform does not match {expected_platform}")
            if component["component"] in names:
                raise ValidationError(f"duplicate {expected_platform} component: {component['component']}")
            names.add(component["component"])
        return names

    shared_names = pins(shared, INDEPENDENT_PLATFORM)
    sources = {}
    for target, entry in platforms.items():
        if (not isinstance(entry, dict) or set(entry) != {"state", "components"}
                or not isinstance(entry["state"], str) or entry["state"] not in {"candidate", "installable-internal"}):
            raise ValidationError(f"invalid {target} composition")
        names = pins(entry["components"], target)
        if names & shared_names:
            raise ValidationError(f"platform-independent component repeated in {target}")
        effective = entry["components"] + shared
        if not {"flotilla", "cleat"}.issubset(names) or "skills" not in shared_names:
            raise ValidationError(f"{target} missing required fleet components")
        for component in effective:
            name, sha = component["component"], component["source_sha"]
            if name in sources and sources[name] != sha:
                raise ValidationError(f"component {name} source pins differ across platforms")
            sources[name] = sha
        validate_composition(effective, target)
        flotilla = next(component for component in effective if component["component"] == "flotilla")
        if f"flotilla:protocol={version}" not in flotilla["provides"]:
            raise ValidationError(f"{target} peer protocol differs from measured flotilla protocol")
        if require_installable and (platform is None or platform == target) and entry["state"] != "installable-internal":
            raise ValidationError(f"generation artifact for {target} is not installable")
    identity = GENERATION_PATTERN.fullmatch(generation)
    if sources["flotilla"][:12] != identity.group(2) or sources["cleat"][:12] != identity.group(3):
        raise ValidationError("generation identity does not match component pins")
    if platform is None:
        return sources, version
    if platform not in platforms:
        raise ValidationError(f"generation has no {platform} composition")
    return sources, version, platforms[platform]


def verify_generation_signature(manifest, signature, trusted_certificate):
    """Verify exact manifest bytes with a caller-pinned CMS signer certificate.

    Structural validation does not establish authenticity. Never trust a
    certificate shipped by the candidate. Ignore embedded signer certificates
    and use only the provisioning-owned exact leaf-certificate pin supplied by
    the caller, not a CA certificate or a chain trust store. -noverify disables
    chain, validity-period and purpose checks; revocation is not checked either.
    Expired certificates remain usable for rollback while explicitly provisioned.
    Withdrawing a signer requires removing its pin from provisioning.
    """
    try:
        result = subprocess.run(
            ["openssl", "cms", "-verify", "-binary", "-inform", "DER", "-in", str(signature),
             "-content", str(manifest), "-nointern", "-certfile", str(trusted_certificate),
             "-noverify", "-out", os.devnull], capture_output=True, text=True)
    except FileNotFoundError as error:
        raise ValidationError("OpenSSL CMS verifier is unavailable") from error
    if result.returncode != 0:
        raise ValidationError("generation signature does not verify against the trusted certificate")


def validate_generation(document, generation, platform=None, trusted_team="973L4GV58R", require_installable=False):
    identity = GENERATION_PATTERN.fullmatch(generation) if isinstance(generation, str) else None
    if identity is None:
        raise ValidationError("invalid generation id")
    if (not isinstance(document, dict) or type(document.get("schema_version")) is not int
            or document.get("schema_version") not in {1, 2}
            or document.get("kind") != "internal-promoted-fleet-generation"):
        raise ValidationError("unsupported generation manifest")
    if document.get("generation") != generation:
        raise ValidationError("generation manifest identity mismatch")
    if document["schema_version"] == 2:
        return validate_generation_v2(document, generation, platform, require_installable)
    # Remove v1 decoding one fleet roll after the dual-published transition.
    sources = require_sources(document.get("sources"))
    if sources["flotilla"][:12] != identity.group(2) or sources["cleat"][:12] != identity.group(3):
        raise ValidationError("generation identity does not match source pins")
    version = document.get("peer_protocol_version")
    if not isinstance(version, int) or isinstance(version, bool) or version < 1:
        raise ValidationError("invalid peer_protocol_version")
    platforms = document.get("platforms")
    if not isinstance(platforms, dict) or not set(platforms).issubset(PLATFORMS):
        raise ValidationError("invalid platform set")
    if platform is None:
        return sources, version
    entry = platforms.get(platform)
    if not isinstance(entry, dict):
        raise ValidationError(f"generation has no {platform} artifact")
    if require_installable and entry.get("state") != "installable-internal":
        raise ValidationError(f"generation artifact for {platform} is not installable")
    expected_artifact = "fleet-signed-darwin-aarch64.tar.gz" if platform == "darwin-aarch64" else "fleet-candidate-linux-x86_64-gnu2.36.tar.gz"
    if entry.get("artifact") != expected_artifact:
        raise ValidationError("invalid artifact name")
    require_digest(entry.get("sha256"), "artifact digest")
    require_size(entry.get("size_bytes"), "artifact size")
    if platform == "linux-x86_64-gnu2.36" and entry.get("signed") is not False:
        raise ValidationError("Linux artifact has an unexpected signing state")
    if platform == "darwin-aarch64" and require_installable:
        if entry.get("signed") is not True:
            raise ValidationError("Darwin artifact is not centrally signed")
        source_generation = document.get("source_generation", "")
        source_identity = GENERATION_PATTERN.fullmatch(source_generation)
        if (source_identity is None or sources["flotilla"][:12] != source_identity.group(2)
                or sources["cleat"][:12] != source_identity.group(3)):
            raise ValidationError("Darwin source generation does not match source pins")
        if entry.get("source_artifact") != "fleet-candidate-darwin-aarch64.tar.gz":
            raise ValidationError("invalid Darwin source artifact")
        require_digest(entry.get("source_artifact_sha256"), "Darwin source artifact digest")
        central = document.get("central_signing")
        expected = {
            "derivative_package": "lab-signing/flotilla-fleet-darwin-signed",
            "derivative_version": source_generation,
            "attestation": "darwin-signing-attestation.json",
            "cms": "darwin-signing-attestation.cms",
            "certificate": "darwin-signing-certificate.pem",
        }
        if not isinstance(central, dict) or any(central.get(key) != value for key, value in expected.items()):
            raise ValidationError("invalid central-signing linkage")
        for field in ("attestation_sha256", "cms_sha256", "certificate_sha256"):
            require_digest(central.get(field), field)
        signing = central.get("signing")
        if not isinstance(signing, dict) or signing.get("team_id") != trusted_team:
            raise ValidationError(f"Darwin generation is not signed by trusted Apple team {trusted_team}")
        if (not isinstance(signing.get("identity"), str) or not signing["identity"]
                or signing.get("options") != ["runtime", "timestamp=none"]):
            raise ValidationError("invalid Darwin signing identity")
        require_digest(signing.get("certificate_sha256"), "signing certificate digest")
        require_digest(signing.get("entitlements_sha256"), "signing entitlements digest")
        if central["certificate_sha256"] != signing["certificate_sha256"] or entry.get("signing") != signing:
            raise ValidationError("Darwin signing metadata is invalid or inconsistent")
    return sources, version, entry


def validate_release(root, outer, platform):
    if outer.get("schema_version") == 2:
        raise ValidationError("v2 component installation requires the component installer; cannot verify as a v1 bundle")
    root = Path(root)
    manifest_path = root / "manifest.json"
    manifest = json.loads(manifest_path.read_text())
    sources, version, entry = validate_generation(outer, outer.get("generation", ""), platform, require_installable=True)
    kind = "signed-fleet-derivative" if platform == "darwin-aarch64" else "unsigned-fleet-candidate"
    if manifest.get("schema_version") != 1 or manifest.get("kind") != kind or manifest.get("platform") != platform:
        raise ValidationError("release manifest platform or schema mismatch")
    if manifest.get("sources") != sources or manifest.get("peer_protocol_version") != version:
        raise ValidationError("release and generation metadata differ")
    if platform == "darwin-aarch64":
        if (manifest.get("signed") is not True
                or manifest.get("source_generation") != outer.get("source_generation")
                or manifest.get("source_artifact_sha256") != entry.get("source_artifact_sha256")
                or manifest.get("signing") != outer.get("central_signing", {}).get("signing")):
            raise ValidationError("signed Darwin derivative does not match its generation")
    elif manifest.get("signed") is not False:
        raise ValidationError("Linux candidate has an unexpected signing state")
    entries = manifest.get("files")
    if not isinstance(entries, list) or not entries:
        raise ValidationError("release manifest has no files")
    expected = set()
    for item in entries:
        rel = item.get("path") if isinstance(item, dict) else None
        pure = PurePosixPath(rel) if isinstance(rel, str) else None
        if pure is None or pure.is_absolute() or ".." in pure.parts or not pure.parts or rel in expected or not allowed_payload(rel, platform):
            raise ValidationError("release manifest contains an unsafe, duplicate, or unexpected path")
        require_digest(item.get("sha256"), f"digest for {rel}")
        require_size(item.get("size_bytes"), f"size for {rel}", allow_zero=True)
        path = root / rel
        if not path.is_file() or path.stat().st_size != item["size_bytes"] or hashlib.sha256(path.read_bytes()).hexdigest() != item["sha256"]:
            raise ValidationError(f"release file mismatch: {rel}")
        expected.add(rel)
    actual = {str(path.relative_to(root)) for path in root.rglob("*") if path.is_file() and path not in {manifest_path, root / ".generation.json"}}
    if actual != expected or not REQUIRED_PAYLOAD.issubset(expected):
        raise ValidationError("release files do not match the manifest or required payload")
    if GUEST_CATALOG in expected and (not isinstance(outer.get("source_run"), dict)
            or str(outer["source_run"].get("api_run_id")) != manifest.get("guest_tools_cohort")):
        raise ValidationError("linux/amd64: guest cohort differs from installed generation")
    try:
        validate_guest_tools({rel: (root / rel).read_bytes() for rel in expected if rel.startswith(GUEST_PREFIX + "/")},
                             sources, str(outer.get("source_run", {}).get("api_run_id")) if outer.get("source_run") else None,
                             required=manifest.get("guest_tools_cohort") is not None)
    except ValueError as error:
        raise ValidationError(str(error)) from error
    validate_skill_bundle(json.loads((root / "share/flotilla/skills/.flotilla-sources.json").read_text()), sources)
    release_components(root)
    # Present only from the generation that introduced it onward; a rollback
    # target predating it is still a valid release. See REQUIRED_PAYLOAD.
    codex_home = root.joinpath(*CODEX_HOME_PREFIX)
    if codex_home.exists():
        validate_codex_home_template(codex_home)
    binaries = {"bin/flotilla", "bin/flotillad", "bin/cleat"} | (expected & ({"bin/flotilla-vessel", "bin/drydock-agent"} | PRODUCED_PAYLOAD))
    binaries |= set(sibling_paths(expected))
    validate_typescript_host_paths(expected)
    if TYPESCRIPT_HOST_WRAPPER in expected:
        binaries = binaries | {TYPESCRIPT_HOST_WRAPPER}
    for rel in binaries:
        if not os.access(root / rel, os.X_OK):
            raise ValidationError(f"release binary is not executable: {rel}")
    return manifest, entry


def require_payload_file(root, relative):
    """The release's own copy of `relative` is the one its manifest.json declares.

    The installed installer checks the incoming validator this way before it runs
    it (#4862): the archive digest already pins these bytes, so this only refuses
    a bundle whose manifest and payload disagree. It reads nothing but the
    manifest's `files` entries, a shape every generation keeps.
    """
    root = Path(root)
    manifest = json.loads((root / "manifest.json").read_text())
    entries = manifest.get("files") if isinstance(manifest, dict) else None
    entry = next((item for item in entries or [] if isinstance(item, dict) and item.get("path") == relative), None)
    if entry is None:
        raise ValidationError(f"release manifest does not declare {relative}")
    path = root / relative
    if (path.is_symlink() or not path.is_file() or path.stat().st_size != entry.get("size_bytes")
            or hashlib.sha256(path.read_bytes()).hexdigest() != entry.get("sha256")):
        raise ValidationError(f"release file mismatch: {relative}")


# The release tools (README.md, "Provisioning the release hosts"). A candidate
# records their digests at its orchestration commit (`release_tools` in its
# manifest.json). `lab-release-bootstrap` runs each tool from that commit and
# copies itself beside it; a tool refuses a candidate whose record its own
# bytes, this module, or the installed tools beside it do not match, before it
# publishes or signs anything (#4862).
RELEASE_TOOLS = ("generation_validation.py", "lab-fleet-promote", "lab-fleet-promote-follow",
                 "lab-fleet-finalize-darwin", "lab-darwin-sign", "lab-release-bootstrap", "lab-fleet-publish")


def release_tool_digests(directory):
    directory = Path(directory)
    return {name: hashlib.sha256((directory / name).read_bytes()).hexdigest() for name in RELEASE_TOOLS}


def stale_release_tools(manifest, installed):
    """Each installed release tool whose bytes differ from the candidate's record.

    `installed` maps a tool name to `(path, required)`. A candidate built before
    the record existed (no `release_tools`) is not checked. A missing tool is
    stale only when `required`; the others are checked where the host has them.
    """
    recorded = manifest.get("release_tools") if isinstance(manifest, dict) else None
    if recorded is None:
        return []
    if not isinstance(recorded, dict):
        raise ValidationError("candidate release_tools must be an object")
    stale = []
    for name, (path, required) in installed.items():
        want = recorded.get(name)
        if not isinstance(want, str) or not DIGEST_PATTERN.fullmatch(want):
            raise ValidationError(f"candidate release_tools has no digest for {name}")
        path = Path(path)
        if not path.is_file():
            if required:
                stale.append(f"{path}: missing, candidate sha256={want}")
            continue
        got = hashlib.sha256(path.read_bytes()).hexdigest()
        if got != want:
            stale.append(f"{path}: installed sha256={got}, candidate sha256={want}")
    return stale


def require_current_release_tools(manifest, tool, running, others=(), commit=None):
    """Refuse when the running tool (`tool`, at `running`), this module, or the
    `others` installed beside the tool differ from the tools the candidate was
    built with (#4862)."""
    running = Path(running).resolve()
    installed = {tool: (running, True), "generation_validation.py": (Path(__file__).resolve(), True)}
    installed.update({name: (running.parent / name, False) for name in others})
    stale = stale_release_tools(manifest, installed)
    if stale:
        source = f"flotilla {commit}" if commit else "the candidate's flotilla commit"
        raise ValidationError(
            "stale release tools; reinstall them from flotilla/ci/fleet-candidates at "
            f"{source} before this candidate rolls:\n  " + "\n  ".join(stale))


def validate_fixture(path):
    fixture = json.loads(Path(path).read_text())
    document = fixture["manifest"]
    sources, _ = validate_generation(document, fixture["generation"])
    if document["schema_version"] == 2:
        # V2 fixtures exercise the pin list, not a monolithic bundle payload.
        # Component archive verification belongs to the component installer.
        return
    payload = fixture.get("payload", sorted(REQUIRED_PAYLOAD))
    if not REQUIRED_PAYLOAD.issubset(payload) or any(not allowed_payload(item) for item in payload):
        raise ValidationError("unexpected or missing payload")
    validate_typescript_host_paths(payload)
    validate_skill_bundle(fixture["skill_bundle"], sources)


def manifest_value(manifest, expression):
    value = json.loads(Path(manifest).read_text())
    for part in expression.split("."):
        value = value[part]
    print(value)


def platform_value(manifest, platform, field):
    print(json.loads(Path(manifest).read_text())["platforms"][platform][field])


def sha256_file(path):
    digest = hashlib.sha256()
    with open(path, "rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    print(digest.hexdigest())


def file_size(path):
    print(os.path.getsize(path))


class CheckedArchiveMember:
    """A validated TarInfo view with optional deferred directory alias."""

    def __init__(self, member, directory_target=None):
        self.member = member
        self.bundle_directory_target = directory_target

    def __getattr__(self, name):
        return getattr(self.member, name)


def checked_archive_members(bundle, expected_root):
    """Validate the whole archive before reading payloads or writing files.

    Resolve links in the archive namespace, never against the host filesystem.
    Return regular-file/directory views of links, preserving their archive names
    but reading the resolved bytes. Manifests describe those bytes, not link
    metadata; materialization also avoids extraction-order and symlink races.
    """
    members = {}
    for member in bundle.getmembers():
        path = PurePosixPath(member.name)
        name = str(path)
        if (path.is_absolute() or ".." in path.parts or not path.parts
                or path.parts[0] != expected_root or name in members):
            raise ValidationError(f"unsafe or duplicate archive path: {member.name}")
        if not (member.isfile() or member.isdir() or member.issym() or member.islnk()):
            raise ValidationError(f"unsupported archive entry: {member.name}")
        members[name] = member
    if not members:
        raise ValidationError("archive has no bundle directory")

    directories = set()
    for name in members:
        directories.update(str(parent) for parent in PurePosixPath(name).parents)

    def resolve(parts, active):
        if len(active) > 128:
            raise ValidationError("archive link chain is too deep")
        current = []
        pending = list(parts)
        while pending:
            part = pending.pop(0)
            if part == ".":
                continue
            if part == "..":
                if len(current) <= 1:
                    raise ValidationError("archive link escapes the bundle")
                current.pop()
                continue
            current.append(part)
            name = "/".join(current)
            member = members.get(name)
            if member and (member.issym() or member.islnk()):
                if name in active:
                    raise ValidationError(f"archive link cycle: {name}")
                target = PurePosixPath(member.linkname)
                if target.is_absolute() or not member.linkname:
                    raise ValidationError(f"absolute or empty archive link: {name}")
                # Tar hard links are archive-root-relative; symlinks are relative
                # to their containing directory. Resolve before consuming '..'.
                base = current[:-1] if member.issym() else []
                resolved = resolve(base + list(target.parts), active | {name})
                current = list(PurePosixPath(resolved).parts)
            elif member and not member.isdir() and pending:
                raise ValidationError(f"archive path descends through a file: {name}")
            if current and current[0] != expected_root:
                raise ValidationError("archive link escapes the bundle")
        name = "/".join(current)
        if name not in members:
            # Implicit directories are permitted, but dangling links are not.
            if name not in directories:
                raise ValidationError(f"archive link target is missing: {name}")
        return name

    checked = []
    for name, member in members.items():
        resolved = resolve(PurePosixPath(name).parts, set())
        target = members.get(resolved)
        if target is None and member.isfile():
            raise ValidationError(f"archive file resolves to an implicit directory: {name}")
        view = copy.copy(target or member)
        view.name = name
        if target is None:
            view.type = tarfile.DIRTYPE
            view.size = 0
        directory_target = resolved if resolved != name and view.isdir() else None
        checked.append(CheckedArchiveMember(view, directory_target))
    return checked


def materialize_directory_links(members, destination, archive_root):
    """Install directory aliases only after all regular-file writes finish."""
    destination = Path(destination)
    for member in members:
        resolved = getattr(member, "bundle_directory_target", None)
        if resolved is None:
            continue
        relative = PurePosixPath(member.name).relative_to(archive_root)
        target = PurePosixPath(resolved).relative_to(archive_root)
        path = destination.joinpath(*relative.parts)
        if path.exists():
            # Explicit children have already been materialized under this name.
            continue
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(os.path.relpath(destination.joinpath(*target.parts), path.parent))


def extract_archive(archive, destination, platform):
    archive = Path(archive)
    destination = Path(destination)
    expected_root = "fleet-signed-darwin-aarch64" if platform == "darwin-aarch64" else f"fleet-candidate-{platform}"
    with tarfile.open(archive, "r:gz") as bundle:
        members = checked_archive_members(bundle, expected_root)
        for member in members:
            target = destination.joinpath(*PurePosixPath(member.name).parts)
            if getattr(member, "bundle_directory_target", None):
                continue
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                target.chmod(member.mode & 0o777)
                continue
            target.parent.mkdir(parents=True, exist_ok=True)
            source = bundle.extractfile(member)
            if source is None:
                raise ValidationError(f"archive entry cannot be read: {member.name}")
            with source, target.open("wb") as output:
                shutil.copyfileobj(source, output)
            target.chmod(member.mode & 0o777)
    materialize_directory_links(members, destination / expected_root, expected_root)
    shutil.move(str(destination / expected_root), str(destination / "release"))


def validate_entitlements(path, relative):
    content = Path(path).read_bytes()
    try:
        entitlements = plistlib.loads(content) if content.strip() else {}
    except (plistlib.InvalidFileException, ExpatError) as error:
        raise ValidationError(f"signed Darwin payload has unreadable entitlements: {relative}: {error}") from error
    if entitlements != {}:
        raise ValidationError(f"signed Darwin payload has unexpected entitlements: {relative}")


def protocol_version(path):
    try:
        print(json.loads(Path(path).read_text()).get("peer_protocol_version", ""))
    except (OSError, ValueError):
        pass


# Bootstrap/recovery glue intentionally stays outside the generation CLI:
# first install has no selected CLI, rollback targets can predate new commands,
# and recovery must not require the candidate's health gate to have passed.
# Keep these commands in the existing synced validator file so neither local
# bootstrap nor the SSH canary needs another payload/deployment boundary.
def release_install_lock(path, owner):
    """Release only the bootstrap lock owned by this invocation (or stale owner)."""
    try:
        if os.path.islink(path) and os.readlink(path) == owner:
            os.unlink(path)
    except FileNotFoundError:
        pass


def lock_install_window(fd):
    """Take the config's install-window flock on an fd the installer keeps open."""
    import fcntl  # macOS bootstrap only; keep Windows validator imports usable.
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        raise ValidationError("another fleet-install or its health watchdog holds the daemon install window")


def install_window_owner(marker):
    """Return the fleet root recorded in a marker, or "" for a marker that predates it.

    The marker is single-line key=value text, so a fleet root cannot contain a newline.
    """
    for line in Path(marker).read_text().splitlines():
        if line.startswith("fleet_root="):
            return line[len("fleet_root="):]
    return ""


def begin_daemon_install(socket, marker, fleet_root):
    """Serialize marker publication with clients admitted to the spawn path."""
    import fcntl  # macOS bootstrap only; keep Windows validator imports usable.
    Path(marker).parent.mkdir(parents=True, exist_ok=True)
    deadline = time.monotonic() + 15
    with open(socket + ".lock", "a") as lock:
        while True:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise ValidationError("daemon spawn lock did not settle within 15s")
                time.sleep(0.05)
        Path(marker).write_text(f"fleet_root={fleet_root}\n")


def stop_daemon_for_install(cli, socket, config_dir, state_dir, timeout=30):
    """Retry startup/transport failures; bound both attempts and CLI execution."""
    deadline = time.monotonic() + timeout
    command = [cli, "--socket", socket, "--config-dir", config_dir,
               "--state-dir", state_dir, "daemon", "stop"]
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValidationError("daemon stop deadline expired after 30s")
        try:
            subprocess.run(command, timeout=remaining, check=False)
        except subprocess.TimeoutExpired:
            pass
        # A successful CLI with a missing socket can predate startup awareness.
        # Process absence, rather than CLI exit status, confirms that stop won.
        # Preserve preflight's user-wide quiescence requirement: another dev
        # daemon may still have this generation's executable/libraries mapped.
        # A daemon on another socket therefore causes a bounded refusal too.
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValidationError("daemon stop deadline expired after 30s")
        try:
            absent = subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "flotillad"],
                                    timeout=remaining, check=False, stdout=subprocess.DEVNULL).returncode == 1
        except subprocess.TimeoutExpired:
            absent = False
        if absent:
            print("fleet-install: daemon is no longer running; continuing installation")
            return
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValidationError("daemon stop deadline expired after 30s")
        time.sleep(min(0.25, remaining))


def bootstrap_nonce():
    print(secrets.token_hex(8))


def file_mode(path):
    print(format(stat.S_IMODE(os.stat(path).st_mode), "o"))


def real_path(path):
    print(os.path.realpath(path))


def replace_link(source, destination):
    """Atomically replace the selection link without following its directory target."""
    os.replace(source, destination)


def systemd_path(path, home):
    if "\n" in path or "\r" in path:
        raise ValidationError("systemd path contains a line break")
    if path == home:
        print("%h")
    elif path.startswith(home + os.sep):
        relative = path[len(home) + 1 :].replace("\\", "\\\\").replace('"', '\\"').replace("%", "%%")
        print(f"%h/{relative}")
    else:
        print(path.replace("\\", "\\\\").replace('"', '\\"').replace("%", "%%"))


def write_launchd_agent(destination, label, daemon, path, skills, codex_home, config_dir, state_dir, socket, stderr_path, stdout_path):
    content = {
        "Label": label,
        "ProgramArguments": [
            daemon,
            "--timeout",
            "0",
            "--config-dir",
            config_dir,
            "--state-dir",
            state_dir,
            "--socket",
            socket,
        ],
        "EnvironmentVariables": {"PATH": path, "FLOTILLA_SKILLS_DIR": skills, "FLOTILLA_CODEX_HOME_TEMPLATE": codex_home},
        "StandardErrorPath": stderr_path,
        "StandardOutPath": stdout_path,
        "RunAtLoad": True,
        "KeepAlive": True,
    }
    with open(destination, "wb") as output:
        plistlib.dump(content, output, sort_keys=False)


def write_launchd_tender_agent(destination, label, tender, path, stderr_path, stdout_path):
    content = {
        "Label": label,
        "ProgramArguments": [tender, "serve"],
        "EnvironmentVariables": {"PATH": path},
        "StandardErrorPath": stderr_path,
        "StandardOutPath": stdout_path,
        "RunAtLoad": True,
        "KeepAlive": True,
    }
    with open(destination, "wb") as output:
        plistlib.dump(content, output, sort_keys=False)


# A release channel names, per platform, one generation and the sha256 of its generation.json.
# The file is one of the two contracts kept stable across installer generations (with the
# `__activate` handoff): change its shape only with a new schema number.
CHANNEL_SCHEMA = 1
CHANNEL_NAME_PATTERN = re.compile(r"^[a-z0-9][a-z0-9-]{0,63}$")
CHANNEL_PLATFORMS = {"linux-x86_64-gnu2.36": "linux-x86_64", "darwin-aarch64": "darwin-aarch64"}
FOLLOW_DEFAULTS = {
    "ntfy_url": "https://ntfy.lab.flotilla.work",
    "ntfy_token_file": "~/.config/flotilla/fleet-ntfy-token",
    "channels_topic": "fleet-channels",
    "status_topic": "fleet-status",
    "candidates_topic": "fleet-candidates",
    "channel_token_file": "~/.config/flotilla/fleet-channel-token",
    "channel_repository": "lab/fleet-channels",
    "channel_ref": "main",
    "hold_file": "~/.config/flotilla/fleet-follow.hold",
    # A local directory the channel and its generations are read from instead of Forgejo and ntfy:
    # `channels/<channel>.json` and `packages/<generation>/` laid out as `--from` reads them. Empty
    # (the default) reads Forgejo. A staging lane's publisher writes it (scripts/staging-lane).
    "source_dir": "",
    # An HTTPS release store laid out as `source_dir` is (the flotilla.work relay's `/i/<install>`),
    # read with the install's consumer token, whose relay stream wakes the follower. Empty (the
    # default) reads Forgejo; set at most one of `source_dir` and `source_url`.
    "source_url": "",
    "source_token_file": "~/.config/flotilla/fleet-relay-token",
    # An executable run after each healthy install the follower makes, with FLEET_GENERATION,
    # FLEET_CHANNEL and FLEET_SEQUENCE set; its exit status is posted with the result. Empty runs none.
    "after_install": "",
}
# ntfy sends a keepalive every 45 seconds by default: a stream silent for longer has dropped.
NTFY_SILENCE_SECONDS = 150
NTFY_ID_PATTERN = re.compile(r"^[A-Za-z0-9_-]{1,64}$")


class _RefuseRedirect(urllib.request.HTTPRedirectHandler):
    # A credential is never forwarded through a redirect.
    def redirect_request(self, request, fp, code, msg, headers, newurl):
        raise urllib.error.HTTPError(request.full_url, code, f"refused redirect to {newurl}", headers, fp)


def http_open(request, timeout):
    return urllib.request.build_opener(_RefuseRedirect).open(request, timeout=timeout)


# What `/opt/drydock/drydock-agent` is called in the tools image's layer.
TOOLS_IMAGE_AGENT = "opt/drydock/drydock-agent"
TOOLS_IMAGE_PLATFORMS = ("linux/amd64", "linux/arm64")
# The bound `gunzip_bounded` asks for.
MAX_TOOLS_LAYER_BYTES = 256 * 1024 * 1024
MANIFEST_TYPES = ", ".join((
    "application/vnd.oci.image.index.v1+json", "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json", "application/vnd.docker.distribution.manifest.v2+json"))


class _DropTokenOnRedirect(urllib.request.HTTPRedirectHandler):
    # Registries serve blobs from another host, which must not see the token.
    def redirect_request(self, request, fp, code, msg, headers, newurl):
        redirected = super().redirect_request(request, fp, code, msg, headers, newurl)
        if redirected is not None:
            redirected.remove_header("Authorization")
        return redirected


class AnonymousRegistry:
    """Reads one repository of an OCI registry without a login, as a cloud provider does."""

    def __init__(self, registry, name):
        # Plain HTTP only for a registry on this machine, as Docker does.
        local = registry.split(":")[0] in ("localhost", "127.0.0.1")
        self.root = f"{'http' if local else 'https'}://{registry}/v2/{name}"
        self.token = None

    def open(self, url, headers):
        request = urllib.request.Request(url, headers={"User-Agent": "fleet-candidates", **headers})
        return urllib.request.build_opener(_DropTokenOnRedirect).open(request, timeout=60)

    def sign_in(self, challenge):
        """The token a registry gives to anyone, from its `WWW-Authenticate: Bearer` challenge."""
        fields = dict(re.findall(r'(\w+)="([^"]*)"', challenge or ""))
        if not (challenge or "").lower().startswith("bearer ") or "realm" not in fields:
            raise ValidationError(f"{self.root} offers no anonymous access")
        query = urllib.parse.urlencode({key: fields[key] for key in ("service", "scope") if key in fields})
        with self.open(f"{fields['realm']}?{query}", {}) as response:
            document = json.loads(response.read())
        self.token = document.get("token") or document.get("access_token")
        if not self.token:
            raise ValidationError(f"{self.root} gave no anonymous token")

    def get(self, path):
        """The bytes at `path`, or None when the registry holds nothing there."""
        try:
            try:
                return self.read(path)
            except urllib.error.HTTPError as error:
                if error.code != 401 or self.token is not None:
                    raise
                self.sign_in(error.headers.get("WWW-Authenticate"))
                return self.read(path)
        except urllib.error.HTTPError as error:
            if error.code == 404:
                return None
            raise ValidationError(f"cannot read {self.root}/{path} without a login: HTTP {error.code}") from error
        # A dropped connection ends a read early or raises one of these.
        except (OSError, http.client.HTTPException) as error:
            raise ValidationError(f"cannot read {self.root}/{path}: {error}") from error

    def read(self, path):
        headers = {"Accept": MANIFEST_TYPES if path.startswith("manifests/") else "*/*"}
        if self.token is not None:
            headers["Authorization"] = f"Bearer {self.token}"
        with self.open(f"{self.root}/{path}", headers) as response:
            return response.read()

    def pinned(self, kind, digest):
        content = self.get(f"{kind}/{digest}")
        if content is None:
            raise ValidationError(f"{self.root} does not hold {digest}")
        if "sha256:" + hashlib.sha256(content).hexdigest() != digest:
            raise ValidationError(f"{self.root}/{kind}/{digest} is not the content its digest names")
        return content


def resolve_tools_image(repository, tag):
    """The immutable address `repository:tag` names now, or None when there is no such tag."""
    registry, name = repository.split("/", 1)
    content = AnonymousRegistry(registry, name).get(f"manifests/{tag}")
    return None if content is None else f"{repository}@sha256:{hashlib.sha256(content).hexdigest()}"


def tools_image_registry(reference):
    match = TOOLS_IMAGE_PATTERN.fullmatch(reference)
    if match is None:
        raise ValidationError(f"tools image must be registry/name@sha256:<64 hex digits>: {reference}")
    return AnonymousRegistry(match["registry"], match["name"]), match["digest"]


def single_layer(registry, manifest):
    """The files of an image that has one layer, as an open archive."""
    layer, = manifest["layers"]
    content = gunzip_bounded(registry.pinned("blobs", layer["digest"]), MAX_TOOLS_LAYER_BYTES)
    return tarfile.open(fileobj=io.BytesIO(content), mode="r:")


def pull_tools_agent(reference):
    """The linux/amd64 agent in the tools image at `reference`, pulled without a login.

    Refuses an image that is not the two-platform index the publish workflow makes.
    """
    registry, digest = tools_image_registry(reference)
    try:
        index = json.loads(registry.pinned("manifests", digest))
        platforms = {f"{entry['platform']['os']}/{entry['platform']['architecture']}": entry["digest"] for entry in index["manifests"]}
        manifests = {platform: json.loads(registry.pinned("manifests", platforms[platform])) for platform in TOOLS_IMAGE_PLATFORMS}
        with single_layer(registry, manifests[GUEST_TARGET]) as archive:
            return archive.extractfile(TOOLS_IMAGE_AGENT).read()
    except (KeyError, TypeError, ValueError, AttributeError, tarfile.TarError) as error:
        if isinstance(error, ValidationError):
            raise
        raise ValidationError(f"{reference} is not a drydock tools image: {error!r}") from error


def pull_sent_agent(reference, agent):
    """`agent`, the one in the tools image at `reference`, as hosts send it, and its symbols.

    The publish workflow makes both from the same build, and names them by the agent's digest
    (drydock/ci/tools_image.py). None for an image from before agents were packed (#6186)."""
    registry, _ = tools_image_registry(reference)
    fingerprint = hashlib.sha256(agent).hexdigest()
    manifest = registry.get(f"manifests/agent-{fingerprint}")
    if manifest is None:
        return None
    try:
        with single_layer(registry, json.loads(manifest)) as archive:
            packed, symbols = (archive.extractfile(name).read() for name in ("drydock-agent", "drydock-agent.symbols"))
    except (KeyError, TypeError, ValueError, AttributeError, tarfile.TarError) as error:
        if isinstance(error, ValidationError):
            raise
        raise ValidationError(f"{registry.root} agent-{fingerprint} is not a packed agent and its symbols: {error!r}") from error
    if packed_sha256(packed) != fingerprint:
        raise ValidationError(f"the packed agent in {registry.root} agent-{fingerprint} is of another agent")
    return packed, symbols


def packed_sha256(packed):
    """The SHA-256 of the program in a packed one, which its last 80 bytes give (rigging/crates/rigging-packed)."""
    return packed[-64:-32].hex() if packed[-16:] == b"\0rigging-packed1" else None


def require_tools_image(catalog):
    """A release that names a tools image names one anyone can pull, holding the release's own agent.

    Returns the address, or None for a release that names none."""
    reference = catalog.get("tools_image")
    if reference is None:
        return None
    path = next(member["file"] for layer in guest_composition(catalog) for member in layer["members"] if member["role"] == "agent")
    shipped = next(item["sha256"] for item in catalog["platforms"][GUEST_TARGET]["files"] if item["path"] == path)
    agent = pull_tools_agent(reference)
    # A release ships it packed. One from before that, or whose image is, ships it as it is.
    sent = pull_sent_agent(reference, agent)
    pulled = [hashlib.sha256(build).hexdigest() for build in (agent, *(sent[:1] if sent else ()))]
    if shipped not in pulled:
        raise ValidationError(f"the agent in {reference} has sha256 {' or packed '.join(pulled)}, but the release ships {shipped}")
    return reference


# A canary runner's `canary` object: every key is required, and it has no defaults.
CANARY_KEYS = ("from", "to", "push_url", "deploy_key", "known_hosts")


def follow_config(path):
    """The follower's endpoints, topics and credential paths: the file's keys over the defaults.

    A host whose file has a `canary` object is a canary runner; its keys come back prefixed `canary_`.
    """
    values = dict(FOLLOW_DEFAULTS)
    try:
        document = json.loads(Path(path).read_text())
    except FileNotFoundError:
        document = {}
    if not isinstance(document, dict):
        raise ValidationError(f"follow configuration must be a JSON object: {path}")
    document = dict(document)
    canary = document.pop("canary", None)
    unknown = sorted(set(document) - set(FOLLOW_DEFAULTS))
    if unknown:
        raise ValidationError(f"follow configuration {path} has unknown keys: {', '.join(unknown)}")
    for key, value in document.items():
        if not isinstance(value, str) or not value or "\n" in value:
            raise ValidationError(f"follow configuration {path} has an invalid {key}")
        values[key] = value
    for key in values:
        if key.endswith("_file") or (key in ("source_dir", "after_install") and values[key]):
            values[key] = os.path.expanduser(values[key])
    if values["source_dir"] and values["source_url"]:
        raise ValidationError(f"follow configuration {path} sets both source_dir and source_url; set one")
    if values["source_url"]:
        values["source_url"] = require_source_url(values["source_url"], path)
    if canary is not None:
        if not isinstance(canary, dict) or set(canary) != set(CANARY_KEYS):
            raise ValidationError(f"follow configuration {path} canary needs exactly the keys {', '.join(CANARY_KEYS)}")
        for key in CANARY_KEYS:
            value = canary[key]
            if not isinstance(value, str) or not value or "\n" in value:
                raise ValidationError(f"follow configuration {path} has an invalid canary {key}")
        for key in ("from", "to"):
            require_channel_name(canary[key])
        if canary["from"] == canary["to"]:
            raise ValidationError(f"follow configuration {path} canary moves channel {canary['from']} onto itself")
        for key in CANARY_KEYS:
            values[f"canary_{key}"] = os.path.expanduser(canary[key]) if key in ("deploy_key", "known_hosts") else canary[key]
    return values


def read_secret(path, private=True):
    info = os.lstat(path)
    if not stat.S_ISREG(info.st_mode):
        raise ValidationError(f"credential is not a regular file: {path}")
    if private and stat.S_IMODE(info.st_mode) != 0o600:
        raise ValidationError(f"credential must have mode 0600: {path} (has {stat.S_IMODE(info.st_mode):o})")
    token = Path(path).read_text().strip()
    if not token or any(character.isspace() for character in token):
        raise ValidationError(f"credential is empty or malformed: {path}")
    return token


def require_channel_name(name):
    if not CHANNEL_NAME_PATTERN.fullmatch(name):
        raise ValidationError(f"invalid channel name: {name}")
    return name


def channel_url(api_url, config, name):
    require_channel_name(name)
    repository = config["channel_repository"]
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository):
        raise ValidationError(f"invalid channel repository: {repository}")
    ref = urllib.parse.quote(config["channel_ref"], safe="")
    return f"{api_url.rstrip('/')}/repos/{repository}/raw/channels/{name}.json?ref={ref}"


def fetch_channel(url, token, destination, etag=""):
    """Reads the channel file; returns its ETag, or None when it is unchanged since `etag`."""
    headers = {"Authorization": f"token {token}"}
    if etag:
        headers["If-None-Match"] = etag
    try:
        with http_open(urllib.request.Request(url, headers=headers), 30) as response:
            Path(destination).write_bytes(response.read())
            return response.headers.get("ETag", "")
    except urllib.error.HTTPError as error:
        if error.code == 304 and etag:
            return None
        raise ValidationError(f"channel request {url} returned HTTP {error.code}") from error
    except (urllib.error.URLError, OSError) as error:
        raise ValidationError(f"channel request {url} failed: {error}") from error


def file_signature(path):
    info = os.stat(path)
    return f"{info.st_ino}-{info.st_size}-{info.st_mtime_ns}"


def copy_channel(source, destination, etag=""):
    """Reads a channel file from a local source directory; returns its signature, or None when it
    is unchanged since `etag` (the signature last read)."""
    try:
        signature = file_signature(source)
        if etag and signature == etag:
            return None
        Path(destination).write_bytes(Path(source).read_bytes())
        return signature
    except OSError as error:
        raise ValidationError(f"channel file {source} cannot be read: {error}") from error


def validate_channel(document, name):
    if not isinstance(document, dict):
        raise ValidationError(f"channel {name} must be a JSON object")
    unknown = sorted(set(document) - {"schema", "channel", "sequence", "flotilla", "generations"})
    if unknown:
        raise ValidationError(f"channel {name} has unknown fields: {', '.join(unknown)}")
    if document.get("schema") != CHANNEL_SCHEMA or isinstance(document.get("schema"), bool):
        raise ValidationError(f"channel {name} has unsupported schema {document.get('schema')!r}")
    if document.get("channel") != name:
        raise ValidationError(f"channel file for {name} names channel {document.get('channel')!r}")
    sequence = document.get("sequence")
    if not isinstance(sequence, int) or isinstance(sequence, bool) or sequence < 1:
        raise ValidationError(f"channel {name} has an invalid sequence")
    flotilla = document.get("flotilla")
    if not isinstance(flotilla, str) or not SHA_PATTERN.fullmatch(flotilla):
        raise ValidationError(f"channel {name} has an invalid flotilla commit")
    generations = document.get("generations")
    if not isinstance(generations, dict) or not generations:
        raise ValidationError(f"channel {name} names no generations")
    for platform, entry in generations.items():
        if platform not in CHANNEL_PLATFORMS.values():
            raise ValidationError(f"channel {name} names an unknown platform {platform!r}")
        if not isinstance(entry, dict) or set(entry) != {"generation", "manifest_sha256"}:
            raise ValidationError(f"channel {name} has an invalid {platform} entry")
        match = GENERATION_PATTERN.fullmatch(entry["generation"]) if isinstance(entry["generation"], str) else None
        if match is None:
            raise ValidationError(f"channel {name} has an invalid {platform} generation")
        if match.group(2) != flotilla[:12]:
            raise ValidationError(f"channel {name} {platform} generation is not of flotilla {flotilla}")
        if not isinstance(entry["manifest_sha256"], str) or not DIGEST_PATTERN.fullmatch(entry["manifest_sha256"]):
            raise ValidationError(f"channel {name} has an invalid {platform} manifest_sha256")
    return document


def channel_entry(path, name, platform):
    document = validate_channel(json.loads(Path(path).read_text()), name)
    key = CHANNEL_PLATFORMS.get(platform)
    entry = document["generations"].get(key)
    if entry is None:
        raise ValidationError(f"channel {name} names no {key} generation")
    return document["sequence"], entry["generation"], entry["manifest_sha256"]


def _generation_run(generation):
    return int(re.search(r"-r(\d+)-", generation).group(1))


def next_channel(previous, name, flotilla, generations):
    """The channel document naming GENERATIONS after PREVIOUS (None for a new channel), and whether
    that moves it: a channel already naming them stays as it is, and one naming a later run for a
    platform is never moved back."""
    if previous is not None and previous["generations"] == generations:
        return previous, False
    if previous is not None:
        for platform, entry in previous["generations"].items():
            if platform in generations and _generation_run(entry["generation"]) > _generation_run(generations[platform]["generation"]):
                raise ValidationError(
                    f"channel {name} names {entry['generation']} for {platform}, from a later run than "
                    f"{generations[platform]['generation']}; not moving it back"
                )
    document = {
        "schema": CHANNEL_SCHEMA,
        "channel": name,
        "sequence": 1 if previous is None else previous["sequence"] + 1,
        "flotilla": flotilla,
        "generations": generations,
    }
    return validate_channel(document, name), True


def commit_channel(repository, branch, name, deploy_key, known_hosts, flotilla, generations, committer):
    """Moves channel NAME to GENERATIONS with the next sequence, as one commit pushed to REPOSITORY.

    Pushing is the authority to move a channel: the deploy key can push only to the channel
    repository. A channel already naming these generations is left as it is; one naming a later
    run is never moved back.
    """
    ssh = " ".join(shlex.quote(part) for part in (
        "ssh", "-i", deploy_key, "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes",
        "-o", "StrictHostKeyChecking=yes", "-o", f"UserKnownHostsFile={known_hosts}",
    ))
    environment = {**os.environ, "GIT_SSH_COMMAND": ssh, "GIT_TERMINAL_PROMPT": "0"}

    def git(arguments, cwd=None):
        try:
            result = git_run(arguments, cwd=cwd, env=environment)
        except OSError as error:
            raise ValidationError(f"cannot run git: {error}") from error
        if result.returncode != 0:
            raise ValidationError(f"git {arguments[0]} failed: {(result.stderr or result.stdout).strip()}")

    with tempfile.TemporaryDirectory(prefix="fleet-channel-") as directory:
        checkout = Path(directory) / "channels"
        git(["clone", "--quiet", "--depth", "1", "--branch", branch, repository, str(checkout)])
        path = checkout / "channels" / f"{name}.json"
        previous = None
        if path.exists():
            try:
                previous = validate_channel(json.loads(path.read_bytes()), name)
            except (ValidationError, ValueError) as error:
                raise ValidationError(f"the committed channel {name} is invalid: {error}") from error
        document, moved = next_channel(previous, name, flotilla, generations)
        if not moved:
            print(f"channel {name} already names these generations at sequence {previous['sequence']}")
            return previous["sequence"]
        path.parent.mkdir(exist_ok=True)
        path.write_text(json.dumps(document, indent=2) + "\n")
        git(["add", str(path.relative_to(checkout))], cwd=checkout)
        git(["-c", f"user.name={committer}", "-c", f"user.email={committer}",
             "commit", "--quiet", "-m", f"channel {name}: sequence {document['sequence']}, flotilla {flotilla[:12]}"],
            cwd=checkout)
        git(["push", "--quiet", "origin", f"HEAD:refs/heads/{branch}"], cwd=checkout)
    print(f"channel {name} moved to sequence {document['sequence']}")
    return document["sequence"]


def promote_channel(path, source, target, repository, branch, deploy_key, known_hosts, committer):
    """Moves channel TARGET to the generations channel SOURCE (read from PATH) names."""
    document = validate_channel(json.loads(Path(path).read_text()), source)
    return commit_channel(repository, branch, target, deploy_key, known_hosts, document["flotilla"],
                          document["generations"], committer)


def read_channel_state(path):
    try:
        state = json.loads(Path(path).read_text())
    except FileNotFoundError:
        return None
    if (
        not isinstance(state, dict)
        or not isinstance(state.get("channel"), str)
        or not isinstance(state.get("sequence"), int)
        or isinstance(state.get("sequence"), bool)
    ):
        raise ValidationError(f"channel state is malformed; inspect it: {path}")
    return state


def channel_position(path, name, sequence):
    """Where `sequence` of channel `name` stands against the sequence this host last acted on."""
    state = read_channel_state(path)
    if state is None or state["channel"] != name:
        return "newer", ""
    if sequence > state["sequence"]:
        return "newer", state["sequence"]
    return ("same" if sequence == state["sequence"] else "lower"), state["sequence"]


def write_atomically(path, content):
    path = Path(path)
    temporary = path.with_name(f".{path.name}.{os.getpid()}.new")
    temporary.write_text(content)
    os.replace(temporary, path)


def record_channel(path, name, sequence):
    require_channel_name(name)
    write_atomically(path, json.dumps({"channel": name, "sequence": sequence}) + "\n")


def ntfy_events(url, topic, token, since=""):
    """Yields ("open", None) once subscribed, then ("message", id) per message, until the stream drops."""
    query = f"?since={urllib.parse.quote(since, safe='')}" if since else ""
    request = urllib.request.Request(
        f"{url.rstrip('/')}/{urllib.parse.quote(topic, safe='')}/json{query}",
        headers={"Authorization": f"Bearer {token}"},
    )
    try:
        with http_open(request, NTFY_SILENCE_SECONDS) as response:
            for line in response:
                event = json.loads(line)
                if event.get("event") == "open":
                    yield "open", None
                elif event.get("event") == "message":
                    if not isinstance(event.get("id"), str) or not NTFY_ID_PATTERN.fullmatch(event["id"]):
                        raise ValidationError(f"ntfy topic {topic} sent a message with an invalid id")
                    yield "message", event["id"]
    except (urllib.error.URLError, OSError, json.JSONDecodeError, AttributeError) as error:
        raise ValidationError(f"ntfy topic {topic} stream dropped: {error}") from error
    raise ValidationError(f"ntfy topic {topic} stream closed")


def ntfy_publish(url, topic, token, title, body):
    request = urllib.request.Request(
        f"{url.rstrip('/')}/{urllib.parse.quote(topic, safe='')}",
        data=body,
        method="POST",
        headers={"Authorization": f"Bearer {token}", "Title": title},
    )
    try:
        with http_open(request, 30) as response:
            response.read()
    except (urllib.error.URLError, OSError) as error:
        raise ValidationError(f"cannot post to ntfy topic {topic}: {error}") from error


def require_source_url(url, path):
    """HTTPS only: the install token is never sent in the clear, except to this host in tests."""
    parts = urllib.parse.urlsplit(url)
    local = parts.scheme == "http" and parts.hostname in ("127.0.0.1", "localhost")
    if (parts.scheme != "https" and not local) or not parts.hostname or parts.query or parts.fragment or parts.username:
        raise ValidationError(f"follow configuration {path} source_url must be an https URL with no query: {url}")
    return url.rstrip("/")


# A follower's stream to the relay is silent while nothing moves. It sends `ping` this often,
# which the relay answers with `pong`, and treats a stream silent for RELAY_SILENCE_SECONDS as
# dropped: the process ends and its service manager reconnects it.
RELAY_KEEPALIVE_SECONDS = 30
RELAY_SILENCE_SECONDS = 90
# Each HTTPS request to the release store fails once a read waits this long.
SOURCE_REQUEST_SECONDS = 60
WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


class TokenRefused(ValidationError):
    pass


def token_refused(token_file):
    return TokenRefused(
        f"the relay refused the install token in {token_file} (revoked, wrong, or another install's); nothing was read"
    )


def source_request(url, token, data=None, headers=None, method=None):
    request = urllib.request.Request(
        url, data=data, method=method, headers={"Authorization": f"Bearer {token}", "User-Agent": "fleet-install", **(headers or {})},
    )
    return http_open(request, SOURCE_REQUEST_SECONDS)


def source_channel_fetch(source_url, token_file, name, destination, etag=""):
    """Reads channel NAME from the release store; returns its ETag, or None when unchanged since `etag`."""
    require_channel_name(name)
    token = read_secret(token_file)
    url = f"{source_url}/channels/{name}.json"
    try:
        with source_request(url, token, headers={"If-None-Match": etag} if etag else None) as response:
            Path(destination).write_bytes(response.read())
            return response.headers.get("ETag", "")
    except urllib.error.HTTPError as error:
        if error.code == 304 and etag:
            return None
        if error.code == 401:
            raise token_refused(token_file) from error
        if error.code == 404:
            raise ValidationError(f"channel {name} is not served to this install: it does not exist, or the install does not follow it") from error
        raise ValidationError(f"channel request {url} returned HTTP {error.code}") from error
    except (urllib.error.URLError, OSError) as error:
        raise ValidationError(f"channel request {url} failed: {error}") from error


def source_fetch(source_url, token_file, generation, file, destination):
    """Fetches one file of a generation from the release store; returns the HTTP status (200 or 404)."""
    if not GENERATION_PATTERN.fullmatch(generation) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", file):
        raise ValidationError(f"invalid package file {generation}/{file}")
    token = read_secret(token_file)
    url = f"{source_url}/packages/{generation}/{file}"
    try:
        with source_request(url, token) as response, open(destination, "wb") as output:
            shutil.copyfileobj(response, output, 1024 * 1024)
        return 200
    except urllib.error.HTTPError as error:
        if error.code == 401:
            raise token_refused(token_file) from error
        if error.code == 404:
            return 404
        raise ValidationError(f"package request {url} returned HTTP {error.code}") from error
    except (urllib.error.URLError, OSError) as error:
        raise ValidationError(f"package request {url} failed: {error}") from error


def source_status(source_url, token_file, host, title, body):
    """Appends a follower's result to its install's log on the relay."""
    host = re.sub(r"[^A-Za-z0-9_-]", "-", host)[:64] or "host"
    text = body.decode(errors="replace")
    document = json.dumps({"title": title, "text": text[-60000:]}).encode()
    try:
        with source_request(f"{source_url}/status/{host}", read_secret(token_file), document,
                            {"Content-Type": "application/json"}, "POST") as response:
            response.read()
    except urllib.error.HTTPError as error:
        if error.code == 401:
            raise token_refused(token_file) from error
        raise ValidationError(f"cannot post the status to the relay: HTTP {error.code}") from error
    except (urllib.error.URLError, OSError) as error:
        raise ValidationError(f"cannot post the status to the relay: {error}") from error


class Websocket:
    """A client of one RFC 6455 text stream; enough for the relay's frames."""

    def __init__(self, url, token, token_file):
        parts = urllib.parse.urlsplit(url)
        port = parts.port or (443 if parts.scheme == "https" else 80)
        connection = socket.create_connection((parts.hostname, port), timeout=SOURCE_REQUEST_SECONDS)
        if parts.scheme == "https":
            connection = ssl.create_default_context().wrap_socket(connection, server_hostname=parts.hostname)
        self.socket = connection
        self.buffer = b""
        key = base64.b64encode(os.urandom(16)).decode()
        target = parts.path + (f"?{parts.query}" if parts.query else "")
        host = parts.hostname if parts.port is None else f"{parts.hostname}:{parts.port}"
        self.socket.sendall((
            f"GET {target} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {token}\r\n"
            "User-Agent: fleet-install\r\n\r\n"
        ).encode())
        while b"\r\n\r\n" not in self.buffer:
            if len(self.buffer) > 65536:
                raise ValidationError("the relay stream sent an oversized handshake")
            self.buffer += self.read_some()
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        lines = head.decode("latin-1").split("\r\n")
        status = lines[0].split(" ")[1] if len(lines[0].split(" ")) > 1 else ""
        if status == "401":
            raise token_refused(token_file)
        if status != "101":
            raise ValidationError(f"the relay stream answered {lines[0]!r}")
        headers = {line.split(":", 1)[0].strip().lower(): line.split(":", 1)[1].strip() for line in lines[1:] if ":" in line}
        accept = base64.b64encode(hashlib.sha1((key + WEBSOCKET_GUID).encode()).digest()).decode()
        if headers.get("sec-websocket-accept") != accept:
            raise ValidationError("the relay stream answered with a wrong Sec-WebSocket-Accept")

    def read_some(self):
        data = self.socket.recv(65536)
        if not data:
            raise ValidationError("the relay stream closed")
        return data

    def read_exactly(self, count):
        while len(self.buffer) < count:
            self.buffer += self.read_some()
        data, self.buffer = self.buffer[:count], self.buffer[count:]
        return data

    def send(self, opcode, payload=b""):
        mask = os.urandom(4)
        length = len(payload)
        if length < 126:
            header = struct.pack("!BB", 0x80 | opcode, 0x80 | length)
        elif length < 65536:
            header = struct.pack("!BBH", 0x80 | opcode, 0x80 | 126, length)
        else:
            header = struct.pack("!BBQ", 0x80 | opcode, 0x80 | 127, length)
        self.socket.sendall(header + mask + bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload)))

    def receive(self, timeout):
        """The next text message, or None when nothing arrived within `timeout` seconds."""
        self.socket.settimeout(timeout)
        message = b""
        try:
            while True:
                first, second = self.read_exactly(2)
                self.socket.settimeout(SOURCE_REQUEST_SECONDS)
                length = second & 0x7F
                if length == 126:
                    (length,) = struct.unpack("!H", self.read_exactly(2))
                elif length == 127:
                    (length,) = struct.unpack("!Q", self.read_exactly(8))
                if length > 64 * 1024 * 1024:
                    raise ValidationError("the relay stream sent an oversized frame")
                mask = self.read_exactly(4) if second & 0x80 else b""
                payload = self.read_exactly(length)
                if mask:
                    payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
                opcode = first & 0x0F
                if opcode == 0x8:
                    code = struct.unpack("!H", payload[:2])[0] if len(payload) >= 2 else 1005
                    raise StreamClosed(code, payload[2:].decode(errors="replace"))
                if opcode == 0x9:
                    self.send(0xA, payload)
                    continue
                if opcode in (0x1, 0x0):
                    message += payload
                    if first & 0x80:
                        return message.decode()
        # socket.timeout: on Python 3.9 (macOS's system python3) it is not yet TimeoutError.
        except socket.timeout:
            if message:
                raise ValidationError("the relay stream stalled inside a message") from None
            return None


class StreamClosed(ValidationError):
    def __init__(self, code, reason):
        super().__init__(f"the relay closed the stream ({code} {reason})")
        self.code = code
        self.reason = reason


def read_stream_cursor(path, source_url):
    try:
        state = json.loads(Path(path).read_text())
    except (FileNotFoundError, ValueError):
        return 0
    if not isinstance(state, dict) or state.get("source_url") != source_url:
        return 0
    cursor = state.get("cursor")
    return cursor if isinstance(cursor, int) and not isinstance(cursor, bool) and cursor >= 0 else 0


def record_stream_cursor(path, source_url, cursor):
    write_atomically(path, json.dumps({"source_url": source_url, "cursor": cursor}) + "\n")


def relay_events(source_url, token_file, name, cursor_file, keepalive=RELAY_KEEPALIVE_SECONDS, silence=RELAY_SILENCE_SECONDS):
    """Yields ("open", None) once the stream has caught up, then ("message", cursor) per move of
    channel NAME, until the stream drops. Moves in the backlog are the reading that follows open."""
    require_channel_name(name)
    token = read_secret(token_file)
    cursor = read_stream_cursor(cursor_file, source_url)
    query = urllib.parse.urlencode({"cursor": cursor, "source": "release", "subject_prefix": f"channel/{name}", "bodies": "false"})
    stream = Websocket(f"{source_url}/stream?{query}", token, token_file)
    opened = False
    quiet = 0.0
    try:
        while True:
            text = stream.receive(keepalive)
            if text is None:
                quiet += keepalive
                if quiet >= silence:
                    raise ValidationError(f"the relay stream was silent for {silence} seconds")
                stream.send(0x1, b"ping")
                continue
            quiet = 0.0
            if text == "pong":
                continue
            frame = json.loads(text)
            kind = frame.get("type") if isinstance(frame, dict) else None
            if kind == "delivery":
                cursor = frame["cursor"]
            elif kind == "gap":
                cursor = frame["latest_cursor"]
            elif kind == "ready":
                cursor = frame["cursor"]
            elif kind == "error":
                if "ahead" in str(frame.get("message")):
                    # The install's log was reset; the next connect reads it from the start.
                    record_stream_cursor(cursor_file, source_url, 0)
                raise ValidationError(f"the relay stream refused: {frame.get('message')}")
            else:
                continue
            if not isinstance(cursor, int) or isinstance(cursor, bool) or cursor < 0:
                raise ValidationError("the relay stream sent an invalid cursor")
            record_stream_cursor(cursor_file, source_url, cursor)
            if kind == "ready" and not opened:
                opened = True
                yield "open", None
            elif kind != "ready" and opened:
                yield "message", cursor
    except StreamClosed as closed:
        if closed.code == 1008 and "revoked" in closed.reason:
            raise token_refused(token_file) from closed
        raise
    except (OSError, json.JSONDecodeError, KeyError, UnicodeDecodeError) as error:
        raise ValidationError(f"the relay stream dropped: {error}") from error


def write_launchd_follow_agent(destination, label, installer, channel, path, fleet_root, bin_dir, stderr_path, stdout_path):
    content = {
        "Label": label,
        "ProgramArguments": [installer, "follow", channel],
        "EnvironmentVariables": {"PATH": path, "FLEET_INSTALL_ROOT": fleet_root, "FLEET_INSTALL_BIN_DIR": bin_dir},
        "StandardErrorPath": stderr_path,
        "StandardOutPath": stdout_path,
        "RunAtLoad": True,
        "KeepAlive": True,
    }
    with open(destination, "wb") as output:
        plistlib.dump(content, output, sort_keys=False)


# drydock.toml in flotilla's config directory: the configuration of the drydockd an older flotillad
# embeds (drydock's provider document plus flotilla's `[flotilla]` table). drydockd now runs as its
# own service with its own configuration, and flotillad names the drydockds it drives in
# daemon.toml's `[drydock]`. The legacy file is rewritten so that an older flotillad, after a
# rollback, embeds nothing and drives the standalone drydockd as a client.
LEGACY_DRYDOCK_HEADER = (
    "# Rewritten by fleet-install: drydockd runs as its own service, configured by its own\n"
    "# drydock.toml, and flotillad names it in daemon.toml's [drydock]. An older flotillad reads\n"
    "# this file and drives that drydockd through its socket. The original is drydock.toml.before-drydockd.\n"
)
TOML_BARE_KEY = re.compile(r"^[A-Za-z0-9_-]+$")


def read_toml(text, description):
    try:
        import tomllib
    except ImportError:
        raise ValidationError(f"reading {description} needs Python 3.11 or later (tomllib)") from None
    try:
        return tomllib.loads(text)
    except tomllib.TOMLDecodeError as error:
        raise ValidationError(f"{description} is not valid TOML: {error}") from None


def toml_string(value):
    escaped = []
    for character in value:
        if character in '"\\':
            escaped.append("\\" + character)
        elif ord(character) < 0x20 or ord(character) == 0x7F:
            escaped.append(f"\\u{ord(character):04X}")
        else:
            escaped.append(character)
    return '"' + "".join(escaped) + '"'


def toml_key(key):
    return key if TOML_BARE_KEY.fullmatch(key) else toml_string(key)


def toml_value(value):
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, float):
        if value != value:
            return "nan"
        if value in (float("inf"), float("-inf")):
            return "inf" if value > 0 else "-inf"
        return repr(value)
    if isinstance(value, str):
        return toml_string(value)
    if isinstance(value, list):
        return "[" + ", ".join(toml_value(item) for item in value) + "]"
    if isinstance(value, dict):
        return "{" + ", ".join(f"{toml_key(key)} = {toml_value(item)}" for key, item in value.items()) + "}"
    raise ValidationError(f"cannot write {type(value).__name__} values in a TOML document")


def toml_document(document, path=()):
    """`document` as TOML: each table's plain values, then its subtables under their own headers."""
    lines = [f"{toml_key(key)} = {toml_value(value)}" for key, value in document.items() if not isinstance(value, dict)]
    for key, value in document.items():
        if isinstance(value, dict):
            table = (*path, key)
            body = toml_document(value, table)
            if lines:
                lines.append("")
            lines.append("[" + ".".join(toml_key(part) for part in table) + "]")
            if body:
                lines.append(body)
    return "\n".join(lines)


def split_legacy_drydock(text, socket):
    """The legacy drydock.toml as (drydock's own configuration or None, daemon.toml's `[drydock]`
    table or None, the legacy file an older flotillad reads or None when it stays as it is).

    drydock's part is everything but `[flotilla]`, with providers spelt `providers`. It is None
    unless the file configures providers, which is when an older flotillad embeds a drydockd."""
    document = read_toml(text, "flotilla's drydock.toml")
    flotilla = document.pop("flotilla", {})
    if not isinstance(flotilla, dict):
        raise ValidationError("drydock.toml's flotilla entry is not a table")
    if "provider" in document:
        if "providers" in document:
            raise ValidationError("drydock.toml names both `provider` and `providers`")
        document["providers"] = document.pop("provider")
    providers = document.get("providers") or {}
    if not isinstance(providers, dict):
        raise ValidationError("drydock.toml's providers entry is not a table")
    settings = flotilla.get("provider") or {}
    others = list(flotilla.get("drydockd") or [])
    publication = flotilla.get("publication")
    embedded = bool(providers)
    drydockds = []
    if embedded:
        drydockds.append({"socket": socket, **({"publication": publication} if publication is not None else {})})
    drydockds += others
    daemon = None
    if drydockds:
        daemon = {"drydockd": drydockds, **({"provider": settings} if settings else {})}
    if not embedded:
        return None, daemon, None
    legacy = {}
    if publication is not None:
        legacy["drydockd"] = [{"publication": publication, "socket": socket}, *others]
    elif others:
        legacy["drydockd"] = others
    if settings:
        legacy["provider"] = settings
    legacy_text = LEGACY_DRYDOCK_HEADER + (toml_document({"flotilla": legacy}) + "\n" if legacy else "")
    return toml_document(document) + "\n", daemon, legacy_text


def write_atomically(path, text, mode=0o600):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(f".{path.name}.fleet-install")
    temporary.write_text(text)
    temporary.chmod(mode)
    os.replace(temporary, path)


def keep_or_refuse(path, text, what):
    """True when `path` must be written; refuses when it holds something else."""
    path = Path(path)
    if not path.exists():
        return True
    if path.read_text() != text:
        raise ValidationError(f"{path} already exists and differs from the {what} fleet-install would write; "
                              f"reconcile it with {what} by hand, then retry")
    return False


def drydock_split(legacy, socket, destination):
    """Write the split of `legacy` into `destination` (drydock.toml, daemon-drydock.toml,
    legacy-drydock.toml, each only when there is one) and print `embedded` when it configures
    providers. Writes nothing to the host."""
    drydock, daemon, rewritten = split_legacy_drydock(Path(legacy).read_text(), socket)
    destination = Path(destination)
    destination.mkdir(parents=True, exist_ok=True)
    for name, text in (("drydock.toml", drydock), ("legacy-drydock.toml", rewritten),
                       ("daemon-drydock.toml", None if daemon is None else toml_document({"drydock": daemon}) + "\n")):
        if text is not None:
            (destination / name).write_text(text)
    if drydock is not None:
        print("embedded")


def migrate_drydock(legacy, daemon_toml, drydock_config, socket, legacy_keys, keys):
    """Move the legacy drydock.toml's configuration to drydockd's own file and daemon.toml's
    `[drydock]`, copy the embedded drydockd's keys and exposure records to drydockd's, and rewrite
    the legacy file for older flotillads. Each step is skipped once done, so a rerun, or a roll
    after a rollback, changes nothing; a file holding something else refuses."""
    legacy = Path(legacy)
    if not legacy.is_file():
        return
    text = legacy.read_text()
    drydock, daemon, rewritten = split_legacy_drydock(text, socket)
    daemon_toml = Path(daemon_toml)
    if daemon is not None:
        current = daemon_toml.read_text() if daemon_toml.exists() else ""
        if "drydock" in read_toml(current, str(daemon_toml)):
            print(f"kept {daemon_toml}'s [drydock]")
        else:
            separator = "" if not current or current.endswith("\n") else "\n"
            write_atomically(daemon_toml, current + separator + "\n" + toml_document({"drydock": daemon}) + "\n",
                             daemon_toml.stat().st_mode & 0o777 if daemon_toml.exists() else 0o644)
            print(f"named this host's drydockds in {daemon_toml}")
    if drydock is None:
        return
    if keep_or_refuse(drydock_config, drydock, "drydock configuration"):
        write_atomically(drydock_config, drydock)
        print(f"moved drydock's configuration to {drydock_config}")
    keys, legacy_keys = Path(keys), Path(legacy_keys)
    if legacy_keys.is_dir() and not keys.exists():
        keys.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        copied = keys.with_name(f".{keys.name}.fleet-install")
        shutil.rmtree(copied, ignore_errors=True)
        shutil.copytree(legacy_keys, copied, symlinks=True)
        os.replace(copied, keys)
        print(f"copied the embedded drydockd's keys to {keys}")
    backup = legacy.with_name(legacy.name + ".before-drydockd")
    if keep_or_refuse(backup, text, "legacy drydock.toml"):
        write_atomically(backup, text, legacy.stat().st_mode & 0o777)
    write_atomically(legacy, rewritten, legacy.stat().st_mode & 0o777)
    print(f"rewrote {legacy} for older flotillads to drive drydockd at {socket}")


def refresh_darwin_payload(source, destination):
    # Preserve recovery ordering: prune stale libraries first, then publish each
    # file atomically. This is not a tree-wide transaction: a later copy failure
    # can leave earlier replacements/pruning applied. Empty lib directories stay.
    source, destination = Path(source), Path(destination)
    files = [Path("bin") / name for name in ("flotilla", "flotillad", "cleat")]
    # Absent from generations built before it shipped (rollback targets).
    files += [Path(p) for p in sorted(PRODUCED_PAYLOAD) if (source / p).exists()]
    # `flotilla` finds its siblings beside itself here, so the stable root carries exactly the
    # selected generation's: one it lacks is pruned below, never left at another build.
    siblings = [Path(p) for p in sibling_paths(path.relative_to(source) for path in (source / "bin").iterdir())]
    files += siblings
    files += [path.relative_to(source) for path in (source / "lib").rglob("*") if path.is_file()]
    expected = set(files)
    typescript = Path(TYPESCRIPT_HOST_TREE)
    # Absent from generations built before it shipped. The wrapper finds its tree
    # relative to itself, so the stable root carries both. Rolling back to a
    # generation without it deliberately leaves the previous copy in place:
    # drydock only needs the files to exist, and the next generation that
    # carries the host refreshes and prunes them.
    if (source / TYPESCRIPT_HOST_WRAPPER).exists():
        files.append(Path(TYPESCRIPT_HOST_WRAPPER))
        files += [path.relative_to(source) for path in sorted((source / typescript).rglob("*")) if path.is_file()]
        # The `lib/` prune below only looks under lib/, so these paths are safe from it.
        expected = set(files)
        for stale in (destination / typescript).rglob("*") if (destination / typescript).exists() else ():
            if (stale.is_file() or stale.is_symlink()) and stale.relative_to(destination) not in expected:
                stale.unlink()
    for stale in (destination / "lib").rglob("*"):
        if (stale.is_file() or stale.is_symlink()) and stale.relative_to(destination) not in expected:
            stale.unlink()
    for stale in sibling_paths(path.relative_to(destination) for path in (destination / "bin").iterdir()) if (destination / "bin").exists() else ():
        if Path(stale) not in siblings:
            (destination / stale).unlink()
    for relative in files:
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        fd, temporary = tempfile.mkstemp(prefix=".fleet-install-", dir=target.parent)
        os.close(fd)
        try:
            shutil.copy2(source / relative, temporary)
            os.replace(temporary, target)
        finally:
            if os.path.exists(temporary):
                os.unlink(temporary)


def disarm_confirmation(path, token):
    try:
        with open(path) as source:
            armed = any(line.rstrip("\n") == f"token={token}" for line in source)
        if armed:
            os.unlink(path)
    except FileNotFoundError:
        pass


def memory_pressure_critical(platform, read_text=lambda path: Path(path).read_text(), run=subprocess.run):
    """Read native pressure without load-generating pressure probes."""
    if platform.startswith("darwin"):
        # The sysctl translates internal levels into dispatch flags: 1/2/4.
        # https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/kern_memorystatus_notify.c
        result = run(["sysctl", "-n", "kern.memorystatus_vm_pressure_level"],
                     capture_output=True, text=True, timeout=5, check=True)
        level = int(result.stdout.strip())
        if level not in (1, 2, 4):
            raise ValidationError(f"unknown memory pressure level: {level}")
        return level == 4
    values = dict(re.findall(r"^(\w+):\s+(\d+) kB$", read_text("/proc/meminfo"), re.MULTILINE))
    total, available = int(values["MemTotal"]), int(values["MemAvailable"])
    if total <= 0 or available < 0:
        raise ValidationError("invalid memory availability")
    # Reclaimable cache is included in MemAvailable. Refuse at <= 5% headroom;
    # swap occupancy alone does not distinguish current pressure from history.
    return available * 100 <= total * 5


def host_preflight(state_dir, floor, platform, pressure=None):
    path = Path(state_dir)
    while not path.exists():
        parent = path.parent
        if parent == path:
            raise ValidationError(f"cannot find state volume for {state_dir}")
        path = parent
    free = shutil.disk_usage(path).free
    if free < floor:
        raise ValidationError(f"state volume {path}: {free} bytes available, below free-space floor {floor}; "
                              "free disk space before retrying fleet-install")
    try:
        critical = pressure() if pressure else memory_pressure_critical(platform)
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        raise ValidationError(f"cannot determine memory pressure: {error}; retry fleet-install after resolving the probe") from error
    if critical:
        raise ValidationError("critical memory pressure; relieve memory pressure before retrying fleet-install")


# `flotilla fleet check` exits with this when the daemon serves the host and only its charter is
# refused, or a program its projects need is missing (NOT_THE_BUILD_EXIT in src/fleet_health.rs):
# no fault of the build, so no failed probe. A controller that has given up exits 1, as it may be.
NOT_THE_BUILD = 3


def daemon_health(cli, socket, timeout):
    # Bound each CLI invocation as well as the outer confirmation loop.
    # The child inherits FLOTILLA_CONTAINED_HOST_DAEMON=1 from the shell's
    # probe_daemon_health invocation, preventing client-side daemon spawning.
    try:
        result = subprocess.run([cli, "--socket", socket, "fleet", "check"],
                                stdout=subprocess.DEVNULL, timeout=max(0.1, min(5, timeout)), check=False)
        return result.returncode in (0, NOT_THE_BUILD)
    except subprocess.TimeoutExpired:
        print("daemon health probe timed out", file=sys.stderr)
        return False


def startup_pending(path, since):
    """Only this attempt's structured pending warnings can extend its deadline.

    Read a bounded tail on each poll: the log rotates and an incomplete last
    line can become valid next time. A chatty daemon can push a warning beyond
    this window before it is observed; missing evidence retains the normal timeout.
    """
    try:
        with open(path, "rb") as stream:
            stream.seek(0, os.SEEK_END)
            stream.seek(max(0, stream.tell() - 1024 * 1024))
            lines = stream.read().decode("utf-8", errors="replace").splitlines()
    except FileNotFoundError:
        return False
    for line in lines:
        try:
            row = json.loads(line)
            timestamp = datetime.datetime.fromisoformat(row["timestamp"].replace("Z", "+00:00")).timestamp()
            if timestamp >= since and row["fields"].get("message") == "daemon startup phase remains pending":
                return True
        except (ValueError, KeyError, TypeError, AttributeError):
            continue
    return False


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)
    generation = sub.add_parser("generation")
    generation.add_argument("manifest")
    generation.add_argument("generation")
    generation.add_argument("platform", nargs="?")
    generation.add_argument("--installable", action="store_true")
    component = sub.add_parser("component")
    component.add_argument("manifest")
    signature = sub.add_parser("verify-signature")
    signature.add_argument("manifest")
    signature.add_argument("signature")
    signature.add_argument("trusted_certificate")
    release = sub.add_parser("release")
    release.add_argument("root")
    release.add_argument("manifest")
    release.add_argument("platform")
    fixture = sub.add_parser("fixture")
    fixture.add_argument("path")
    skill_sources = sub.add_parser("skill-sources")
    skill_sources.add_argument("manifest")
    skill_sources.add_argument("--catalog-output")
    codex_home = sub.add_parser("codex-home")
    codex_home.add_argument("root")
    produced = sub.add_parser("produced-payload")
    produced.add_argument("root")
    produced.add_argument("--sibling", action="append", default=[], help="a sibling command the bundle was built with")
    helper = sub.add_parser("siblings")
    helper.add_argument("source", help="crates/flotilla-client/src/sibling.rs")
    helper = sub.add_parser("sibling-commands")
    helper.add_argument("release")
    helper = sub.add_parser("payload-file")
    helper.add_argument("release")
    helper.add_argument("relative")
    helper = sub.add_parser("guest-members")
    helper.add_argument("bundle")
    helper.add_argument("layers", help="the built source's stdlib/guest-layers")
    helper = sub.add_parser("release-tools")
    helper.add_argument("directory")
    helper = sub.add_parser("value")
    helper.add_argument("manifest")
    helper.add_argument("expression")
    helper = sub.add_parser("platform-value")
    helper.add_argument("manifest")
    helper.add_argument("platform")
    helper.add_argument("field")
    helper = sub.add_parser("sha256")
    helper.add_argument("path")
    helper = sub.add_parser("size")
    helper.add_argument("path")
    helper = sub.add_parser("extract")
    helper.add_argument("archive")
    helper.add_argument("destination")
    helper.add_argument("platform")
    helper = sub.add_parser("entitlements")
    helper.add_argument("path")
    helper.add_argument("relative")
    helper = sub.add_parser("protocol")
    helper.add_argument("path")
    helper = sub.add_parser("roll-direction")
    helper.add_argument("live")
    helper.add_argument("incoming")
    helper = sub.add_parser("release-lock")
    helper.add_argument("path")
    helper.add_argument("owner")
    helper = sub.add_parser("lock-window")
    helper.add_argument("fd", type=int)
    helper = sub.add_parser("window-owner")
    helper.add_argument("marker")
    helper = sub.add_parser("begin-install")
    helper.add_argument("socket")
    helper.add_argument("marker")
    helper.add_argument("fleet_root")
    helper = sub.add_parser("stop-daemon")
    helper.add_argument("cli")
    helper.add_argument("socket")
    helper.add_argument("config_dir")
    helper.add_argument("state_dir")
    sub.add_parser("nonce")
    for command in ("mode", "realpath"):
        helper = sub.add_parser(command)
        helper.add_argument("path")
    helper = sub.add_parser("replace-link")
    helper.add_argument("source")
    helper.add_argument("destination")
    helper = sub.add_parser("systemd-path")
    helper.add_argument("path")
    helper.add_argument("home")
    helper = sub.add_parser("launchd-agent")
    helper.add_argument("destination")
    helper.add_argument("label")
    helper.add_argument("daemon")
    helper.add_argument("path")
    helper.add_argument("skills")
    helper.add_argument("codex_home")
    helper.add_argument("config_dir")
    helper.add_argument("state_dir")
    helper.add_argument("socket")
    helper.add_argument("stderr_path")
    helper.add_argument("stdout_path")
    helper = sub.add_parser("launchd-tender-agent")
    for argument in ("destination", "label", "tender", "path", "stderr_path", "stdout_path"):
        helper.add_argument(argument)
    helper = sub.add_parser("launchd-follow-agent")
    for argument in ("destination", "label", "installer", "channel", "path", "fleet_root", "bin_dir", "stderr_path", "stdout_path"):
        helper.add_argument(argument)
    helper = sub.add_parser("follow-config")
    helper.add_argument("path")
    helper = sub.add_parser("channel-url")
    helper.add_argument("api_url")
    helper.add_argument("config")
    helper.add_argument("channel")
    helper = sub.add_parser("channel-fetch")
    helper.add_argument("url")
    helper.add_argument("token_file")
    helper.add_argument("destination")
    helper.add_argument("etag_file", nargs="?", default="")
    helper = sub.add_parser("channel-entry")
    helper.add_argument("path")
    helper.add_argument("channel")
    helper.add_argument("platform")
    helper = sub.add_parser("channel-position")
    helper.add_argument("state")
    helper.add_argument("channel")
    helper.add_argument("sequence", type=int)
    helper = sub.add_parser("record-channel")
    helper.add_argument("state")
    helper.add_argument("channel")
    helper.add_argument("sequence", type=int)
    helper = sub.add_parser("followed-channel")
    helper.add_argument("state")
    helper = sub.add_parser("channel-promote")
    for argument in ("path", "source", "target", "repository", "branch", "deploy_key", "known_hosts", "committer"):
        helper.add_argument(argument)
    helper = sub.add_parser("ntfy-stream")
    helper.add_argument("url")
    helper.add_argument("topic")
    helper.add_argument("token_file")
    helper.add_argument("since", nargs="?", default="")
    helper = sub.add_parser("source-channel-fetch")
    for argument in ("source_url", "token_file", "channel", "destination"):
        helper.add_argument(argument)
    helper.add_argument("etag_file", nargs="?", default="")
    helper = sub.add_parser("source-fetch")
    for argument in ("source_url", "token_file", "generation", "file", "destination"):
        helper.add_argument(argument)
    helper = sub.add_parser("source-status")
    for argument in ("source_url", "token_file", "host", "title", "body_file"):
        helper.add_argument(argument)
    helper = sub.add_parser("relay-stream")
    for argument in ("source_url", "token_file", "channel", "cursor_file"):
        helper.add_argument(argument)
    helper = sub.add_parser("channel-copy")
    helper.add_argument("source")
    helper.add_argument("destination")
    helper.add_argument("etag_file", nargs="?", default="")
    helper = sub.add_parser("component-diff")
    helper.add_argument("current")
    helper.add_argument("incoming")
    helper = sub.add_parser("share-unchanged")
    helper.add_argument("current")
    helper.add_argument("incoming")
    helper = sub.add_parser("ntfy-publish")
    for argument in ("url", "topic", "token_file", "title", "body_file"):
        helper.add_argument(argument)
    helper = sub.add_parser("drydock-split")
    for argument in ("legacy", "socket", "destination"):
        helper.add_argument(argument)
    helper = sub.add_parser("drydock-migrate")
    for argument in ("legacy", "daemon_toml", "drydock_config", "socket", "legacy_keys", "keys"):
        helper.add_argument(argument)
    helper = sub.add_parser("darwin-payload")
    helper.add_argument("source")
    helper.add_argument("destination")
    helper = sub.add_parser("disarm-confirmation")
    helper.add_argument("path")
    helper.add_argument("token")
    helper = sub.add_parser("daemon-health")
    helper.add_argument("cli")
    helper.add_argument("socket")
    helper.add_argument("timeout", type=float)
    helper = sub.add_parser("host-preflight")
    helper.add_argument("state_dir")
    helper.add_argument("floor", type=int)
    helper.add_argument("platform")
    helper = sub.add_parser("startup-pending")
    helper.add_argument("path")
    helper.add_argument("since", type=float)
    args = parser.parse_args()
    try:
        if args.command == "daemon-health":
            return 0 if daemon_health(args.cli, args.socket, args.timeout) else 1
        elif args.command == "host-preflight":
            host_preflight(args.state_dir, args.floor, args.platform)
        elif args.command == "startup-pending":
            return 0 if startup_pending(args.path, args.since) else 1
        elif args.command == "release-lock":
            release_install_lock(args.path, args.owner)
        elif args.command == "lock-window":
            lock_install_window(args.fd)
        elif args.command == "window-owner":
            print(install_window_owner(args.marker))
        elif args.command == "begin-install":
            begin_daemon_install(args.socket, args.marker, args.fleet_root)
        elif args.command == "stop-daemon":
            stop_daemon_for_install(args.cli, args.socket, args.config_dir, args.state_dir)
        elif args.command == "nonce":
            bootstrap_nonce()
        elif args.command == "mode":
            file_mode(args.path)
        elif args.command == "realpath":
            real_path(args.path)
        elif args.command == "replace-link":
            replace_link(args.source, args.destination)
        elif args.command == "systemd-path":
            systemd_path(args.path, args.home)
        elif args.command == "launchd-tender-agent":
            write_launchd_tender_agent(args.destination, args.label, args.tender, args.path, args.stderr_path, args.stdout_path)
        elif args.command == "launchd-agent":
            write_launchd_agent(
                args.destination,
                args.label,
                args.daemon,
                args.path,
                args.skills,
                args.codex_home,
                args.config_dir,
                args.state_dir,
                args.socket,
                args.stderr_path,
                args.stdout_path,
            )
        elif args.command == "launchd-follow-agent":
            write_launchd_follow_agent(args.destination, args.label, args.installer, args.channel, args.path, args.fleet_root,
                                       args.bin_dir, args.stderr_path, args.stdout_path)
        elif args.command == "follow-config":
            for key, value in follow_config(args.path).items():
                print(f"{key}={value}")
        elif args.command == "channel-url":
            print(channel_url(args.api_url, follow_config(args.config), args.channel))
        elif args.command == "channel-fetch":
            etag_path = Path(args.etag_file) if args.etag_file else None
            etag = etag_path.read_text().strip() if etag_path and etag_path.exists() else ""
            fetched = fetch_channel(args.url, read_secret(args.token_file), args.destination, etag)
            print("304" if fetched is None else f"200 {fetched}")
        elif args.command == "channel-entry":
            print(*channel_entry(args.path, args.channel, args.platform))
        elif args.command == "channel-position":
            print(*channel_position(args.state, args.channel, args.sequence))
        elif args.command == "record-channel":
            record_channel(args.state, args.channel, args.sequence)
        elif args.command == "channel-promote":
            promote_channel(args.path, args.source, args.target, args.repository, args.branch, args.deploy_key,
                            args.known_hosts, args.committer)
        elif args.command == "followed-channel":
            state = read_channel_state(args.state)
            if state is not None:
                print(require_channel_name(state["channel"]))
        elif args.command == "ntfy-stream":
            for kind, message_id in ntfy_events(args.url, args.topic, read_secret(args.token_file), args.since):
                print(kind if message_id is None else f"{kind} {message_id}", flush=True)
        elif args.command == "source-channel-fetch":
            etag_path = Path(args.etag_file) if args.etag_file else None
            etag = etag_path.read_text().strip() if etag_path and etag_path.exists() else ""
            fetched = source_channel_fetch(args.source_url, args.token_file, args.channel, args.destination, etag)
            print("304" if fetched is None else f"200 {fetched}")
        elif args.command == "source-fetch":
            print(source_fetch(args.source_url, args.token_file, args.generation, args.file, args.destination))
        elif args.command == "source-status":
            source_status(args.source_url, args.token_file, args.host, args.title, Path(args.body_file).read_bytes())
        elif args.command == "relay-stream":
            for kind, cursor in relay_events(args.source_url, args.token_file, args.channel, args.cursor_file):
                print(kind if cursor is None else f"{kind} {cursor}", flush=True)
        elif args.command == "channel-copy":
            etag_path = Path(args.etag_file) if args.etag_file else None
            etag = etag_path.read_text().strip() if etag_path and etag_path.exists() else ""
            copied = copy_channel(args.source, args.destination, etag)
            print("304" if copied is None else f"200 {copied}")
        elif args.command == "component-diff":
            changed, unchanged = component_diff(args.current, args.incoming)
            print("changed", *changed)
            print("unchanged", *unchanged)
        elif args.command == "share-unchanged":
            share_unchanged(args.current, args.incoming)
        elif args.command == "ntfy-publish":
            ntfy_publish(args.url, args.topic, read_secret(args.token_file), args.title, Path(args.body_file).read_bytes())
        elif args.command == "drydock-split":
            drydock_split(args.legacy, args.socket, args.destination)
        elif args.command == "drydock-migrate":
            migrate_drydock(args.legacy, args.daemon_toml, args.drydock_config, args.socket, args.legacy_keys, args.keys)
        elif args.command == "darwin-payload":
            refresh_darwin_payload(args.source, args.destination)
        elif args.command == "disarm-confirmation":
            disarm_confirmation(args.path, args.token)
        elif args.command == "fixture":
            validate_fixture(args.path)
        elif args.command == "skill-sources":
            validate_skill_source_paths(json.loads(Path(args.manifest).read_text()), args.catalog_output)
        elif args.command == "produced-payload":
            validate_produced_payload(args.root, args.sibling)
        elif args.command == "siblings":
            print(*sibling_allowlist(args.source), sep="\n")
        elif args.command == "sibling-commands":
            for path in sibling_paths(path.relative_to(args.release) for path in (Path(args.release) / "bin").iterdir()):
                print(path.removeprefix("bin/flotilla-"))
        elif args.command == "payload-file":
            require_payload_file(args.release, args.relative)
        elif args.command == "guest-members":
            check_guest_members(args.bundle, load_guest_layers(args.layers))
        elif args.command == "release-tools":
            print(json.dumps(release_tool_digests(args.directory), indent=2, sort_keys=True))
        elif args.command == "codex-home":
            validate_codex_home_template(args.root)
        elif args.command == "generation":
            validate_generation(json.loads(Path(args.manifest).read_text()), args.generation, args.platform, require_installable=args.installable)
        elif args.command == "component":
            validate_component(json.loads(Path(args.manifest).read_text()))
        elif args.command == "verify-signature":
            verify_generation_signature(args.manifest, args.signature, args.trusted_certificate)
        elif args.command == "release":
            validate_release(args.root, json.loads(Path(args.manifest).read_text()), args.platform)
        elif args.command == "value":
            manifest_value(args.manifest, args.expression)
        elif args.command == "platform-value":
            platform_value(args.manifest, args.platform, args.field)
        elif args.command == "sha256":
            sha256_file(args.path)
        elif args.command == "size":
            file_size(args.path)
        elif args.command == "extract":
            extract_archive(args.archive, args.destination, args.platform)
        elif args.command == "entitlements":
            validate_entitlements(args.path, args.relative)
        elif args.command == "protocol":
            protocol_version(args.path)
        elif args.command == "roll-direction":
            repository = os.environ.get("FLEET_INSTALL_FLOTILLA_REPOSITORY", FLOTILLA_REPOSITORY)
            print(*compare_revisions(repository, args.live, args.incoming, "flotilla"))
    except (AncestryError, OSError, json.JSONDecodeError, tarfile.TarError, KeyError, ValidationError) as error:
        parser.exit(1, f"generation validation: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
