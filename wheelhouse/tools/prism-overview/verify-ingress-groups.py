"""Publish changing project and host routes over the signed client's own socket.

Run from wheelhouse with the path to the linked ingress and FFI libraries.
Uses temporary workspaces and explicit subject routes. No fleet injection.
"""
import json
import os
from pathlib import Path
import runpy
import subprocess
import time
import unittest

here = Path(__file__).resolve().parent
binary = Path('build/wheelhouse').resolve()
subprocess.run(['codesign', '--verify', binary], check=True)
os.environ['WHEELHOUSE_TEST_BINARY'] = str(binary)
for key in ('WH_PROTOTYPE_FLEET', 'WH_FOURTH_SOURCE', 'WH_FOURTH_UPDATES', 'WH_OVERVIEW_ADJUST'):
    os.environ.pop(key, None)
# Share the normal ingress suite's native launcher, HTTP client and cleanup.
ingress = runpy.run_path(str(here.parent / 'test-ingress.py'))
publish, patch = ingress['publish'], ingress['patch']


class Membership(ingress['IngressTests']):
    def follow(self, field, profile):
        book = json.loads(Path('crates/wheelhouse-core/examples/fourth.json').read_text())
        book['catalog']['defs']['groups'].setdefault('shared', {}).update(
            json.loads((here / 'world-profiles.json').read_text()))
        book['selected'] = len(book['presentations'])
        book['presentations'].append(dict(name='Membership', levels=[dict(by=field, profile=profile)],
                                          members='Grid', kinds=[]))
        # The same parent/child relation for both fields. A host is an
        # explicit sidebar subject here, never inferred from a pane stamp.
        relation = 'trial.parent'
        config = Path(self.dir.name) / 'source.kdl'
        config.write_text(f'''workspace kind="vessel"
region "tree" root-template="tree/title" form="compact" placement="tree"
template "tree/title" slot="compact" node-kind="entity" {{
  field "label" source="literal" value="Membership"
}}
placement "tree" {{
  for "{field}" kind="{field}" {{
    apply-template
  }}
}}
template "{field}/line" {{
  field "label" key="display.label"
  for "vessel" kind="vessel" layout="inline" {{
    match "{relation}" of="{field}"
    apply-template
  }}
}}
template "vessel/line" {{
  field "label" key="display.label"
}}
''')
        path = self.endpoint(field)
        process, _, workspace, failure = self.launch(
            field, '--andamento_config:' + str(config), '--andamento_socket:' + path,
            user='overview_view_mode: grid\n', specs=[ingress['workspace_seed'].terminal(ingress['WAIT'])],
            env=dict(WHEELHOUSE_PRISM='1', WHEELHOUSE_PRISM_SURFACE='flat',
                     WHEELHOUSE_PRISM_TRACE='1', WH_PRESENTATIONS=json.dumps(book)))
        self.serve(path, process, failure)
        for name in ('alpha', 'beta'):
            publish(path, patch(field, name, {'display.label': name, relation: name}))

        def move(parent):
            change = patch('vessel', 'orbit', {'display.label': 'Orbit'})
            if parent:
                change['set'][relation] = {'value': {'type': 'text', 'value': parent}}
            else:
                change['unset'] = [relation]
            publish(path, change)

        def tree(kind):
            return self.get(path, '/v1/observed/' + kind)[1]['nodes']

        move('alpha')
        subject = dict(provider='wheelhouse', kind='vessel', id='orbit')
        # HTTP acceptance can precede the sidebar's first published row.
        deadline = time.monotonic() + 5
        while True:
            status, receipt = self.intend(path, dict(intent='activate', owner='workspace/' + workspace, entity=subject))
            if status != 422 or receipt.get('reason') != 'no row shows vessel orbit':
                break
            self.assertFalse(receipt.get('accepted'))
            self.assertLess(time.monotonic(), deadline, receipt)
            time.sleep(.025)
        self.assertEqual((status, receipt.get('accepted')), (200, True), receipt)
        window = tree('placement')[0]['id']
        status, receipt = self.post(path, '/v1/commands/invoke', dict(command='command/toggle_overview', target=window))
        self.assertEqual(status, 200, receipt)

        def observed(expected):
            deadline = time.monotonic() + 8
            while True:
                marks = [n for n in self.preorder(tree('placement')) if n['kind'] == 'overview_mark' and n.get('bounds')]
                counts = {}
                ids = {}
                for mark in marks:
                    name, count = map(str.strip, mark['name'].rsplit('·', 1))
                    counts[name] = int(count)
                    ids[name] = mark['id']
                if len(marks) == len(expected) and counts == expected:
                    break
                self.assertLess(time.monotonic(), deadline, (expected, marks))
                time.sleep(.025)
            subjects = [n['id'] for n in tree('semantic') if n.get('props', {}).get('subject', {}).get('id') == 'orbit']
            self.assertEqual(len(subjects), 1)
            self.assertNotEqual(subjects[0], 'workspace/' + workspace)
            return subjects[0], ids

        owner, original = observed({'alpha': 1, 'N/A': 1})
        move('beta')
        changed, second = observed({'beta': 1, 'N/A': 1})
        self.assertNotEqual(original['alpha'], second['beta'])
        self.assertEqual(second['N/A'], original['N/A'])
        move(None)
        missing, third = observed({'N/A': 2})
        self.assertEqual(third['N/A'], original['N/A'])
        move('alpha')
        restored, final = observed({'alpha': 1, 'N/A': 1})
        self.assertEqual(final, original)
        self.assertEqual({owner, changed, missing, restored}, {owner})
        process.terminate()
        process.wait(timeout=10)
        log = failure('renderer')
        mode = 1 if profile == '3D Scatter' else 2
        self.assertIn(f'World mode={mode} placements=2 ', log)
        for problem in ('panicked', 'Prism lost', 'Prism unavailable', 'Invalid Wheelhouse'):
            self.assertNotIn(problem, log)

    def test_project(self):
        self.follow('project', '3D Scatter')

    def test_host(self):
        self.follow('host', 'Islands')


if __name__ == '__main__':
    tests = unittest.TestSuite(Membership('test_' + field) for field in ('project', 'host'))
    raise SystemExit(not unittest.TextTestRunner(verbosity=2).run(tests).wasSuccessful())
