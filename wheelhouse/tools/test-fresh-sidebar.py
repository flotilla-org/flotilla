#!/usr/bin/env python3
"""A fresh profile's sidebar holds only sections its template declares.

Nothing saved, the first arrangement comes from the template and the
local sections alone: no panel may name a section the template doesn't
(it would show flagged, "no longer in the sidebar's template"). Run with
WHEELHOUSE_TEST_BINARY set to the native binary.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parent.parent


def regions(template):
    return set(re.findall(r'^region "([^"]+)"', (ROOT / 'data/sidebar' / template).read_text(), re.M))


def tabs(node):
    if 'Tabs' in node['node']:
        yield from node['node']['Tabs']['tabs']
    else:
        for child in node['node']['Split']['children']:
            yield from tabs(child)


class FreshSidebar(unittest.TestCase):
    def launch(self, flags, template):
        with tempfile.TemporaryDirectory() as folder, tempfile.TemporaryFile() as log:
            root = Path(folder)
            record = root / 'dashboards' / 'default' / 'dashboard.record'
            binary = str(Path(os.environ['WHEELHOUSE_TEST_BINARY']).resolve())
            process = subprocess.Popen([binary, '--user:%s/user' % root, '--project:%s/project' % root] + flags,
                                       stdout=log, stderr=log)
            try:
                doc = None
                deadline = time.monotonic() + 30
                while time.monotonic() < deadline and process.poll() is None and doc is None:
                    try:
                        doc = json.loads(record.read_text())['sidebar']['doc']
                    except (FileNotFoundError, json.JSONDecodeError, KeyError, TypeError):
                        time.sleep(.1)
                log.seek(0)
                self.assertIsNotNone(doc, 'no sidebar arrangement saved; log:\n' + log.read().decode(errors='replace'))
                shown = list(tabs(doc['dock']['root']))
                declared = regions(template) | {'.unplaced'}
                stray = [key for key in shown if key not in declared and not key.startswith('.section:')]
                self.assertEqual(stray, [], 'sections the template does not declare: %s (all: %s)' % (stray, shown))
                # Projects takes the space a gone section would have held.
                self.assertIn('tree', shown)
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()

    def test_the_daily_driver(self):
        self.launch(['--sidebar_fixture'], 'daily-driver.kdl')

    def test_the_local_sidebar(self):
        self.launch([], 'local.kdl')


if __name__ == '__main__':
    unittest.main()
