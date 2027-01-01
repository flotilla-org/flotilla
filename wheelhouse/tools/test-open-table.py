#!/usr/bin/env python3
"""Opening a table, as a person does it (wheelhouse#577): find it in the
picker, look at a row, follow what it links to, over a server whose tables
Wheelhouse has never heard of and over ones flotillad describes.

Run with WHEELHOUSE_TEST_BINARY set to the native binary and FAKE_TABLES to
binnacle-testkit's fake-tables, under X. With PICTURES set to a directory, it
also writes what each step looks like there, light and dark, wide and narrow.
"""
import json
import os
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from served_app import ROOT, ServedApp, field, link


# Names nothing here knows. `quays` titles only its caption, `moods` has
# neither a caption, a link nor a row, and `closed` is refused.
HARBOUR = {
    'quays': ({'title': 'Quays', 'description': 'Where ships tie up.', 'primaryKey': ['code'],
               'fields': [field('code', where=True), field('title', 'Title', ['caption']), field('waterDepth', kind='integer')]},
              [{'code': 'n/1', 'title': 'North quay', 'waterDepth': 9}, {'code': 's/2', 'title': 'South quay', 'waterDepth': 4}]),
    'berths': ({'primaryKey': ['number'], 'foreignKeys': [link('quay', 'quays', 'code')],
                'fields': [field('number', kind='integer'), field('quay', where=True), field('ship')]},
               [{'number': 1, 'quay': 'n/1', 'ship': 'Halcyon'}, {'number': 2, 'quay': 'n/1', 'ship': None},
                {'number': 3, 'quay': 's/2', 'ship': 'Petrel'}]),
    'moods': ({'primaryKey': [], 'fields': [field('a'), field('b_c')]}, []),
}


def recorded(*names):
    """Tables as flotillad describes them, recorded from one running
    flotilla's dummy fleet (`flotilla/scripts/test-fleet-canary-tables.py`)."""
    tables = json.loads((ROOT / 'crates/wheelhouse-tables-http/tests/data/flotilla-tables.json').read_text())
    return {name: (tables[name]['schema'], tables[name]['rows']) for name in names}


class OpenTable(ServedApp):
    def start(self, tables):
        """Wheelhouse following a server of `tables`, on one empty workspace."""
        self.open(self.serve(tables))

    def tabs(self):
        return [n.get('name') for n in self.nodes() if n['kind'] == 'tab']

    def view(self, name):
        """The View whose tab says `name`, in the workspace that shows."""
        nodes = self.nodes()
        tab = next(n for n in nodes if n['kind'] == 'tab' and n.get('name') == name)
        return next(n for n in nodes if n['id'] == tab['id'].removesuffix('/tab'))

    def row(self, n, table='Quays'):
        """Clicks the table's row `n`, counted from 1: under its filter bar,
        its tabs and its headers, each row a line."""
        bounds = self.view(table)['bounds']
        self.screen.click(bounds['x'] + 90, bounds['y'] + 27 + 18*n)

    def rows(self):
        """The tables the picker shows, in order."""
        return [item.split('/tables/')[1].split('?')[0] for item in self.items() if item.startswith('table/')]

    def picker(self):
        """What the picker shows, opened from the palette as a person would."""
        self.invoke_palette('open table')
        return self.until('the picker', self.rows)

    def invoke_palette(self, words):
        window = self.windows()[0]['bounds']
        self.screen.move(window['width'] / 2, window['height'] / 2)
        self.screen.key('F1')
        self.until('the palette', self.items)
        self.screen.type(words)
        self.until('the command', lambda: 'command/open_table' in self.items() and len(self.items()) < 9)
        self.choose('command/open_table')

    def choose(self, item):
        """Moves down the open list to `item`, and takes it."""
        for _ in range(self.items().index(item) + 1):
            self.screen.key('Down')
        self.screen.key('Return')

    def beside(self, table):
        """Shows the chosen row of the View of `table` in a panel beside it."""
        panels = sum(n['kind'] == 'panel' for n in self.nodes())
        self.invoke('follow_selection', self.view(table)['id'])
        self.until('the panel beside it', lambda: sum(n['kind'] == 'panel' for n in self.nodes()) > panels)

    def walk(self, tables, name, first, title, linked, linked_title):
        """Finds `first`, chooses its first row, and follows the first link
        to the rows of `linked`."""
        self.start(tables)
        self.assertEqual(sorted(self.picker()), sorted(tables))
        self.pictures(name + '-picker')
        self.choose(next(item for item in self.items() if '/tables/%s?' % first in item))
        self.until('its tab', lambda: title in self.tabs())
        # What is linked to an open table comes first.
        self.assertIn(linked, self.picker()[:sum(any(k['reference']['resource'] in (first, t) for k in s.get('foreignKeys', [])) for t, (s, _) in tables.items())])
        self.pictures(name + '-picker-linked')
        self.screen.key('Escape')
        self.until('the picker gone', lambda: not self.items())
        self.beside(title)
        self.row(1, title)
        self.pictures(name + '-row')
        # Into the row, to its first link, and through it. The row comes to
        # the panel some frames after it is chosen.
        self.screen.key('Return')

        def followed():
            if linked_title not in self.tabs():
                self.screen.key('Tab')
                self.screen.key('Return')
            return linked_title in self.tabs()
        self.until('the linked rows', followed)
        self.pictures(name + '-linked')

    def test_tables_never_heard_of_are_found_and_followed(self):
        self.walk(HARBOUR, 'harbour', 'quays', 'Quays', 'berths', 'Berths')

    def test_a_project_leads_to_its_convoys(self):
        self.walk(recorded('projects', 'convoys', 'clone', 'checkout'), 'projects', 'projects', 'Projects', 'convoys', 'Convoys')

    def test_a_clone_leads_to_its_checkouts(self):
        self.walk(recorded('projects', 'convoys', 'clone', 'checkout'), 'clones', 'clone', 'Repository clones', 'checkout', 'Checkouts')

    def test_typing_narrows_and_a_table_opens_apart(self):
        self.start(HARBOUR)
        self.assertEqual(self.picker(), ['berths', 'moods', 'quays'])
        self.screen.type('ships tie')
        self.until('what holds ships', lambda: self.rows() == ['quays'])
        self.screen.key('Return')
        self.until('its tab', lambda: 'Quays' in self.tabs())
        self.picker()
        overlay = next(n for n in self.nodes() if n['kind'] == 'overlay')['bounds']
        # The button at the end of the second row.
        self.screen.click(overlay['x'] + overlay['width'] - 21, overlay['y'] + 32 + 55*1.5)
        workspace = lambda: next(n for n in self.nodes() if n['kind'] == 'workspace')
        self.until('a workspace of its own', lambda: workspace()['name'] == 'Moods')
        self.assertFalse(self.items(), 'the picker is gone')
        self.pictures('no-rows')


if __name__ == '__main__':
    unittest.main()
