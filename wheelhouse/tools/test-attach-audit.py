#!/usr/bin/env python3
"""The parts of tools/attach-audit.py that need no fleet or Wheelhouse:
reading rows, classifying outcomes, the report and the exit code, and the
open-and-wait loop against a scripted endpoint."""
import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('attach_audit', Path(__file__).with_name('attach-audit.py'))
audit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(audit)

SUBJECT = 'host:feta/convoy:c1/role:coder/session:s1'
ENTITY = {'provider': 'flotilla', 'kind': 'session', 'id': SUBJECT}


def terminal(stated=None, subject=SUBJECT, name='cleat/default', key=('h', 't1')):
    return audit.Terminal('local', 'feta', name, key, subject, stated)


def tree(wait=None, size=None, subject=ENTITY):
    props = {'slot': 'primary', 'content': 'terminal'}
    if wait:
        props['wait'] = wait
    if size:
        props['terminal'] = {'cols': size[0], 'rows': size[1]}
    view = {'id': 'workspace/w1/view/primary', 'kind': 'view', 'props': props}
    return [{'id': 'workspace/w1', 'kind': 'workspace', 'props': {'subject': subject},
             'children': [{'id': 'workspace/w1/panel/1', 'kind': 'panel', 'children': [view]}]}]


class Rows(unittest.TestCase):
    def test_a_watch_is_read_up_to_synced(self):
        lines = [json.dumps({'type': 'table', 'schema': {}}), json.dumps({'type': 'rows', 'rows': [{'a': 1}]}),
                 json.dumps({'type': 'rows', 'rows': [{'a': 2}]}), json.dumps({'type': 'synced'}), json.dumps({'type': 'rows', 'rows': [{'a': 3}]})]
        self.assertEqual(audit.parse_rows(lines), [{'a': 1}, {'a': 2}])

    def test_only_realised_terminals_are_listed_with_their_host_by_name(self):
        sessions = [{'resource.home': 'abc', 'resource.name': 's1', 'address': SUBJECT}]
        terminals = [
            {'resource.home': 'abc', 'resource.name': 't1', 'state': 'Realised', 'openable': 'Realised', 'name': 'cleat/default',
             'agent_session.home': 'abc', 'agent_session': 's1'},
            {'resource.home': 'abc', 'resource.name': 't2', 'state': 'Gone', 'unreachable': 'Released', 'agent_session.home': 'abc', 'agent_session': 's1'},
            {'resource.home': 'abc', 'resource.name': 't3', 'state': 'Realised', 'openable': 'Unreachable', 'unreachable': 'host down'},
        ]
        found = audit.realised_terminals('local', terminals, sessions)
        self.assertEqual([(t.host, t.subject, t.stated) for t in found], [('feta', SUBJECT, None), ('abc', None, 'host down')])

    def test_a_replicated_terminal_is_audited_once(self):
        a, b = terminal(), terminal(name='other')
        self.assertEqual(audit.merge_homes([[a], [b, terminal(key=('h', 't2'))]]), [a, terminal(key=('h', 't2'))])

    def test_only_flotilla_http_bindings_are_homes(self):
        def binding(name, state):
            return {'publication': {'scope': 'tender/' + 'a' * 64, 'name': name}, 'local_endpoint': '/x', 'state': {'state': state}}
        homes = audit.homes_from_bindings([binding('flotilla/http/abc', 'available'), binding('flotilla/http', 'revoked'), binding('other', 'available')])
        self.assertEqual([(h.available, h.state) for h in homes], [(True, 'available'), (False, 'revoked')])


class Classify(unittest.TestCase):
    def test_attached_carries_its_size(self):
        result = audit.classify(terminal(), audit.observe(tree({'state': 'none'}, (120, 40)), ENTITY))
        self.assertEqual((result.outcome, result.detail), (audit.ATTACHED, '120x40'))

    def test_a_placeholder_the_fleet_does_not_explain_is_a_failure(self):
        wait = {'state': 'unavailable', 'title': "This terminal can't attach yet", 'detail': 'Its provider has not said how.'}
        result = audit.classify(terminal(), audit.observe(tree(wait), ENTITY))
        self.assertEqual(result.outcome, audit.FAILED)
        self.assertIn("unavailable - This terminal can't attach yet", result.detail)

    def test_a_placeholder_the_fleet_explains_is_stated(self):
        result = audit.classify(terminal('session is gone'), audit.observe(tree({'state': 'held'}), ENTITY))
        self.assertEqual(result.outcome, audit.STATED)
        self.assertIn('session is gone', result.detail)

    def test_attached_wins_over_what_the_fleet_says(self):
        result = audit.classify(terminal('session is gone'), audit.observe(tree({'state': 'none'}, (80, 24)), ENTITY))
        self.assertEqual(result.outcome, audit.ATTACHED)

    def test_no_workspace_and_no_built_view_are_failures(self):
        self.assertEqual(audit.classify(terminal(), audit.observe(tree(subject={'id': 'other'}), ENTITY)).outcome, audit.FAILED)
        self.assertEqual(audit.classify(terminal(), audit.observe(tree(), ENTITY)).outcome, audit.FAILED)


class Report(unittest.TestCase):
    def results(self):
        return [audit.Result(terminal(), audit.ATTACHED, '120x40'),
                audit.Result(terminal('gone'), audit.STATED, 'held; the fleet says: gone'),
                audit.Result(terminal(), audit.FAILED, 'unavailable')]

    def test_a_line_names_subject_host_and_outcome(self):
        text = audit.line(self.results()[0])
        self.assertTrue(text.startswith('ATTACHED'))
        for part in ('feta', SUBJECT, '[cleat/default]', '120x40'):
            self.assertIn(part, text)

    def test_the_summary_counts_each_outcome(self):
        self.assertEqual(audit.summary(self.results()),
                         '3 terminals: 1 attached, 1 not attached for a reason the fleet states, 1 failed')
        self.assertTrue(audit.summary(self.results(), [object()]).endswith('; 1 home unreadable'))

    def test_exit_is_nonzero_for_a_failure_or_an_unreadable_home_only(self):
        results = self.results()
        self.assertEqual(audit.exit_code(results), 1)
        self.assertEqual(audit.exit_code(results[:2]), 0)
        self.assertEqual(audit.exit_code(results[:2], [object()]), 1)
        self.assertEqual(audit.exit_code([]), 0)


class Script:
    """An endpoint whose semantic tree is each of `trees` in turn."""

    def __init__(self, trees, refusals=0):
        self.trees, self.refusals, self.posts, self.reads, self.clock = trees, refusals, [], 0, 0.0

    def post(self, path, body):
        self.posts.append(body)
        if body['intent'] == 'activate' and self.refusals:
            self.refusals -= 1
            return 422, 'no row shows the subject'
        return 200, '{}'

    def get_nodes(self, path):
        nodes = self.trees[min(self.reads, len(self.trees) - 1)]
        self.reads += 1
        return 200, nodes

    def now(self):
        return self.clock

    def sleep(self, seconds):
        self.clock += seconds

    def audit(self, **options):
        return audit.audit_subject(self, terminal(), 'window/1', now=self.now, sleep=self.sleep, **options)


class Opening(unittest.TestCase):
    def test_it_waits_through_a_transient_wait_until_attached_then_closes_the_workspace(self):
        script = Script([tree(), tree({'state': 'unavailable', 'title': 't'}), tree({'state': 'none'}, (100, 30))])
        result = script.audit()
        self.assertEqual((result.outcome, result.detail), (audit.ATTACHED, '100x30'))
        self.assertEqual([p['intent'] for p in script.posts], ['activate', 'close-workspace'])
        self.assertEqual(script.posts[1]['workspace'], 'workspace/w1')

    def test_a_wait_that_does_not_change_settles_into_its_reason(self):
        script = Script([tree({'state': 'failed', 'title': 'Could not start'})])
        result = script.audit(settle=3, timeout=60)
        self.assertEqual(result.outcome, audit.FAILED)
        self.assertIn('failed - Could not start', result.detail)
        self.assertLess(script.clock, 10)

    def test_an_early_refusal_is_retried_until_the_rows_arrive(self):
        script = Script([tree({'state': 'none'}, (80, 24))], refusals=2)
        self.assertEqual(script.audit().outcome, audit.ATTACHED)
        self.assertEqual(sum(p['intent'] == 'activate' for p in script.posts), 3)

    def test_a_refusal_that_lasts_is_a_failure_with_its_text(self):
        script = Script([[]], refusals=10**6)
        result = script.audit(row_wait=5)
        self.assertEqual(result.outcome, audit.FAILED)
        self.assertIn('422', result.detail)

    def test_each_subject_opens_once_for_all_its_terminals(self):
        script = Script([tree({'state': 'none'}, (80, 24))])
        seen = []
        audit.audit_home(type('C', (), {'window': lambda s: 'window/1', 'post': script.post, 'get_nodes': script.get_nodes})(),
                         [terminal(), terminal(key=('h', 't2')), terminal(subject=None, key=('h', 't3'))], seen.append,
                         now=script.now, sleep=script.sleep)
        self.assertEqual([r.outcome for r in seen], [audit.ATTACHED, audit.ATTACHED, audit.FAILED])
        self.assertEqual(sum(p['intent'] == 'activate' for p in script.posts), 1)


if __name__ == '__main__':
    unittest.main()
