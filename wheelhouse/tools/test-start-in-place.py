#!/usr/bin/env python3
"""What + starts, in the app itself (docs/design/new-picker/README.md): the
workspace + opened keeps its identity and its place from Start until an agent is
up in it, and through a start that fails and is made again. What flotilla itself
serves of a start is in crates/wheelhouse-tables-http/tests/started.rs.

Run with WHEELHOUSE_TEST_BINARY set to the native binary, FAKE_TABLES to
binnacle-testkit's fake-tables and FEARNOUGHT to fearnought, under X.
"""
import http.server
import json
import os
from pathlib import Path
import shlex
import socketserver
import sys
import threading
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from served_app import ServedApp, field

# It takes every start, and notes the name of each, and what it was asked to preview.
FLOTILLA = r'''#!/bin/sh
for word in "$@"; do
  case "$word" in --name=*) echo "${word#--name=}" >> "%s"; exit 0 ;; esac
done
echo "$*" >> "%s.previewed"
cat <<PREVIEW
{"ready": true, "refusals": [], "fields": [
  {"name": "project", "label": "Project", "value": "p1", "source": {"kind": "fleet"}, "options": [{"value": "p1", "label": "Harbour"}]},
  {"name": "workflow", "label": "Task", "value": "WORKFLOW", "source": {"kind": "builtin"},
   "options": [{"value": "WORKFLOW", "label": "Do a job", "prompt": "What should it do?", "offered": true}]}]}
PREVIEW
'''

# The agent's side of a conversation: what was asked, and a few words back.
SAID = 'The harbour has two entrances. I am drawing the north one first.'
FEEDER = r'''
import json, sys
def emit(**event):
    print(json.dumps(event), flush=True)
emit(type='Hello', contract=2, capabilities={'input': True, 'modes': ['queue']})
emit(type='Hello', threadId='t1', contract=2)
for id, role, body in (('m0', 'user', 'chart it'), ('m1', 'assistant', sys.argv[1])):
    emit(type='TextMessageStart', threadId='t1', messageId=id, role=role)
    emit(type='TextMessageContent', threadId='t1', messageId=id, delta=body)
    emit(type='TextMessageEnd', threadId='t1', messageId=id)
sys.stdin.read()
'''


class Tender(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    """A stand-in for Tender's control API, which says that the agent's
    conversation is bound here."""
    daemon_threads = True

    class RequestHandlerClass(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            route = {'instance': 'ab12', 'via': None}
            body = json.dumps([{'publication': {'scope': 'vessel/v1', 'name': 'agent/p1'}, 'label': 'agent-view', 'display': '',
                                'local_endpoint': '', 'state': {'state': 'available', 'route': route}}]).encode()
            self.send_response(200)
            self.send_header('content-type', 'application/json')
            self.send_header('content-length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def address_string(self):
            return 'app'

        def log_message(self, *_):
            pass

    def __init__(self, path):
        super().__init__(str(path), self.RequestHandlerClass)


def table(kind, caption, *fields, parent=None, key='address'):
    keys = [{'fields': [parent[0]], 'reference': {'resource': parent[1], 'fields': ['address']}, 'relation': 'parent'}] if parent else []
    return {'fields': [field('address'), field(caption, roles=['caption']), *fields], 'primaryKey': [key],
            'subject': {'kind': kind, 'field': 'address'}, 'foreignKeys': keys}


def fleet(convoy=None, session=False, converses=False):
    """The project, and what was last started in it as it stands."""
    name, phase, *more = convoy or ('', '')
    address = f'project:p1/convoy:{name}'
    row = {'address': address, 'spec.title': 'Chart the harbour', 'project': 'project:p1', 'status.phase': phase,
           'host': 'feta', **dict(more)}
    agent = {'address': f'{address}/role:coder/session:s1', 'role': 'coder', 'convoy': address, 'state': 'Live'}
    conversation = {'recipe': 'agent-session', 'label': 'Conversation', 'presentation': 'conversation', 'state': 'state', 'reachable': ['Realised'],
                    'endpoint': {'scope': 'scope', 'name': 'name', 'label': 'label', 'thread': 'thread'}}
    feeder = table('process', 'session', field('state', roles=['state']), *map(field, ('scope', 'name', 'label', 'thread')))
    del feeder['subject']
    feeder |= {'foreignKeys': [{'fields': ['session'], 'reference': {'resource': 'agent_session', 'fields': ['address']}, 'relation': 'facet-of'}],
               'facets': [conversation]}
    feeds = {'address': 'p1', 'session': agent['address'], 'state': 'Realised', 'scope': 'vessel/v1', 'name': 'agent/p1',
             'label': 'agent-view', 'thread': 't1'}
    return {
        'projects': (table('project', 'name'), [{'address': 'project:p1', 'name': 'Harbour'}]),
        'convoys': (table('convoy', 'spec.title', field('project'), field('status.phase', roles=['state'], where=True), field('status.message'),
                          field('readiness'), field('host'), parent=('project', 'projects')), [row] if convoy else []),
        'agent_session': (table('session', 'role', field('convoy'), field('state', roles=['state']), parent=('convoy', 'convoys')),
                          [agent] if session else []),
        'process': (feeder, [feeds] if converses else []),
    }


class StartInPlace(ServedApp):
    def begin(self, workflow='task', env={}):
        root = Path(self.dir.name)
        self.names = root / 'names'
        self.names.touch()
        (root / 'bin').mkdir()
        (root / 'bin/flotilla').write_text(FLOTILLA.replace('%s', str(self.names)).replace('WORKFLOW', workflow))
        (root / 'bin/flotilla').chmod(0o755)
        self.workflow = workflow
        self.env = {'PATH': '%s:%s' % (root / 'bin', os.environ['PATH']), **env}
        self.open(self.serve(fleet()), restores=False)
        card = self.until('the project', lambda: self.row('Harbour'))['bounds']
        self.screen.click(card['x'] + card['width'] - 24, card['y'] + card['height']/2)
        self.plus = self.until('the + workspace', lambda: self.row('New…'))

    def row(self, called):
        return next((n for n in self.nodes() if n['kind'] == 'row' and n.get('name', '').startswith(called) and n.get('bounds')), None)

    def started(self, times):
        """The name of the start that is the `times`th."""
        return self.until('start %d' % times, lambda: len(names := self.names.read_text().split()) == times and names)[-1]

    def says(self, *now, **agent):
        """The fleet as it is once what was last started stands so."""
        self.server.terminate()
        self.server.wait(10)
        (Path(self.dir.name) / 'd.sock').unlink(missing_ok=True)
        self.serve(fleet((self.names.read_text().split()[-1], *now), **agent))

    def view(self):
        return next(n for n in self.nodes() if n['kind'] == 'view')

    def strip(self):
        return [n['name'] for n in self.entries()]

    def in_place(self, state=''):
        """Its row, which is the + workspace's, where that was."""
        def found():
            row = self.row('Chart the harbour')
            return row and row['props'].get('workspace') == self.plus['props']['workspace'] and row['bounds']['x'] == self.plus['bounds']['x'] and \
                row['bounds']['y'] == self.plus['bounds']['y'] and state in row['name'] and self.row('New…') is None and row
        return self.until('its row in place', found)

    def write(self, message):
        """Picks the one kind of work and starts it with `message`."""
        self.previewed('--project=p1')
        self.screen.click(*self.page(300, 210))
        self.previewed('--workflow=' + self.workflow)
        self.screen.click(*self.page(300, 270))
        self.screen.type(message)

        def sent():
            self.screen.key('Return')
            return self.names.read_text()
        self.until('the start', sent)

    def previewed(self, asked):
        path = Path(f'{self.names}.previewed')
        self.until('a preview', lambda: path.exists() and asked in path.read_text())

    def page(self, x, y):
        at = self.view()['bounds']
        return at['x'] + x, at['y'] + y

    def test_it_becomes_what_it_started(self):
        self.begin()
        self.write('chart it')
        self.started(1)
        self.says('Active', ('readiness', 'Provisioning'))
        self.in_place()
        starting = self.view()['id']
        self.says('Active', session=True)
        self.until('its agent, in place of the start', lambda: self.view()['id'] != starting)
        self.in_place()

    def converse(self):
        """The agent's conversation, served by fearnought where Tender would
        bind it; returns what the app is told of that."""
        root = Path(self.dir.name)
        runtime = root / 'runtime'
        (runtime / 'b').mkdir(parents=True)
        for path in (runtime, runtime / 'b'):
            path.chmod(0o700)
        tender = Tender(runtime / 'control')
        self.addCleanup(tender.server_close)
        self.addCleanup(tender.shutdown)
        threading.Thread(target=tender.serve_forever, daemon=True).start()
        (root / 'feeder.py').write_text(FEEDER)
        self.run_process([os.environ['FEARNOUGHT'], 'serve', '--socket', str(runtime / 'b/vessel%2Fv1,agent%2Fp1'),
                          '--feeder', shlex.join([sys.executable, str(root / 'feeder.py'), SAID])], root / 'fearnought.log')
        return {'TENDER_ROOT': str(root)}

    def test_a_conversation_opens_where_it_was_started(self):
        self.begin('conversation', self.converse())
        self.write('chart it')
        self.started(1)
        self.says('Active', ('readiness', 'Provisioning'))
        self.in_place()
        starting = self.view()['id']
        self.says('Active', session=True, converses=True)
        # Said of an agent whose conversation has been read; one in a terminal reports no tasks.
        self.until('its conversation', lambda: 'Tasks, Views, None yet' in self.strip())
        self.assertNotEqual(self.view()['id'], starting)
        self.in_place()
        self.pictures('conversation')

    def test_a_start_that_fails_is_made_again_in_place(self):
        self.begin()
        self.write('chart it')
        first = self.started(1)
        self.says('Failed', ('status.message', 'no such repository'))
        self.in_place('no such repository')
        self.screen.click(*self.page(300, 600))
        self.screen.key('Tab')
        self.screen.key('Return')
        self.assertNotEqual(self.started(2), first)
        self.says('Active', ('readiness', 'Provisioning'))
        self.in_place()


if __name__ == '__main__':
    unittest.main()
