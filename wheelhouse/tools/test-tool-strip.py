#!/usr/bin/env python3
"""The tool strip over a served fleet (wheelhouse#484): a convoy whose agent
waits on a person, what it lists narrow and wide, and reaching it all by the
keyboard and the pointer.

Run with WHEELHOUSE_TEST_BINARY, FAKE_TABLES (binnacle-testkit's fake-tables)
and FEARNOUGHT (the Agent View server) set to their binaries, under X. With
PICTURES set to a directory, it also writes what the strip looks like there.
"""
import json
import os
from pathlib import Path
import re
import socketserver
import sys
import threading
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from served_app import ServedApp, field

CONVOY = 'project:wheelhouse/convoy:strip'
LONG = 'The tool strip as one list, narrow or wide, with a name and an icon for every kind'
# A kind no table, template or icon here has heard of.
BUOY = 'harbour:north/buoy:7'
ISSUE = 'forge:fixture/repo:flotilla-org%2Fwheelhouse/issue:484'
AGENT_LABEL, AGENT_SCOPE = 'agent-view', 'vessel/v1'


def described(names, key, subject, **more):
    fields = [dict(field(name), roles=roles) for name, roles in names.items()]
    return {'fields': fields, 'primaryKey': [key], 'subject': subject, **more}


def parent(name, table, key='name'):
    return [{'fields': [name], 'reference': {'resource': table, 'fields': [key]}, 'relation': 'parent'}]


def session(name, role, state, badge):
    return {'name': name, 'convoy': 'strip', 'role': role, 'state': state, 'activity': badge,
            'address': 'host:feta/convoy:strip/role:%s/session:%s' % (role, name),
            'thread': 'th-' + name, 'scope': AGENT_SCOPE, 'publication': 'agent/' + name, 'label': AGENT_LABEL, 'openable': 'Realised'}


def fleet():
    conversation = {'recipe': 'agent-session', 'label': 'Conversation', 'presentation': 'conversation', 'state': 'openable', 'reachable': ['Realised'],
                    'endpoint': {'scope': 'scope', 'name': 'publication', 'label': 'label', 'thread': 'thread'}}
    return {
        'projects': (described({'name': [], 'title': ['caption'], 'state': ['state'], 'address': []}, 'name', {'kind': 'project', 'field': 'address'}),
                     [{'name': 'wheelhouse', 'title': 'Wheelhouse', 'state': 'Active', 'address': 'project:wheelhouse'}]),
        'convoys': (described({'name': [], 'project': [], 'title': ['caption'], 'state': ['state'], 'address': []}, 'name',
                              {'kind': 'convoy', 'field': 'address'}, foreignKeys=parent('project', 'projects')),
                    [{'name': 'strip', 'project': 'wheelhouse', 'title': 'Tool strip', 'state': 'Active', 'address': CONVOY}]),
        'agent_session': (described({'name': [], 'convoy': [], 'role': ['caption'], 'state': ['state'], 'activity': ['badge'], 'address': [], 'thread': [],
                                     'scope': [], 'publication': [], 'label': [], 'openable': []}, 'name',
                                    {'kind': 'session', 'field': 'address'}, foreignKeys=parent('convoy', 'convoys'), facets=[conversation]),
                          [session('s1', 'coder', 'Live', 'NeedsInput'), session('s2', 'reviewer', 'Live', 'Working')]),
        'links': (described({'convoy': [], 'subject': [], 'reference': ['caption']}, 'subject', {'field': 'subject'}, foreignKeys=parent('convoy', 'convoys')),
                  [{'convoy': 'strip', 'subject': ISSUE, 'reference': LONG}, {'convoy': 'strip', 'subject': BUOY, 'reference': 'North buoy'}]),
    }


# An agent that says what its control file does, a line at a time.
FEEDER = r'''
import json, sys, threading, time
def emit(**e):
    print(json.dumps(e), flush=True)
thread = sys.argv[1]
emit(type="Hello", contract=2, capabilities={"input": True, "modes": ["queue"]})
emit(type="Hello", threadId=thread, contract=2)
emit(type="TextMessageStart", threadId=thread, messageId="m0", role="assistant")
emit(type="TextMessageContent", threadId=thread, messageId="m0", delta="Shall I widen it?")
emit(type="TextMessageEnd", threadId=thread, messageId="m0")
def follow():
    said = 0
    while True:
        try: lines = open(sys.argv[2]).read().split("\n")[:-1]
        except OSError: lines = []
        for line in lines[said:]: emit(threadId=thread, **json.loads(line))
        said = len(lines)
        time.sleep(.05)
threading.Thread(target=follow, daemon=True).start()
for line in sys.stdin: pass
'''


def name(entry):
    """What an entry is called, without its section and what else it says."""
    return re.split(', (?:Agents|Views|Go to|Layout)\\b', entry['name'])[0]


class ToolStrip(ServedApp):
    def crew(self, user='', **more):
        """The fleet, its first agent's thread published where Tender would
        bind it, and the convoy's workspace open."""
        root = Path(self.dir.name)
        tender = root / 't'
        self.env = {'TENDER_ROOT': str(tender)}
        runtime = tender / 'runtime'
        for made in (tender, runtime, runtime / 'b'):
            made.mkdir(mode=0o700)
        (root / 'feeder.py').write_text(FEEDER)
        self.said = root / 'said'
        self.said.write_text('')
        self.run_process([os.environ['FEARNOUGHT'], 'serve', '--socket', str(runtime / 'b' / 'vessel%2Fv1,agent%2Fs1'),
                          '--feeder', ' '.join([sys.executable, str(root / 'feeder.py'), 'th-s1', str(self.said)])], root / 'agent.log')
        self.control(runtime / 'control')
        self.daemon = self.serve(fleet())
        self.open(self.daemon, user, **more)
        self.activate('convoy', CONVOY)
        self.laid_out()

    def laid_out(self):
        self.until('the strip', lambda: any(name(n) == 'coder' and 'bounds' in n for n in self.entries()))

    def control(self, path):
        """Answers each request of Tender's control API with the one Binding."""
        body = json.dumps([{'publication': {'scope': AGENT_SCOPE, 'name': 'agent/s1'}, 'label': AGENT_LABEL, 'display': '', 'local_endpoint': '',
                            'state': {'state': 'available', 'route': {'instance': 'ab12', 'via': None}}}]).encode()

        class Answer(socketserver.StreamRequestHandler):
            def handle(self):
                while self.rfile.readline().strip():
                    pass
                self.wfile.write(b'HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: %d\r\nconnection: close\r\n\r\n%s' % (len(body), body))
        server = socketserver.ThreadingUnixStreamServer(str(path), Answer)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)

    def says(self, key, snapshot):
        with open(self.said, 'a') as out:
            out.write(json.dumps({'type': 'StateSnapshot', 'key': key, 'mediaType': 'application/vnd.flotilla.%s+json' % key, 'snapshot': snapshot}) + '\n')

    def activate(self, kind, identity):
        """Opens a subject's workspace, as a click on its row does."""
        def done():
            found = next((n for n in self.nodes() if n.get('props', {}).get('entity', {}).get('id', '').startswith('project:')), None)
            provider = found['props']['entity']['provider'] if found else None
            answer = provider and self.ask('POST', '/v1/intents/apply', {'intent': 'activate', 'owner': self.windows()[0]['id'],
                                           'entity': {'provider': provider, 'kind': kind, 'id': identity}})
            return answer and answer[0] == 200
        self.until(identity, done)

    def entries(self):
        return [n for n in self.nodes() if n['kind'] == 'strip_entry']

    def names(self):
        return [name(n) for n in self.entries()]

    def entry(self, called):
        return next(n for n in self.entries() if name(n) == called)

    def strip_width(self):
        return self.entry('coder')['bounds']['width']

    def settled(self, what, read):
        """`read`'s answer once it stays the same."""
        last = []

        def same():
            last.append(read())
            return len(last) > 4 and all(x == last[-1] for x in last[-4:])
        self.until(what, same)
        return last[-1]

    def told(self):
        """The agent's thread read, which has neither document yet."""
        self.until('its thread', lambda: 'None yet' in self.entry('Tasks')['name'])

    def places(self):
        return [(name(n), n['bounds']['y']) for n in self.entries()]

    def keyed(self):
        """The entry the keys are on."""
        return next((name(n) for n in self.entries() if 'focused' in n.get('state', [])), None)

    def opened(self):
        """The Views in the workspace besides its agents'."""
        return [n['id'] for n in self.nodes() if n['kind'] == 'view' and 'role-' not in n['id']]

    def middle(self, called):
        bounds = self.entry(called)['bounds']
        return bounds['x'] + bounds['width']/2, bounds['y'] + bounds['height']/2

    def drag_edge(self, by):
        """The strip's edge, dragged `by` pixels: its rows end short of it."""
        bounds = self.entry('coder')['bounds']
        x, y = bounds['x'] + bounds['width'] + 4, 400
        self.screen.drag((x, y), (x + by, y))
        return self.settled('its width', self.strip_width)

    LISTED = ['coder', 'reviewer', 'Tasks', 'Checklist', 'Wheelhouse', LONG, 'Agents and overview']

    def test_narrow_and_wide_are_one_list_which_a_count_does_not_move(self):
        self.crew()
        self.told()
        # Each agent once, though each is a workspace of the convoy's too.
        self.assertEqual(self.names(), self.LISTED)
        self.assertEqual([n['name'] for n in self.entries()][:5], ['coder, Agents, Waiting', 'reviewer, Agents, Working', 'Tasks, Views, None yet',
                                                                    'Checklist, Views, None yet', 'Wheelhouse, Go to, Active'])
        narrow, said = self.strip_width(), [n['name'] for n in self.entries()]
        self.picture('narrow-dark')
        places = self.places()
        self.says('tasks', [{'id': str(i), 'kind': 'shell', 'title': 'Task %d' % i, 'status': status} for i, status in enumerate(['running', 'completed', 'running'])])
        self.says('checklist', [{'id': str(i), 'content': 'Step %d' % i, 'status': status} for i, status in enumerate(['completed', 'completed', 'in_progress', 'pending'])])
        self.until('the counts', lambda: '2 of 4' in self.entry('Checklist')['name'] and 'None yet' not in self.entry('Tasks')['name'])
        self.assertEqual(self.places(), places)
        self.picture('narrow-counts')
        said = [n['name'] for n in self.entries()]
        self.invoke('toggle_wide_tool_strip')
        self.until('it wide', lambda: self.strip_width() > 3*narrow)
        self.assertEqual([n['name'] for n in self.entries()], said)
        self.picture('wide-counts')
        self.invoke('toggle_wide_tool_strip')
        self.until('it narrow', lambda: self.strip_width() == narrow)
        self.assertEqual(self.places(), places)

    def test_its_edge_drags_and_the_width_outlives_the_app(self):
        self.crew()
        narrow = self.strip_width()
        wide = self.drag_edge(200)
        self.assertGreater(wide, narrow + 150)
        # Dragged small enough it settles narrow, and comes back as wide.
        self.assertEqual(self.drag_edge(40 - wide), narrow)
        self.invoke('toggle_wide_tool_strip')
        self.until('it as wide as before', lambda: self.strip_width() == wide)
        self.app.terminate()
        self.app.wait(10)
        self.launch(self.daemon)
        self.laid_out()
        self.assertEqual(self.settled('its width', self.strip_width), wide)

    def test_the_keys_reach_everything_in_it(self):
        self.crew()
        self.told()
        self.screen.move(900, 500)
        for wide in (False, True):
            if wide:
                self.invoke('toggle_wide_tool_strip')
                self.settled('its width', self.strip_width)
            self.invoke('focus_tool_strip')
            self.until('the keys in it', lambda: self.keyed() == 'coder')
            for listed in self.LISTED[1:]:
                self.screen.key('Down')
                self.until(listed, lambda: self.keyed() == listed)
                self.picture('keys-%s-%s' % ('wide' if wide else 'narrow', listed.split(' ')[0].lower()))
            # The layout's menu, by Return; Escape closes it, then leaves.
            self.screen.key('Return')
            time.sleep(.3)
            self.picture('layout-menu-%s' % ('wide' if wide else 'narrow'))
            self.screen.key('Escape')
            self.until('the keys back in it', self.keyed)
            self.screen.key('Escape')
            self.until('the keys gone', lambda: not self.keyed())
        # Return opens what it is on, and the keys go there.
        self.invoke('focus_tool_strip')
        self.until('the keys in it', self.keyed)
        for _ in range(self.LISTED.index('Tasks')):
            self.screen.key('Down')
        self.until('Tasks', lambda: self.keyed() == 'Tasks')
        self.screen.key('Return')
        self.until('its View', lambda: 'Not' not in self.entry('Tasks')['name'] and self.opened())
        self.assertIsNone(self.keyed())

    def test_widened_it_keeps_its_place(self):
        self.crew(size=(1200, 230))
        self.screen.move(*self.middle('coder'))
        for _ in range(3):
            self.screen.button(1, 5)
            self.screen.button(0, 5)
        top = self.settled('the list scrolled', lambda: next(n for n in self.entries() if 'visible' in n.get('state', []))['name'])
        self.assertNotIn('coder', top)
        self.invoke('toggle_wide_tool_strip')
        self.assertEqual(self.settled('the list wide', lambda: next(n for n in self.entries() if 'visible' in n.get('state', []))['name']), top)
        self.picture('scrolled-wide')

    def test_a_kind_nobody_has_heard_of_has_a_name_and_a_mark(self):
        # Only the template knows of it, and only to list it.
        issues = 'for "issue" kind="issue" {'
        template = self.template.read_text()
        self.assertEqual(template.count(issues), 1)
        self.template = Path(self.dir.name) / 'template.kdl'
        self.template.write_text(template.replace(issues, 'for "buoy" kind="buoy" { match "subject.parent" of="convoy"; };\n      ' + issues))
        self.crew()
        self.until('the buoy', lambda: 'North buoy' in self.names())
        self.assertEqual(self.entry('North buoy')['name'], 'North buoy, Go to, Buoy')
        self.picture('unheard-of')

    def test_a_project_and_an_agent_have_one_too(self):
        self.crew()
        self.invoke('toggle_wide_tool_strip')
        self.activate('project', 'project:wheelhouse')
        self.until("the project's", lambda: 'Tool strip' in self.names())
        self.assertNotIn('coder', self.names())
        self.picture('project')
        self.activate('session', 'host:feta/convoy:strip/role:coder/session:s1')
        self.until("the agent's", lambda: 'coder' in self.names() and 'reviewer' not in self.names())
        self.assertEqual(self.names()[:3], ['coder', 'Tasks', 'Checklist'])
        self.assertIn('Tool strip', self.names())
        self.picture('agent')

    def test_pointed_at_it_says_its_name(self):
        self.crew(user='theme: "Default (Light)"\n')
        self.told()
        self.screen.move(*self.middle('Tasks'))
        time.sleep(1)
        self.picture('narrow-light-pointed')
        self.screen.move(*self.middle('coder'))
        time.sleep(2)
        self.picture('narrow-light-card')
        self.screen.move(900, 500)
        self.invoke('toggle_wide_tool_strip')
        time.sleep(1)
        self.picture('wide-light')


if __name__ == '__main__':
    unittest.main()
