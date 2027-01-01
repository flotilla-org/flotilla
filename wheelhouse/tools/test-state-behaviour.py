#!/usr/bin/env python3
"""Check restart behaviour against golden logical-state snapshots.

Compiles native/src/uishell/tests/state_behaviour.c into the production amalgamation
(entry point replaced, headless WM/renderer/fonts, real core and Cleat),
runs its scenario, and compares the logical state before and after an
in-process restart with the goldens in native/src/uishell/tests/state_behaviour/.
It runs the scenario again as two processes, the second a fresh launch
against the files the first saved when it quit, and checks that restart
opens to the same golden after-restart state, every workspace keeping its
Workspace ID.

The after-restart golden is the restarted state with each line that differs
from before the restart preceded by a comment naming the known loss and
where it is decided (docs/roadmap.md, "State model migration"). A difference
no known loss explains fails the test, as does any golden diff.
Its subscriptions part runs a stand-in for flotillad (binnacle's fake
tables, started by the scenario as --fake_flotillad) for the subscription to
Flotilla's own daemon, beside one to another host's Tender publication
with no Tender running, and one an older Dashboard saved with a daemon
reached over ssh, and keeps their rows, as the logical state shows them at each stage, in
subscriptions.txt.

`buck2 test //wheelhouse:state-behaviour` builds the harness and runs this. To rewrite the
goldens after an intended change, build the harness and run it here:

    buck2 build --materializations all //wheelhouse:state-behaviour-harness --out /tmp/harness
    buck2 build --materializations all //binnacle:binnacle-testkit-bin-fake-tables --out /tmp/fake-tables
    tools/test-state-behaviour.py --binary /tmp/harness --fake-tables /tmp/fake-tables --update-goldens
"""
import argparse
import difflib
import json
import os
import re
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / 'build'
GOLDENS = ROOT / 'native/src/uishell/tests/state_behaviour'
parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument('--binary', type=Path, required=True, help='the compiled harness (//wheelhouse:state-behaviour-harness)')
parser.add_argument('--fake-tables', type=Path, required=True, help="binnacle-testkit's fake-tables binary")
parser.add_argument('--update-goldens', action='store_true', help='rewrite the goldens from this run')
args = parser.parse_args()
BUILD.mkdir(exist_ok=True)
binary = args.binary.resolve()

# A stand-in for flotillad: binnacle's fake tables serving project "fleet",
# its convoy and the convoy's agent session, described as flotillad
# describes them. The scenario starts it on a socket (its first argument)
# and stops it.
def described(fields, key, kind, facets=(), parent=None, titles={}):
    schema = {'fields': [{'name': name, 'type': 'string', 'roles': roles} | ({'title': titles[name]} if name in titles else {})
                         for name, roles in fields],
              'primaryKey': key, 'subject': {'kind': kind, 'field': 'address'}, 'facets': list(facets)}
    if parent:
        schema['foreignKeys'] = [{'fields': [parent[0]], 'reference': {'resource': parent[1], 'fields': ['metadata.name']},
                                  'relation': 'parent'}]
    return schema


def inbox_schema():
    roles = {'title': ['caption'], 'kind': ['badge'], 'body': ['body'], 'at': ['time', 'past']}
    schema = described([(name, roles.get(name, [])) for name in ('address', 'to', 'state', 'title', 'kind', 'body', 'at')],
                       ['address'], 'message')
    for field in schema['fields']:
        field['sortable'] = field['name'] in ('state', 'at')
        if field['name'] in ('to', 'state'):
            field['whereOperators'] = ['==']
        if field['name'] == 'at':
            field['type'] = 'datetime'
    return schema


def crew_schema():
    return {'fields': [{'name': 'address', 'type': 'string', 'whereOperators': ['==']}, {'name': 'role', 'type': 'string', 'roles': ['caption']},
                       {'name': 'convoy', 'type': 'string'}, {'name': 'message_verb', 'type': 'string', 'roles': ['message']}],
            'primaryKey': ['address'],
            'about': [{'kind': 'convoy', 'field': 'convoy', 'fills': {'role': {'field': 'address', 'segment': 'role'}}}]}


def crew_row(role, verb):
    return {'address': f'project:fleet/convoy:c1%231/role:{role}', 'role': role, 'convoy': 'project:fleet/convoy:c1%231', 'message_verb': verb}


def rows_of(rows, keys):
    kinds = {bool: 'boolean', list: 'array', str: 'string'}
    return ({'fields': [{'name': name, 'type': kinds[type(value)]} | ({'items': {'type': 'string'}} if type(value) is list else {})
                        for name, value in rows[0].items()], 'primaryKey': keys}, rows)


def verb(name, label, **more):
    return {'name': name, 'subject': name.split('.')[0].replace('crew', 'convoy'), 'label': label, 'help': '', 'confirm': '', 'default': False,
            'effect': 'write', 'idempotent': True, 'picks': 'one', 'when': [], 'person_when': [], 'reads': [], 'source': 'builtin',
            'crew_only': False} | more


def parameter(verb, name, kind, required):
    return {'verb': verb, 'name': name, 'label': name, 'type': kind, 'required': required, 'options': []}


def inbox_row(name, to, state, title, at):
    return {'address': f'message:{name}', 'to': to, 'state': state, 'title': title, 'kind': 'question',
            'body': f'{title}\n\nThe rest of {name}.', 'at': at}


SESSION_SHELL = {'recipe': 'command', 'label': 'Attach', 'presentation': 'terminal', 'argv': ['sh', '-c', "printf 'Fleet session\\n'; exec /bin/sh"]}
FLOTILLAD_TABLES = {
    'projects': (described([('metadata.name', []), ('spec.display_name', ['caption']), ('address', [])], ['metadata.name'], 'project'),
                 [{'metadata.name': 'fleet', 'spec.display_name': 'Fleet', 'address': 'project:fleet'}]),
    'convoys': (described([('metadata.name', []), ('spec.project_ref', []), ('spec.role', ['caption']), ('status.phase', ['state']),
                           ('address', [])], ['metadata.name'], 'convoy', parent=('spec.project_ref', 'projects')),
                [{'metadata.name': 'c1', 'spec.project_ref': 'fleet', 'spec.role': 'coder', 'status.phase': 'Active',
                  'address': 'project:fleet/convoy:c1'}]),
    'agent_session': (described([('resource.home', ['key']), ('resource.name', ['key']), ('convoy', []), ('role', ['caption']),
                                 ('state', ['state']), ('inbox', ['inbox']), ('address', [])], ['resource.home', 'resource.name'], 'session',
                                facets=[SESSION_SHELL], parent=('convoy', 'convoys')),
                      [{'resource.home': 'feta', 'resource.name': 's1', 'convoy': 'c1', 'role': 'coder', 'state': 'Live',
                        'inbox': 'project:fleet/convoy:c1%231/role:coder', 'address': 'host:feta/convoy:c1/role:coder/session:s1'}]),
    # No provider reads this one: a table View opens it.
    'harbours': (described([('name', ['caption']), ('notes', []), ('address', [])], ['name'], 'harbour',
                            titles={'name': 'Name', 'notes': 'Notes'}),
                 [{'name': 'Leith', 'notes': 'Deep water', 'address': 'harbour:leith'},
                  {'name': 'Troon', 'notes': 'Tidal', 'address': 'harbour:troon'}]),
    'berths': ({'fields': [{'name': 'number', 'type': 'string', 'roles': ['caption']}, {'name': 'notes', 'type': 'string'},
                           {'name': 'harbour', 'type': 'string', 'whereOperators': ['==']}, {'name': 'address', 'type': 'string'}],
                'primaryKey': ['number'], 'subject': {'kind': 'berth', 'field': 'address'}},
               [{'number': number, 'notes': notes, 'harbour': f'harbour:{harbour}', 'address': f'berth:{number}'}
                for number, notes, harbour in (('1', 'By the lock', 'leith'), ('2', 'The long one', 'leith'), ('3', 'Dries out', 'troon'))]),
    # Read by what lists what waits, for whom.
    'inbox': (inbox_schema(), [inbox_row('ropes', 'person:me', 'waiting', 'Which rope?', '2020-01-03T00:00:00Z'),
                               inbox_row('crew', 'person:me', 'waiting', 'A tide table?', '2020-01-02T00:00:00Z'),
                               inbox_row('paint', 'person:me', 'waiting', 'Blue or green?', '2020-01-01T00:00:00Z'),
                               inbox_row('charts', 'project:fleet/convoy:c1%231/role:coder', 'waiting', 'Which chart?', '2020-01-01T00:00:00Z'),
                               inbox_row('flags', 'person:me', 'over', 'Which flag?', '2020-01-04T00:00:00Z')]),
    # Whom those are, and what sends each a message: one is refused, and one takes none.
    'crew': (crew_schema(), [crew_row('coder', 'crew.tell'), crew_row('reviewer', 'crew.refuse'), crew_row('pilot', None)]),
    'verbs': rows_of([verb('crew.tell', 'Tell'), verb('crew.refuse', 'Refuse')], ['name']),
    'verbs_params': rows_of([parameter(name, *field) for name in ('crew.tell', 'crew.refuse')
                             for field in (('role', 'string', False), ('text', 'text', True))], ['verb', 'name']),
}
fake_tables = args.fake_tables.resolve()

# A fresh user file and Dashboard each run: the scenario starts from a first
# launch, with the Dashboard directory given as --dashboard gives it.
run_dir = BUILD / 'state_behaviour_run'
shutil.rmtree(run_dir, ignore_errors=True)
run_dir.mkdir()
# It hangs up on the first connection before it serves, so that Wheelhouse's
# request is written to a closed connection (flotilla#5249).
hang_up = run_dir / 'hang_up.py'
hang_up.write_text('''import os, socket, sys
with socket.socket(socket.AF_UNIX) as listener:
    listener.bind(sys.argv[1])
    listener.listen()
    listener.accept()[0].close()
os.unlink(sys.argv[1])
''')


def stand_in(name, tables, answers, steps=None):
    """A script serving `tables` that answers each verb: done, or why not. It
    takes changes from the named pipe `steps`."""
    fixtures = run_dir / name
    fixtures.mkdir()
    for table, (schema, rows) in tables.items():
        (fixtures / f'rows-{table}.ndjson').write_text(json.dumps({'type': 'table', 'schema': schema}) + '\n' +
                                                        json.dumps({'type': 'rows', 'rows': rows}) + '\n')
    script = run_dir / f'{name}.sh'
    script.write_text('#!/bin/sh\n' + shlex.join([sys.executable, str(hang_up)]) + ' "$1" || exit\n' +
                      'exec ' + shlex.join([str(fake_tables), '--person', 'person:me',
                                           *(arg for answer in answers for arg in ('--answer', answer)), *(['--stdin'] if steps else []), '--socket']) + ' "$1" ' +
                      ' '.join('--fixture ' + shlex.quote(str(path)) for path in sorted(fixtures.iterdir())) +
                      (f' 0<>{shlex.quote(str(steps))}' if steps else '') + '\n')
    script.chmod(0o755)
    return script


flotillad = stand_in('flotillad', FLOTILLAD_TABLES, ['crew.tell:', 'crew.refuse:nobody reads it'])


# Unix socket paths are short; a private directory of its own holds the
# local endpoint's name, which subscriptions' endpoints are named after.
def run_scenario(directory, *phase, flotillad=flotillad):
    with tempfile.TemporaryDirectory(prefix='wh-sb-', dir='/tmp') as sockets:
        subprocess.run([str(binary), '--async_thread_count:1', '--state_dir:'+str(directory),
                        '--user:'+str(directory/'user.wheelhouse'), '--dashboard:'+str(directory/'dashboard-a'),
                        '--andamento_socket:'+sockets+'/local.sock', '--fake_flotillad:'+str(flotillad), *phase],
                       cwd=ROOT, check=True, timeout=90, env={**os.environ, 'STATE_BEHAVIOUR_DIR': str(directory)})


run_scenario(run_dir)
before = (run_dir/'before_restart.txt').read_text().splitlines()
after = (run_dir/'after_restart.txt').read_text().splitlines()

# The same restart across processes: one runs the scenario to its restart
# and quits; a fresh one opens the files it left. Nothing in memory
# survives, so the state it opens with is what was saved.
fresh_dir = BUILD / 'state_behaviour_fresh'
shutil.rmtree(fresh_dir, ignore_errors=True)
fresh_dir.mkdir()
run_scenario(fresh_dir, '--state_phase:save')
run_scenario(fresh_dir, '--state_phase:restart')
fresh_before = (fresh_dir/'before_restart.txt').read_text().splitlines()

# Views' Presentation State across a fresh-process restart: each View the
# first process gave some finds it again, at the same View Address.
views_dir = BUILD / 'state_behaviour_views'
shutil.rmtree(views_dir, ignore_errors=True)
views_dir.mkdir()
run_scenario(views_dir, '--state_phase:views_save')
run_scenario(views_dir, '--state_phase:views_restart')
fresh = (fresh_dir/'fresh_restart.txt').read_text().splitlines()

# A View that follows a table's selection, across a restart and the table's
# close.
follow_dir = BUILD / 'state_behaviour_follow'
shutil.rmtree(follow_dir, ignore_errors=True)
follow_dir.mkdir()
run_scenario(follow_dir, '--state_phase:follow')

# The inbox: its summary in the sidebar, and its workspace.
inbox_dir = BUILD / 'state_behaviour_inbox'
shutil.rmtree(inbox_dir, ignore_errors=True)
inbox_dir.mkdir()
run_scenario(inbox_dir, '--state_phase:inbox')

# A row's menu: its owner's verbs, for convoys and for berths, which are no
# part of Wheelhouse or of flotilla.
GOING = ['.status.phase != Landed']


def going(phase):
    return (FLOTILLAD_TABLES['convoys'][0], [{'metadata.name': 'going', 'spec.project_ref': 'fleet', 'spec.role': 'Fix the pump',
                                              'status.phase': phase, 'address': 'project:fleet/convoy:going'}])


def letters(count):
    schema = inbox_schema()
    schema['fields'].append({'name': 'convoy', 'type': 'string'})
    schema['about'] = [{'kind': 'convoy', 'field': 'convoy'}]
    return (schema, [inbox_row(f'q{i:02}', 'person:me', 'waiting', f'Question {i}', f'2020-01-{i:02}T00:00:00Z') | {'convoy': 'project:fleet/convoy:going'}
                     for i in range(1, count + 1)])


HARBOUR_TABLES = {
    'projects': FLOTILLAD_TABLES['projects'],
    # The rows of a section, which no provider reads as subjects.
    'inbox': letters(14),
    'convoys': going('Active'),
    'berths': (described([('name', ['caption']), ('project', []), ('state', ['state']), ('address', [])], ['name'], 'berth',
                         parent=('project', 'projects')),
               [{'name': 'North berth', 'project': 'fleet', 'state': 'Free', 'address': 'project:fleet/berth:north'}]),
    'verbs': rows_of([verb('convoy.halt', 'Halt', effect='destructive', confirm='Halt {metadata.name}? Its crew stops.',
                           help='Stops the crew at once', person_when=GOING),
                      verb('convoy.rename', 'Rename', help='Gives it another title', person_when=GOING),
                      verb('message.answer', 'Answer', help='Says what you decided', person_when=['.kind == question']),
                      verb('message.shred', 'Shred'),
                      verb('message.relaunch', 'Relaunch', when=['.kind == crash']),
                      verb('berth.dredge', 'Dredge', when=['.state == Free']),
                      verb('berth.salvage', 'Salvage', when=['.state == Sunk']),
                      verb('berth.scuttle', 'Scuttle', effect='destructive', help='Sinks what is moored there')], ['name']),
    'verbs_params': rows_of([parameter('convoy.rename', 'title', 'string', True) | {'label': 'Title'},
                             parameter('message.answer', 'text', 'text', True) | {'label': 'Your answer'}], ['verb', 'name']),
}
menu_dir = BUILD / 'state_behaviour_row_menu'
shutil.rmtree(menu_dir, ignore_errors=True)
menu_dir.mkdir()
run_scenario(menu_dir, '--state_phase:row_menu', '--later_flotillad:'+str(stand_in('later', HARBOUR_TABLES | {'convoys': going('Landed'), 'inbox': letters(13)}, [])),
             flotillad=stand_in('harbour', HARBOUR_TABLES, ['convoy.halt:the tide is out', 'convoy.rename:', 'berth.dredge:', 'message.shred:', 'message.answer:nobody waits for it']))

# Home, its fleet changing under it.
HOME_CONVOYS = described([('metadata.name', []), ('metadata.creationTimestamp', ['time']), ('spec.project_ref', []), ('spec.title', ['caption']),
                          ('status.phase', ['state']), ('crew.stalled', []), ('address', [])], ['metadata.name'], 'convoy',
                         parent=('spec.project_ref', 'projects'), titles={'crew.stalled': 'Crew stalled'})
for described_field in HOME_CONVOYS['fields']:
    described_field |= {'metadata.creationTimestamp': {'type': 'datetime', 'sortable': True}, 'crew.stalled': {'type': 'boolean', 'sortable': True},
                        'status.phase': {'whereOperators': ['==', 'in']}}.get(described_field['name'], {})


def home_convoy(name, title, created, phase='Active', stalled=False):
    return {'metadata.name': name, 'metadata.creationTimestamp': created, 'spec.project_ref': 'fleet', 'spec.title': title,
            'status.phase': phase, 'crew.stalled': stalled, 'address': f'project:fleet/convoy:{name}'}


HOME_TABLES = {
    'projects': FLOTILLAD_TABLES['projects'],
    'convoys': (HOME_CONVOYS, [home_convoy('mast', 'Rig the mast', '2026-12-30T00:00:00Z'), home_convoy('leak', 'Stop the leak', '2026-12-01T00:00:00Z', stalled=True),
                               home_convoy('hull', 'Painted the hull', '2026-12-29T00:00:00Z', 'Landed')]),
    'convoy_subjects': ({'fields': [{'name': name, 'type': 'string', 'roles': ['caption'] if name == 'reference' else []}
                                    for name in ('convoy', 'position', 'subject', 'reference')],
                         'primaryKey': ['convoy', 'position'], 'subject': {'field': 'subject'},
                         'foreignKeys': [{'fields': ['convoy'], 'reference': {'resource': 'convoys', 'fields': ['metadata.name']}, 'relation': 'parent'}]},
                        [{'convoy': 'mast', 'position': '1', 'subject': 'repo:fleet/boat/cr:41', 'reference': 'fleet/boat!41'}]),
    'inbox': (inbox_schema(), [inbox_row('rope', 'person:me', 'waiting', 'Which rope?', '2026-07-28T10:00:00Z'),
                               inbox_row('cook', 'person:cook', 'waiting', 'For the cook', '2026-07-28T11:00:00Z')]),
    'verbs': rows_of([verb('message.answer', 'Answer'), verb('message.set-aside', 'Set aside')], ['name']),
    'verbs_params': rows_of([parameter('message.answer', 'text', 'text', True) | {'label': 'Your answer'}], ['verb', 'name']),
}
home_dir = BUILD / 'state_behaviour_home'
shutil.rmtree(home_dir, ignore_errors=True)
home_dir.mkdir()
home_steps = home_dir / 'steps'
os.mkfifo(home_steps)
run_scenario(home_dir, '--state_phase:home', '--home_steps:'+str(home_steps),
             flotillad=stand_in('home', HOME_TABLES, ['message.set-aside:the tide is out', 'message.answer:'], home_steps))

# A profile main wrote before the core kept workspaces' Life (#631): its
# `save` phase's files, given `lives_with` on two workspaces (one with
# `lives_in` too), with a `detached_workspace` node and `lives_in` already,
# and records without Life. It must open to the state main opens it with
# (main_profile.txt, written by main's build of this harness, not by
# --update-goldens), and is saved without `lives_in` or `lives_with`.
migrate_dir = BUILD / 'state_behaviour_migrate'
shutil.rmtree(migrate_dir, ignore_errors=True)
shutil.copytree(GOLDENS/'main_profile', migrate_dir)
run_scenario(migrate_dir, '--state_phase:migrate')
migrated = (migrate_dir/'migrated.txt').read_text().splitlines()
opened_by_main = [line for line in (GOLDENS/'main_profile.txt').read_text().splitlines() if not line.startswith('#')]
if migrated != opened_by_main:
    sys.stderr.writelines(difflib.unified_diff([l+'\n' for l in opened_by_main], [l+'\n' for l in migrated],
                                               'as main opens it', 'as this build opens it'))
    print('A profile from main opens differently.', file=sys.stderr)
    sys.exit(1)
saved = ''.join(path.read_text() for path in (migrate_dir/'presentation').iterdir())
if 'lives_in' in saved or 'lives_with' in saved:
    print('A profile from main is saved with lives_in or lives_with.', file=sys.stderr)
    sys.exit(1)

# Known losses across a restart today, and what ends each.
# A subject no producer reports is drawn from its workspace record, which
# keeps its label, whether it ended, and the facts placement reads; a status
# it had is not among them (andamento#151, "Decisions").
STATUS = re.compile(r'^(\s*row \S+ .*) status="[^"]*"$')
# A subject's primary tab is titled live, by its entity's name, which its
# provider gives again after a restart; later also by its program's title
# (OSC 0/2, wheelhouse#288). A restart with no provider yet shows no title.
LIVE_TITLE = re.compile(r'^(\s*tab \S+) "[^"]*"( view=workspace:"primary" .*)$')


def changed_pair(old, new):
    """Why `old` became `new` across the restart, or None."""
    match = STATUS.match(old)
    if match and match.group(1) == new:
        return ('the status of a subject no producer reports is not recorded (its record keeps the facts placement '
                'reads, andamento#151); was %s' % old.strip())
    match = LIVE_TITLE.match(old)
    if match and match.group(1) + match.group(2) == new:
        return ('a primary tab\'s title is live, its entity\'s name until its program titles it (wheelhouse#288), '
                'and comes back when its provider reports; was %s' % old.strip())
    return None


def comment(line, text):
    return line[:len(line)-len(line.lstrip())] + '# ' + text


annotated, unexplained = [], []
for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, before, after, autojunk=False).get_opcodes():
    olds, news = before[i1:i2], after[j1:j2]
    if op == 'equal':
        annotated += news
        continue
    if op == 'replace' and len(olds) == len(news):
        # Lines changed in place: why, above each new form.
        gone, came = [], [changed_pair(o, n) for o, n in zip(olds, news)]
    else:
        # Lines that went are noted where they were; lines that came, above
        # themselves. No known loss explains either.
        gone, came = [None]*len(olds), [None]*len(news)
    if not all(gone + came):
        unexplained.append('\n'.join(['-' + o for o in olds] + ['+' + n for n in news]))
    annotated += [comment(o, why or 'unexplained change') for o, why in zip(olds, gone)]
    for n, why in zip(news, came):
        annotated += [comment(n, why or 'unexplained change'), n]

HEADER = ('# Generated by tools/test-state-behaviour.py --update-goldens from the logical state\n'
          '# (native/src/uishell/uishell_logical_state.c) %s.\n')
# Each subscriptions stage: the Dashboard's subscriptions, and the rows and
# workspaces of a subscription's entities.
SUBSCRIPTION_STAGES = [
    ('subscriptions_two.txt', "Flotilla's own daemon's tables read, and another host's publication waiting for Tender; a session opened"),
    ('subscriptions_stale.txt', 'flotillad down: its rows kept, stale'),
    ('subscriptions_fresh.txt', 'flotillad back: its tables read again'),
    ('subscriptions_restarted.txt', 'after a restart: both reconnected from the Dashboard, and one saved over ssh not read'),
    ('subscriptions_removed.txt', 'the default removed: its facts retracted, its open workspace kept'),
]
subscriptions = []
for name, title in SUBSCRIPTION_STAGES:
    subscriptions.append('## ' + title)
    subscriptions += [line for line in (run_dir/name).read_text().splitlines()
                      if line.lstrip().startswith('subscription') or ' provider=' in line]
golden_text = {
    'before_restart.txt': HEADER % 'after the scenario in native/src/uishell/tests/state_behaviour.c' + '\n'.join(before) + '\n',
    'after_restart.txt': HEADER % 'after restarting; "#" lines name what the restart lost and why' +
                         '\n'.join(annotated) + '\n',
    'subscriptions.txt': HEADER % 'at each stage of the subscriptions scenario: subscriptions, and lines naming a provider' +
                         '\n'.join(subscriptions) + '\n',
}
if unexplained:
    print('Restart changed state in ways no known loss explains:\n\n' + '\n\n'.join(unexplained), file=sys.stderr)
    sys.exit(1)
# A fresh process restarts to the golden after-restart state (its lines
# less the comments naming losses), from the same state before.
expected_after = after if args.update_goldens else [
    line for line in (GOLDENS/'after_restart.txt').read_text().splitlines() if not line.lstrip().startswith('#')]
for name, got, want in [('before the fresh-process restart', fresh_before, before),
                        ('after the fresh-process restart', fresh, expected_after)]:
    if got != want:
        sys.stderr.writelines(difflib.unified_diff([l+'\n' for l in want], [l+'\n' for l in got],
                                                   'expected', 'state ' + name))
        print('Logical state %s differs from the in-process run\'s.' % name, file=sys.stderr)
        sys.exit(1)
if args.update_goldens:
    GOLDENS.mkdir(parents=True, exist_ok=True)
    for name, text in golden_text.items():
        (GOLDENS/name).write_text(text)
    print('Updated goldens in %s' % GOLDENS.relative_to(ROOT))
    sys.exit(0)
failed = False
for name, text in golden_text.items():
    golden = GOLDENS/name
    expected = golden.read_text() if golden.exists() else ''
    if expected != text:
        failed = True
        sys.stderr.writelines(difflib.unified_diff(expected.splitlines(True), text.splitlines(True),
                                                   str(golden.relative_to(ROOT)), 'this run'))
if failed:
    print('Logical state differs from the goldens; if intended, rerun with --update-goldens.', file=sys.stderr)
    sys.exit(1)
print('State behaviour goldens match')
