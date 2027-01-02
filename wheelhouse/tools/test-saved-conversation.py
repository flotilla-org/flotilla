#!/usr/bin/env python3
"""A finished crew in the app itself (wheelhouse#1045): its panel shows the
conversation its flotillad kept, a terminal crew's and a Fearnought crew's
alike, read once and not as a connection that fails.

Run with WHEELHOUSE_TEST_BINARY set to the native binary and FAKE_TABLES to
binnacle-testkit's fake-tables, under X. With PICTURES set to a directory, it
also writes what each looks like there, light and dark.
"""
import json
import os
from pathlib import Path
import socket
import sys
import threading
import time
import unittest
from urllib.parse import unquote

sys.path.insert(0, str(Path(__file__).resolve().parent))
from served_app import ServedApp, field


def parent(name, table):
    return [{'fields': [name], 'reference': {'resource': table, 'fields': ['name']}, 'relation': 'parent'}]


def address(name):
    return 'host:feta/convoy:%s/role:coder/session:%s%%231' % (name, name)


def session(name, state='Ended'):
    return {'name': name, 'convoy': name, 'role': 'coder', 'state': state, 'address': address(name), 'thread_id': 'th-' + name}


CONVOYS = {'terminal': 'Parse quoted words', 'fearnought': 'Widen the strip', 'lost': 'Chart the reef'}


def fleet(state='Ended'):
    def table(names, subject, **more):
        return {'fields': [field(name, roles=roles) for name, roles in names.items()], 'primaryKey': ['name'],
                'subject': {'kind': subject, 'field': 'address'}, **more}
    attach = {'recipe': 'command', 'label': 'Attach', 'presentation': 'terminal', 'argv': ['flotilla', 'attach', '{address}'],
              'state': 'state', 'reachable': ['Live']}
    return {
        'projects': (table({'name': [], 'title': ['caption'], 'address': []}, 'project'),
                     [{'name': 'wheelhouse', 'title': 'Wheelhouse', 'address': 'project:wheelhouse'}]),
        'convoys': (table({'name': [], 'project': [], 'title': ['caption'], 'state': ['state'], 'address': []}, 'convoy',
                          foreignKeys=parent('project', 'projects')),
                    [{'name': name, 'project': 'wheelhouse', 'title': title, 'state': 'Active', 'address': 'project:wheelhouse/convoy:' + name}
                     for name, title in CONVOYS.items()]),
        'agent_session': (table({'name': [], 'convoy': [], 'role': ['caption'], 'state': ['state'], 'address': [], 'thread_id': []}, 'session',
                                foreignKeys=parent('convoy', 'convoys'), facets=[attach]),
                          [session(name, state) for name in CONVOYS]),
    }


class Said:
    """A conversation's events, numbered as they are added."""

    def __init__(self, thread):
        self.thread, self.events = thread, []

    def add(self, **event):
        self.events.append({'threadId': self.thread, 'seq': len(self.events) + 1, **event})

    def text(self, role, body):
        id = 'm%d' % len(self.events)
        self.add(type='TextMessageStart', messageId=id, role=role)
        self.add(type='TextMessageContent', messageId=id, delta=body)
        self.add(type='TextMessageEnd', messageId=id)

    def call(self, command, output):
        id = 'c%d' % len(self.events)
        self.add(type='ToolCallStart', toolCallId=id, toolCallName='Bash', title=command, kind='shell')
        self.add(type='ToolCallArgs', toolCallId=id, delta=json.dumps({'command': command}))
        self.add(type='ToolCallEnd', toolCallId=id)
        self.add(type='ToolCallResult', messageId='r' + id, toolCallId=id, content=output)


def terminal():
    said = Said('th-terminal')
    said.text('user', 'The parser splits `"two words"` in two. Keep a quoted argument whole.')
    said.text('assistant', 'The splitter reads spaces before it looks for a quote. I will read the quote first.')
    said.call('cargo test -p words', 'running 14 tests\ntest result: ok. 14 passed; 0 failed')
    said.text('assistant', 'Fixed in `words.rs`, with tests for:\n\n- a quoted argument with spaces\n- an escaped quote inside one\n- a quote that is never closed, which is now an error that names the column')
    return said.events


def fearnought():
    said = Said('th-fearnought')
    said.text('user', 'Widen the strip to fit its longest name.')
    said.text('assistant', 'The strip now measures its names and takes the widest, up to a third of the window.')
    said.add(type='RunError', message='The end of this conversation was not saved. What followed may be missing.', code='log_not_closed')
    return said.events


CONVERSATIONS = {address('terminal'): terminal(), address('fearnought'): fearnought()}
LOST = 'The coder of "Chart the reef" has ended, and its conversation was not saved.'


class SavedConversation(ServedApp):
    def front(self, tables):
        """flotillad's socket: the conversations answered here, and the rest
        by the server of its `tables`."""
        behind = str(self.serve(tables))
        path = str(Path(self.dir.name) / 'flotillad.sock')
        self.asked = []
        listener = socket.socket(socket.AF_UNIX)
        listener.bind(path)
        listener.listen(16)
        self.addCleanup(listener.close)

        def copy(source, sink):
            try:
                while data := source.recv(65536):
                    sink.sendall(data)
                sink.shutdown(socket.SHUT_WR)
            except OSError:
                pass

        def answer(client):
            head = b''
            while b'\r\n\r\n' not in head:
                data = client.recv(65536)
                if not data:
                    return client.close()
                head += data
            method, target = head.split(b' ', 2)[:2]
            if target.startswith(b'/v1/conversations/'):
                self.asked.append((method.decode(), target.decode()))
                client.sendall(self.conversation(target.decode()))
                return client.close()
            server = socket.socket(socket.AF_UNIX)
            server.connect(behind)
            server.sendall(head)
            threading.Thread(target=copy, args=(client, server), daemon=True).start()
            copy(server, client)

        def accept():
            while True:
                try:
                    client, _ = listener.accept()
                except OSError:
                    return
                threading.Thread(target=answer, args=(client,), daemon=True).start()
        threading.Thread(target=accept, daemon=True).start()
        return path

    def conversation(self, target):
        session = unquote(target.split('/')[3])
        events = CONVERSATIONS.get(session)
        if events is None:
            status, kind, body = '500 Internal Server Error', 'application/json', json.dumps({'code': 'not_saved', 'message': LOST})
        else:
            hello = {'type': 'Hello', 'contract': 2, 'threadId': events[0]['threadId'], 'snapshot': {'earlierItems': 0, 'oldestSeq': 1}, 'capabilities': {}}
            status, kind, body = '200 OK', 'application/jsonl', ''.join(json.dumps(event) + '\n' for event in [hello, *events])
        body = body.encode()
        return ('HTTP/1.1 %s\r\ncontent-type: %s\r\ncontent-length: %d\r\nconnection: close\r\n\r\n' % (status, kind, len(body))).encode() + body

    def start(self, theme='dark', state='Ended'):
        self.open(self.front(fleet(state)), user='theme: "Default (%s)"\n' % theme.title())

    def show(self, name):
        """Opens a crew's workspace, as a click on its row does, and waits for
        its conversation to have been asked for."""
        def done():
            found = next((n for n in self.nodes() if n.get('props', {}).get('entity', {}).get('id', '').startswith('project:')), None)
            answer = found and self.ask('POST', '/v1/intents/apply', {
                'intent': 'activate', 'owner': self.windows()[0]['id'],
                'entity': {'provider': found['props']['entity']['provider'], 'kind': 'convoy', 'id': 'project:wheelhouse/convoy:' + name}})
            return answer and answer[0] == 200
        self.until(name, done)

    def read(self, name):
        self.until("%s's conversation" % name, lambda: self.of(name))

    def of(self, name):
        return [method for method, target in self.asked if unquote(target.split('/')[3]) == address(name)]

    def look(self, theme):
        self.start(theme)
        for name in CONVOYS:
            self.show(name)
            self.read(name)
            self.pictures('%s-%s' % (name, theme))
        # Long past the client's first tries again.
        time.sleep(3)
        self.assertEqual({name: self.of(name) for name in CONVOYS}, {name: ['GET'] for name in CONVOYS}, 'each is read once, and nothing is sent')

    def views(self):
        """The Views, and what the conversation's own bar offers."""
        return [(n['kind'], n.get('name'), n['bounds']) for n in self.nodes() if n['kind'] == 'view' or n.get('name') == 'Copy conversation']

    def test_an_open_conversation_outlives_its_crews_rows(self):
        # flotillad drops a finished session's row once nothing holds it, and its convoy's after.
        self.start()
        self.show('terminal')
        self.read('terminal')
        time.sleep(1)
        before = self.views()
        self.assertEqual(len(before), 2, before)
        for table in ('agent_session', 'convoys'):
            self.drop(table, 'terminal')
            time.sleep(1.5)
            self.pictures('gone-' + table)
            self.assertEqual(self.views(), before, table)
        self.assertEqual(self.of('terminal'), ['GET'], 'and it is not read again')

    def test_a_running_crews_panel_goes_over_to_its_conversation_as_its_row_goes(self):
        self.start(state='Live')
        self.show('terminal')
        time.sleep(1)
        self.assertEqual(self.of('terminal'), [])
        self.drop('agent_session', 'terminal')
        self.read('terminal')

    def test_each_finished_crew_is_read_once_dark(self):
        self.look('dark')

    def test_each_finished_crew_is_read_once_light(self):
        self.look('light')


if __name__ == '__main__':
    unittest.main()
