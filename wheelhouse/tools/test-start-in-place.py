#!/usr/bin/env python3
"""What + starts, in the app itself (docs/design/new-picker/README.md): the
workspace + opened keeps its identity and its place from Start until an agent is
up in it, and through a start that fails and is made again. What flotilla itself
serves of a start is in crates/wheelhouse-tables-http/tests/started.rs.

Run with WHEELHOUSE_TEST_BINARY set to the native binary and FAKE_TABLES to
binnacle-testkit's fake-tables, under X.
"""
import os
from pathlib import Path
import sys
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
  {"name": "workflow", "label": "Task", "value": "task", "source": {"kind": "builtin"},
   "options": [{"value": "task", "label": "Do a job", "prompt": "What should it do?", "offered": true}]}]}
PREVIEW
'''


def table(kind, caption, *fields, parent=None, key='address'):
    keys = [{'fields': [parent[0]], 'reference': {'resource': parent[1], 'fields': ['address']}, 'relation': 'parent'}] if parent else []
    return {'fields': [field('address'), field(caption, roles=['caption']), *fields], 'primaryKey': [key],
            'subject': {'kind': kind, 'field': 'address'}, 'foreignKeys': keys}


def fleet(convoy=None, session=False):
    """The project, and what was last started in it as it stands."""
    name, phase, *more = convoy or ('', '')
    address = f'project:p1/convoy:{name}'
    row = {'address': address, 'spec.title': 'Chart the harbour', 'project': 'project:p1', 'status.phase': phase,
           'host': 'feta', **dict(more)}
    agent = {'address': f'{address}/role:coder/session:s1', 'role': 'coder', 'convoy': address, 'state': 'Live'}
    return {
        'projects': (table('project', 'name'), [{'address': 'project:p1', 'name': 'Harbour'}]),
        'convoys': (table('convoy', 'spec.title', field('project'), field('status.phase', roles=['state'], where=True), field('status.message'),
                          field('readiness'), field('host'), parent=('project', 'projects')), [row] if convoy else []),
        'agent_session': (table('session', 'role', field('convoy'), field('state', roles=['state']), parent=('convoy', 'convoys')),
                          [agent] if session else []),
    }


class StartInPlace(ServedApp):
    def begin(self):
        root = Path(self.dir.name)
        self.names = root / 'names'
        self.names.touch()
        (root / 'bin').mkdir()
        (root / 'bin/flotilla').write_text(FLOTILLA.replace('%s', str(self.names)))
        (root / 'bin/flotilla').chmod(0o755)
        self.env = {'PATH': '%s:%s' % (root / 'bin', os.environ['PATH'])}
        self.open(self.serve(fleet()), restores=False)
        card = self.until('the project', lambda: self.row('Harbour'))['bounds']
        self.screen.click(card['x'] + card['width'] - 24, card['y'] + card['height']/2)
        self.plus = self.until('the + workspace', lambda: self.row('New…'))

    def row(self, called):
        return next((n for n in self.nodes() if n['kind'] == 'row' and n.get('name', '').startswith(called) and n.get('bounds')), None)

    def started(self, times):
        """The name of the start that is the `times`th."""
        return self.until('start %d' % times, lambda: len(names := self.names.read_text().split()) == times and names)[-1]

    def says(self, *now, session=False):
        """The fleet as it is once what was last started stands so."""
        self.server.terminate()
        self.server.wait(10)
        (Path(self.dir.name) / 'd.sock').unlink(missing_ok=True)
        self.serve(fleet((self.names.read_text().split()[-1], *now), session))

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
        self.previewed('--workflow=task')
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
