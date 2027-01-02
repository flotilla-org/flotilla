#!/usr/bin/env python3
"""What holds a finished crew's workspace open, in the app itself
(docs/design/sidebar-rules.md, 15): real shells, read through Cleat. The cases
are in crates/wheelhouse-tables/tests/finished.rs.

Run with WHEELHOUSE_TEST_BINARY set to the native binary and FAKE_TABLES to
binnacle-testkit's fake-tables, under X.
"""
from pathlib import Path
import sys
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from served_app import ServedApp, field

CREWS = ['Chart the harbour', 'Dredge the channel', 'Paint the buoys']


def table(kind, *fields, parent=None):
    keys = [{'fields': [parent], 'reference': {'resource': parent + 's', 'fields': ['address']}, 'relation': 'parent'}] if parent else []
    return {'fields': [field('address'), field('name', roles=['caption']), *fields], 'primaryKey': ['address'],
            'subject': {'kind': kind, 'field': 'address'}, 'foreignKeys': keys}


def fleet(phase):
    rows = [{'address': 'project:p1/convoy:c%d' % i, 'name': name, 'project': 'project:p1', 'status.phase': phase} for i, name in enumerate(CREWS)]
    return {
        'projects': (table('project'), [{'address': 'project:p1', 'name': 'Harbour'}]),
        'convoys': (table('convoy', field('project'), field('status.phase', roles=['state'], where=True), parent='project'), rows),
    }


class Finished(ServedApp):
    side = 'Dark'
    env = {'SHELL': '/bin/bash', 'PS1': '$ ', 'HISTFILE': '/dev/null'}

    def setUp(self):
        super().setUp()
        self.env = {**self.env, 'HOME': self.dir.name}
        self.open(self.serve(fleet('Active')), 'theme: "Default (%s)"\n' % self.side)

    def row(self, called):
        return next((n for n in self.nodes() if n['kind'] == 'row' and n.get('name', '').startswith(called) and n.get('bounds')), None)

    def opens(self, called):
        at = self.until(called, lambda: self.row(called))['bounds']
        self.screen.click(at['x'] + 120, at['y'] + 11)
        self.until(called + ' shown', lambda: 'selected' in self.row(called)['state'])

    def terminal(self, called, types):
        """A terminal of the person's in `called`'s workspace, with `types` typed in it."""
        self.opens(called)
        self.invoke('terminal', self.until('its view', self.view)['id'])
        at = self.until('the terminal', lambda: self.view('sensitive'))['bounds']
        self.screen.click(at['x'] + at['width']/2, at['y'] + at['height']/2)
        time.sleep(1)
        if types:
            self.screen.type(types + '\n')

    def view(self, state='selected'):
        return next((n for n in self.nodes() if n['kind'] == 'view' and state in n['state'] and n.get('bounds')), None)

    def lands(self):
        """The crews finish while another workspace is shown."""
        self.opens('Desk')
        self.server.terminate()
        self.server.wait(10)
        (Path(self.dir.name) / 'd.sock').unlink(missing_ok=True)
        self.serve(fleet('Landed'))

    def says(self, called, held):
        """Its row, once it says `held` of what keeps it open, or nothing."""
        name = called + (' / ' + held if held else '')
        return self.until(name, lambda: (row := self.row(called)) and row['name'] == name and row)

    def group(self):
        return self.until('the group', lambda: self.row('Ended, still open'))

    def close_all(self):
        """Clicks the end of the group's header, where Close all is if it is offered."""
        at = self.group()['bounds']
        self.screen.click(at['x'] + at['width'] - 24, at['y'] + at['height']/2)

    def menu(self, called):
        at = self.row(called)['bounds']
        self.screen.move(at['x'] + at['width'] - 30, at['y'] + 11)
        time.sleep(.3)
        self.screen.click(at['x'] + at['width'] - 7, at['y'] + 11)
        time.sleep(.5)
        return at['x'] + at['width'], at['y'] + at['height']

    def test_it_says_what_holds_each_and_closes_the_rest(self):
        chart, dredge, paint = CREWS
        self.terminal(chart, '')
        self.terminal(dredge, 'top')
        self.opens(paint)
        self.lands()
        self.says(chart, '')
        self.says(dredge, 'top is running in “Dredge the channel”')
        self.screen.move(700, 600)
        self.pictures('mixed-' + self.side.lower())
        self.close_all()
        self.until('the others gone', lambda: not self.row(chart) and not self.row(paint))
        self.says(dredge, 'top is running in “Dredge the channel”')
        # With none it would close, the button isn't there.
        self.screen.move(700, 600)
        self.pictures('none-' + self.side.lower())
        x, y = self.menu(dredge)
        self.pictures('menu-' + self.side.lower())
        # Go to top: the third of the menu's lines.
        self.screen.click(x - 200, y + 49)
        self.until('its terminal', lambda: 'selected' in self.row(dredge)['state'] and self.view('sensitive'))
        self.opens('Desk')
        x, y = self.menu(dredge)
        self.screen.click(x - 200, y + 75)
        time.sleep(.5)
        self.assertIsNotNone(self.row(dredge), 'it closed without asking')
        self.pictures('question-' + self.side.lower())
        self.assertTrue(self.runs('top'))
        self.screen.click(x - 30, y + 53)
        self.until('it closed', lambda: not self.row(dredge))
        self.until('its program stopped', lambda: not self.runs('top'))

    def runs(self, name):
        """Whether the app's shells run `name`."""
        children = lambda pid: [int(child) for task in Path('/proc/%d/task' % pid).glob('*/children') for child in task.read_text().split()]
        found = [self.app.pid]
        for pid in found:
            try:
                if (Path('/proc') / str(pid) / 'comm').read_text().strip() == name:
                    return True
                found += children(pid)
            except OSError:
                pass
        return False


class FinishedLight(Finished):
    side = 'Light'


if __name__ == '__main__':
    unittest.main()
