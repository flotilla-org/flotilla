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
            {'resource.home': 'abc', 'resource.name': 't1', 'state': 'Realised', 'openable': 'Realised', 'unreachable': 'no observed Cleat daemon endpoint for this session', 'name': 'cleat/default',
             'agent_session.home': 'abc', 'agent_session': 's1'},
            {'resource.home': 'abc', 'resource.name': 't2', 'state': 'Gone', 'unreachable': 'Released', 'agent_session.home': 'abc', 'agent_session': 's1'},
            {'resource.home': 'abc', 'resource.name': 't3', 'state': 'Realised', 'openable': 'Unreachable', 'unreachable': 'host down'},
        ]
        found = audit.realised_terminals('local', terminals, sessions)
        self.assertEqual([(t.host, t.subject, t.stated) for t in found], [('feta', SUBJECT, None), ('abc', None, 'Unreachable: host down')])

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

    def test_a_row_the_fleet_calls_reachable_is_never_stated_whatever_unreachable_says(self):
        row = {'state': 'Realised', 'openable': 'Realised', 'unreachable': 'no observed Cleat daemon endpoint for this session'}
        self.assertIsNone(audit.stated_reason(row))
        result = audit.classify(audit.realised_terminals('l', [row], [])[0], audit.observe(tree({'state': 'unavailable'}), ENTITY))
        self.assertEqual(result.outcome, audit.FAILED)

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


ROW = [{'kind': 'row', 'props': {'entity': ENTITY}}]


def snapshot(generation, nodes):
    return {'cursor': f'u:{generation}', 'event': {'kind': 'snapshot', 'tree': {'generation': generation, 'nodes': nodes}}}


def placement(nodes):
    return {'cursor': 'u:1', 'event': {'kind': 'placement', 'tree': {'nodes': nodes}}}


class Endpoint:
    """An endpoint whose event stream is `records`, in order; the stream
    ends where they do, as a deadline would."""

    def __init__(self, records, status=200, cursor='u:5'):
        self.records, self.posts, self.status, self.cursor = list(records), [], status, cursor

    def next(self, deadline):
        return self.records.pop(0) if self.records else None

    def events(self):
        return self

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        pass

    def post(self, path, body):
        self.posts.append(body)
        return self.status, json.dumps({'cursor': self.cursor})

    def activations(self):
        return [p for p in self.posts if p['intent'] == 'activate']


class Opening(unittest.TestCase):
    def audit(self, endpoint):
        return audit.audit_subject(endpoint, terminal(), 'window/1')

    def test_it_attaches_from_a_snapshot_at_or_past_the_cursor_and_closes_the_workspace(self):
        endpoint = Endpoint([placement(ROW), snapshot(4, tree({'state': 'unavailable'})), snapshot(5, tree({'state': 'none'}, (100, 30)))])
        result = self.audit(endpoint)
        self.assertEqual((result.outcome, result.detail), (audit.ATTACHED, '100x30'))
        self.assertEqual([p['intent'] for p in endpoint.posts], ['activate', 'close-workspace'])
        self.assertEqual(endpoint.posts[1]['workspace'], 'workspace/w1')

    def test_a_snapshot_before_the_cursor_is_not_read(self):
        endpoint = Endpoint([placement(ROW), snapshot(4, tree({'state': 'none'}, (100, 30)))])
        self.assertEqual(self.audit(endpoint).outcome, audit.FAILED)

    def test_a_failed_start_ends_the_wait_with_its_reason(self):
        endpoint = Endpoint([placement(ROW), snapshot(5, tree({'state': 'failed', 'title': 'Could not start'})), snapshot(6, tree({'state': 'none'}, (1, 1)))])
        result = self.audit(endpoint)
        self.assertEqual(result.outcome, audit.FAILED)
        self.assertIn('failed - Could not start', result.detail)

    def test_a_wait_still_open_at_the_deadline_is_its_last_state(self):
        result = self.audit(Endpoint([placement(ROW), snapshot(5, tree({'state': 'unavailable', 'title': "can't attach"}))]))
        self.assertEqual(result.outcome, audit.FAILED)
        self.assertIn("unavailable - can't attach", result.detail)

    def test_a_row_that_never_shows_is_still_activated_once_and_the_core_answers(self):
        endpoint = Endpoint([], status=422)
        result = self.audit(endpoint)
        self.assertEqual(len(endpoint.activations()), 1)
        self.assertIn('422', result.detail)

    def test_a_row_wait_that_timed_out_leaves_the_attach_to_a_fresh_stream(self):
        class Dead:
            def __enter__(self):
                return self

            def __exit__(self, *exc):
                pass

            def next(self, deadline):
                return None

        endpoint = Endpoint([snapshot(5, tree({'state': 'none'}, (90, 20)))])
        streams = [Dead(), endpoint]
        endpoint.events = lambda: streams.pop(0)
        result = self.audit(endpoint)
        self.assertEqual((result.outcome, result.detail), (audit.ATTACHED, '90x20'))

    def test_a_503_is_read_on_and_never_resent(self):
        endpoint = Endpoint([placement(ROW), snapshot(1, tree({'state': 'none'}, (80, 24)))], status=503)
        self.assertEqual(self.audit(endpoint).outcome, audit.ATTACHED)
        self.assertEqual(len(endpoint.activations()), 1)

    def test_each_subject_opens_once_for_all_its_terminals(self):
        window = {'id': 'window/1', 'kind': 'window'}
        endpoint = Endpoint([placement([window]), placement(ROW), snapshot(5, tree({'state': 'none'}, (80, 24)))])
        seen = []
        audit.audit_home(endpoint, [terminal(), terminal(key=('h', 't2')), terminal(subject=None, key=('h', 't3'))], seen.append)
        self.assertEqual([r.outcome for r in seen], [audit.ATTACHED, audit.ATTACHED, audit.FAILED])
        self.assertEqual(len(endpoint.activations()), 1)


class Stream(unittest.TestCase):
    def test_records_are_read_line_by_line_until_the_stream_or_deadline_ends(self):
        import time
        lines = [b'{"cursor": "u:1"}\n', b'\n', b'{"cursor": "u:2"}\n', b'']

        class Response:
            status = 200
            readline = lambda self: lines.pop(0)

        class Connection:
            sock = type('S', (), {'settimeout': lambda self, t: None})()
            request = lambda self, *a: None
            getresponse = lambda self: Response()
            close = lambda self: None

        stream = audit.Stream(Connection())
        deadline = time.monotonic() + 60
        self.assertEqual([stream.next(deadline), stream.next(deadline), stream.next(deadline)], [{'cursor': 'u:1'}, {'cursor': 'u:2'}, None])
        self.assertIsNone(stream.next(time.monotonic() - 1))

    def test_a_stream_that_timed_out_is_not_read_again(self):
        import time

        class Response:
            status = 200
            reads = 0

            def readline(self):
                Response.reads += 1
                raise TimeoutError('timed out')

        class Connection:
            sock = type('S', (), {'settimeout': lambda self, t: None})()
            request = lambda self, *a: None
            getresponse = lambda self: Response()

        stream = audit.Stream(Connection())
        deadline = time.monotonic() + 60
        self.assertIsNone(stream.next(deadline))
        self.assertIsNone(stream.next(deadline))
        self.assertEqual(Response.reads, 1)


if __name__ == '__main__':
    unittest.main()
