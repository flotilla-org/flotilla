#!/usr/bin/env python3
"""Home in the app itself (docs/design/home.md), over a served test fleet: what
it opens to, and its two layouts as the tool strip switches them. What its parts
say and do as the fleet changes is in native/src/uishell/tests/home.c.

Run with WHEELHOUSE_TEST_BINARY set to the native binary and FAKE_TABLES to
binnacle-testkit's fake-tables, under X. With PICTURES set to a directory, it
also writes pictures there: both layouts, wide and narrow, dark and light; with an
empty part; and with no fleet.
"""
import json
import os
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from served_app import ServedApp, field

# What the start box asks: it offers two kinds of work.
FLOTILLA = r'''#!/bin/sh
cat <<PREVIEW
{"ready": true, "refusals": [], "fields": [
  {"name": "project", "label": "Project", "value": "wheelhouse", "source": {"kind": "fleet"},
   "options": [{"value": "wheelhouse", "label": "Wheelhouse"}, {"value": "flotilla", "label": "Flotilla"}]},
  {"name": "workflow", "label": "Task", "value": "task", "source": {"kind": "builtin"},
   "options": [{"value": "task", "label": "Do a job", "prompt": "What should it do?", "offered": true},
               {"value": "talk", "label": "Talk", "prompt": "What about?", "offered": true}]},
  {"name": "harness", "role": "worker", "capability": "code", "label": "Harness", "value": "codex", "source": {"kind": "builtin"},
   "options": [{"value": "codex"}, {"value": "claude-code"}]}]}
PREVIEW
'''
KINDS = {bool: 'boolean', list: 'array', str: 'string'}


def sortable(name, *roles, kind='string', title=None, where=()):
    return field(name, title, roles, kind) | {'sortable': True, 'constraints': {'required': False}, 'whereOperators': list(where)}


def convoy(name, title, project, phase='Active', stalled=False, created='2026-12-30T09:00:00Z'):
    return {'metadata.name': name, 'metadata.creationTimestamp': created, 'spec.project_ref': project, 'spec.title': title,
            'status.phase': phase, 'crew.stalled': stalled, 'address': f'project:{project}/convoy:{name}'}


def message(name, title, place, kind='message', state='waiting', at='2026-12-31T08:00:00Z'):
    return {'address': f'message:{name}', 'to': 'person:me', 'state': state, 'kind': kind, 'title': title, 'place': place,
            'body': title, 'at': at}


def request(convoy, number):
    address = f'repo:flotilla-org/flotilla/cr:{number}'
    return {'convoy': convoy, 'position': str(number), 'subject': address, 'reference': f'flotilla-org/flotilla!{number}'}


def issue(convoy, number):
    address = f'repo:flotilla-org/flotilla/issue:{number}'
    return {'convoy': convoy, 'position': str(-number), 'subject': address, 'reference': f'flotilla-org/flotilla#{number}'}


def verb(name, label):
    return {'name': name, 'subject': 'message', 'label': label, 'help': '', 'confirm': '', 'default': False, 'effect': 'write',
            'idempotent': True, 'picks': 'one', 'when': [], 'person_when': [], 'reads': [], 'source': 'builtin', 'crew_only': False}


def listed(rows, key):
    fields = [{'name': name, 'type': KINDS[type(value)]} | ({'items': {'type': 'string'}} if isinstance(value, list) else {})
              for name, value in rows[0].items()]
    return {'fields': fields, 'primaryKey': key}, rows


def fleet(messages, convoys, requests=()):
    parent = {'fields': ['spec.project_ref'], 'reference': {'resource': 'projects', 'fields': ['metadata.name']}, 'relation': 'parent'}
    about = {'fields': ['convoy'], 'reference': {'resource': 'convoys', 'fields': ['metadata.name']}, 'relation': 'parent'}
    return {
        'projects': ({'fields': [field('metadata.name'), field('spec.display_name', roles=['caption']), field('address')],
                      'primaryKey': ['metadata.name'], 'subject': {'kind': 'project', 'field': 'address'}},
                     [{'metadata.name': name, 'spec.display_name': name.title(), 'address': f'project:{name}'} for name in ('flotilla', 'wheelhouse')]),
        'convoys': ({'fields': [field('metadata.name'), sortable('metadata.creationTimestamp', 'time', kind='datetime'), field('spec.project_ref'),
                                field('spec.title', roles=['caption']), sortable('status.phase', 'state', where=['==', 'in']),
                                sortable('crew.stalled', kind='boolean', title='Crew stalled'), field('address')],
                     'primaryKey': ['metadata.name'], 'subject': {'kind': 'convoy', 'field': 'address'}, 'foreignKeys': [parent]}, list(convoys)),
        'convoy_subjects': ({'fields': [field('convoy'), field('position'), field('subject'), field('reference', roles=['caption'])],
                             'primaryKey': ['convoy', 'position'], 'subject': {'field': 'subject'}, 'foreignKeys': [about]}, list(requests)),
        'inbox': ({'fields': [field('address'), field('to', where=True), sortable('state', where=['==']), field('kind', roles=['badge']),
                              field('title', roles=['caption']), field('place', roles=['place']), field('body', roles=['body']),
                              sortable('at', 'time', 'past', kind='datetime')],
                   'primaryKey': ['address'], 'subject': {'kind': 'message', 'field': 'address'}}, list(messages)),
        'verbs': listed([verb('message.answer', 'Answer'), verb('message.set-aside', 'Set aside')], ['name']),
        'verbs_params': listed([{'verb': 'message.answer', 'name': 'text', 'label': 'Your answer', 'type': 'text', 'required': True, 'options': []}],
                               ['verb', 'name']),
    }


MESSAGES = [
    message('rope', 'Which of the two ropes should it use for the mainsail?', 'Rig the new mast', 'question'),
    message('tide', 'A tide table for the harbour is ready to read', 'Tide tables', at='2026-12-31T07:00:00Z'),
]
CONVOYS = [
    convoy('mast', 'Rig the new mast', 'wheelhouse', created='2026-12-31T06:00:00Z'),
    convoy('tides', 'Tide tables', 'flotilla', created='2026-12-30T06:00:00Z'),
    convoy('charts', 'Redraw the charts of the eastern approaches, with the wrecks that were found this year', 'flotilla', 'Landing',
           created='2026-12-29T06:00:00Z'),
    convoy('pump', 'The bilge pump stops when it is needed most', 'wheelhouse', stalled=True, created='2026-12-28T06:00:00Z'),
    convoy('done', 'Painted the hull', 'wheelhouse', 'Landed'),
]
REQUESTS = [request('mast', 41), request('mast', 42), issue('mast', 7), issue('tides', 12), request('charts', 7)]


PARTS = ('start', 'waiting', 'running')


class Home(ServedApp):
    def start(self, tables, opens=True, **how):
        bin = Path(self.dir.name) / 'bin'
        bin.mkdir()
        (bin / 'flotilla').write_text(FLOTILLA if tables is not None else "#!/bin/sh\necho 'error: no fleet is set up' >&2\nexit 1\n")
        (bin / 'flotilla').chmod(0o755)
        path = os.environ['PATH']
        self.addCleanup(os.environ.__setitem__, 'PATH', path)
        os.environ['PATH'] = f'{bin}:{path}'
        self.open(self.serve(tables) if tables is not None else None, **how)
        if opens:
            self.invoke('open_home')

    def shown(self):
        """The name of the workspace shown, and where each part of it is."""
        nodes = self.nodes()
        views = {n['id'].rsplit('/view/t:', 1)[1]: n['bounds'] for n in nodes if '/view/t:' in n['id']}
        return next((n['name'] for n in nodes if n['kind'] == 'workspace'), None), views

    def parts(self, what, holds):
        """The parts once Home shows all three and `holds` of them."""
        def found():
            name, views = self.shown()
            return name == 'Home' and set(views) == set(PARTS) and holds(*(views[part] for part in PARTS)) and views
        return self.until(what, found)

    def reading(self):
        return self.parts('one column', lambda start, waiting, running: start['x'] == waiting['x'] == running['x'] and
                          start['y'] < waiting['y'] < running['y'])

    def strip(self):
        """What the tool strip lists, without where the keys are."""
        return [n['name'] for n in self.entries()]

    def keyed(self):
        return next((n['name'] for n in self.entries() if 'focused' in n.get('state', [])), '')

    def reach_layout(self):
        """Takes the keys to the tool strip's entry for the layout."""
        self.invoke('focus_tool_strip')
        self.until('the keys in the strip', self.keyed)
        for _ in range(len(self.strip())):
            if self.keyed().endswith(', Layout'):
                break
            was = self.keyed()
            self.screen.key('Down')
            self.until('the next entry', lambda: self.keyed() != was)

    def choose_layout(self, name, *keys):
        """Chooses from the tool strip's menu of layouts, which `keys` go
        along. It opens on the one chosen last."""
        self.reach_layout()
        self.screen.key('Return')
        self.until('the menu, which takes the keys', lambda: not self.keyed())
        for key in (*keys, 'Return'):
            self.screen.key(key)
        self.until('the keys back in the strip', lambda: self.keyed() == name + ', Layout')
        self.screen.key('Escape')

    def look(self, width, theme):
        self.start(fleet(MESSAGES, CONVOYS, REQUESTS), size=(width, 950), user='theme: "Default (%s)"\n' % theme.title())
        name = '%s-%s' % ('wide' if width > 1000 else 'narrow', theme)
        self.reading()
        self.assertEqual(self.strip(), ['Start, Views', 'Waiting, Views', 'Running, Views', 'Reading, Layout'])
        self.screen.move(width - 20, 900)
        self.pictures('reading-' + name)
        self.choose_layout('Running', 'Down', 'Down')
        self.parts('the cards large, the rest beside them', lambda start, waiting, running: running['x'] < start['x'] == waiting['x'] and
                   running['width'] > start['width'] and start['y'] < waiting['y'])
        self.screen.move(width - 20, 900)
        self.pictures('running-' + name)
        self.choose_layout('Reading', 'Up')
        self.reading()

    def test_wide_dark(self):
        self.look(1500, 'dark')

    def test_wide_light(self):
        self.look(1500, 'light')

    def test_narrow_dark(self):
        self.look(900, 'dark')

    def test_narrow_light(self):
        self.look(900, 'light')

    def test_a_window_with_no_bounds_yet_is_waited_for(self):
        self.start(None, size=(1100, 800))
        self.reading()
        # The next answer is as it is before the window's camera has been still.
        ask, bare = self.ask, []

        def unplaced_once(method, target, body=None):
            status, kind, answer = ask(method, target, body)
            if target == '/v1/observed/placement' and not bare:
                answer = json.dumps(json.loads(answer, object_hook=lambda node: {k: v for k, v in node.items() if k != 'bounds'})).encode()
                bare.append(answer)
            return status, kind, answer
        self.ask = unplaced_once
        self.reading()
        self.assertIn(b'/view/t:start', bare[0])

    def test_each_arrow_in_one_frame_moves_the_menu(self):
        self.start(None, size=(1100, 800))
        self.reading()
        self.reach_layout()
        self.screen.key('Return')
        self.until('the menu, which takes the keys', lambda: not self.keyed())
        self.keys_at_once('Down', 'Down', 'Return')
        self.until('the second layout, and the keys back in the strip', lambda: self.keyed() == 'Running, Layout')

    def test_keys_right_after_return_go_to_the_menu_it_opens(self):
        self.start(None, size=(1100, 800))
        self.reading()
        self.reach_layout()
        self.keys_at_once('Return', 'Down', 'Down', 'Return')
        self.until('the second layout, and the keys back in the strip', lambda: self.keyed() == 'Running, Layout')

    def test_an_arrow_after_return_leaves_what_return_chose(self):
        self.start(None, size=(1100, 800))
        self.reading()
        self.reach_layout()
        self.keys_at_once('Return', 'Up')
        self.until('the menu, which takes the keys', lambda: not self.keyed())
        self.screen.key('Escape')
        self.until('the keys back in the strip', lambda: self.keyed() == 'Reading, Layout')

    def test_it_is_what_opens_with_nothing_to_restore(self):
        self.start(None, opens=False, restores=False)
        self.reading()
        rows = [n['name'] for n in self.nodes() if n['kind'] == 'row']
        self.assertEqual(rows, ['Home'], 'the only workspace')

    def test_what_was_left_open_is_what_opens_again(self):
        self.start(None, opens=False)
        self.until('the workspace left open', lambda: self.shown()[0] == 'Desk')
        self.assertNotIn('Home', [n.get('name') for n in self.nodes()])

    def test_an_empty_part_takes_less_room(self):
        self.start(fleet([], CONVOYS[:1]), size=(1100, 800))
        self.parts('the card', lambda start, waiting, running: waiting['height'] < running['height'] < start['height'])
        self.pictures('empty')

    def test_no_fleet(self):
        self.start(None, size=(1100, 800))
        self.reading()
        self.pictures('no-fleet')


if __name__ == '__main__':
    unittest.main()
