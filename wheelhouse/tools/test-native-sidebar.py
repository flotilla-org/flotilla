#!/usr/bin/env python3
"""Check the shipped daily driver (daily-driver.kdl) against the core's real
typed C ABI: its regions, rows, chips, strips and workspaces, from the
fixture flotillad's tables give (fixture.jsonl) and from facts in the tables'
vocabulary."""
import ctypes as C
import faulthandler
import json
import os
import shutil
from pathlib import Path
import sys
import unittest

# A crash inside a ctypes call (#336) prints every thread's Python stack.
faulthandler.enable()
ROOT = Path(__file__).resolve().parents[1]
DAILY_DRIVER = ROOT / 'data/sidebar/daily-driver.kdl'
U32, U64, Size, Ptr = C.c_uint32, C.c_uint64, C.c_size_t, C.c_void_p

class Text(C.Structure):
    _fields_ = [('data', C.c_char_p), ('len', Size)]
    @classmethod
    def of(cls, value):
        value = value.encode() if isinstance(value, str) else value
        return cls(value, len(value))
    def string(self):
        return C.string_at(self.data, self.len).decode() if self.len else ''

class Entity(C.Structure):
    _fields_ = [('provider', Text), ('kind', Text), ('id', Text)]


class WorkspaceId(C.Structure):
    _fields_ = [('bytes', C.c_uint8 * 16)]


# This test names workspaces by small numbers: Workspace ID n is n in the
# last eight bytes, big-endian; 0 is none.
def workspace_id(number):
    result = WorkspaceId()
    for i, byte in enumerate(number.to_bytes(8, 'big')):
        result.bytes[8 + i] = byte
    return result


def workspace_number(identity):
    return int.from_bytes(bytes(identity.bytes), 'big')


def workspace_text(number):
    raw = bytes(workspace_id(number).bytes).hex()
    return '-'.join([raw[:8], raw[8:12], raw[12:16], raw[16:20], raw[20:]])


class Node(C.Structure):
    _fields_ = [('parent', Size), ('is_section', U32), ('key', Text), ('entity', Entity), ('stale', U32)] + [
        (x, Text) for x in ['label', 'layout', 'form', 'loop_key']] + [
        ('state', U32), ('workspace', WorkspaceId)] + [(x, U32) for x in
        ['selected', 'openable', 'collapsed', 'pinned']] + [
        ('default_host', Text), ('has_order', U32), ('order', C.c_int64)] + [(x, Size) for x in
        ['first_field', 'field_count', 'first_detail', 'detail_count', 'first_control', 'control_count', 'activate', 'toggle',
         'copy_url']]
    entity_kind = property(lambda self: self.entity.kind)
    entity_id = property(lambda self: self.entity.id)
    workspace_id = property(lambda self: workspace_number(self.workspace))


class Field(C.Structure):
    _fields_ = [("text", Text), ("class_", U32), ("has_priority", U32), ("priority", C.c_int64)]


class Control(C.Structure):
    _fields_ = [("kind", U32), ("label", Text), ("glyph", Text), ("action", Size),
                ("value_kind", U32), ("checked", U32), ("value", Text), ("variable", Text), ("persist", U32)]


class Effect(C.Structure):
    _fields_ = [('kind', U32), ('request_id', U64), ('workspace', WorkspaceId), ('kept', U32), ('entity', Entity)] + [
        (x, Text) for x in ['name', 'recipe']] + [('has_cwd', U32), ('cwd', Text),
        ('has_primary_target', U32), ('primary_target', Text)]
    workspace_id = property(lambda self: workspace_number(self.workspace))


class StripEntry(C.Structure):
    _fields_ = [('section', U32), ('entity', Entity), ('status', Text), ('attention', U32), ('icon', Text)]


class Strip(C.Structure):
    _fields_ = [('entries', C.POINTER(StripEntry)), ('count', Size)]


class Workspace(C.Structure):
    _fields_ = [('id', WorkspaceId), ('position', Size), ('name', Text), ('selected', U32)]

    def __init__(self, number=0, position=0, name=None, selected=0):
        super().__init__(workspace_id(number), position, name or Text(), selected)


# Every patch comes from one subscription.
PROVIDER = Text.of('native-test')


def load(path):
    lib = C.CDLL(str(path))
    signatures = {
        'abi_version': (U32, []),
        'create': (Ptr, [C.c_char_p, Size, Ptr]), 'destroy': (None, [Ptr]),
        'configure': (U32, [Ptr, Text, Ptr]),
        'tick': (U32, [Ptr, U64, Ptr]),
        'snapshot_is_current': (U32, [Ptr, Ptr, Ptr]),
        'snapshot_field': (U32, [Ptr, Size, C.POINTER(Field)]),
        'apply_patch_json': (U32, [Ptr, U64, Text, Text, Ptr]),
        'provider_set_stale': (U32, [Ptr, Text, U32, Ptr]),
        'snapshot_acquire': (Ptr, [Ptr, Ptr]), 'snapshot_release': (None, [Ptr]),
        'snapshot_node_count': (Size, [Ptr]), 'snapshot_node': (U32, [Ptr, Size, C.POINTER(Node)]),
        'snapshot_control': (U32, [Ptr, Size, C.POINTER(Control)]),
        'snapshot_diagnostic_count': (Size, [Ptr]),
        'dispatch': (U32, [Ptr, Ptr, Size, Ptr]), 'effects_take': (Ptr, [Ptr, Ptr]),
        'effects_count': (Size, [Ptr]), 'effects_get': (U32, [Ptr, Size, C.POINTER(Effect)]),
        'effects_release': (None, [Ptr]), 'complete': (U32, [Ptr, U64, U32, WorkspaceId, Text, Ptr]),
        'observe': (U32, [Ptr, C.POINTER(Workspace), Size, Ptr, Size, Ptr]),
        'strip_get': (C.POINTER(Strip), [Ptr, Entity, Ptr]), 'strip_free': (None, [C.POINTER(Strip)]),
    }
    for name, (result, args) in signatures.items():
        fn = getattr(lib, 'wheelhouse_' + name)
        fn.restype, fn.argtypes = result, args
    assert lib.wheelhouse_abi_version() == 22
    # The tests' own forms: patches from PROVIDER, workspaces by number.
    apply_patch_json, complete = lib.wheelhouse_apply_patch_json, lib.wheelhouse_complete
    lib.wheelhouse_apply_patch_json = lambda core, now, json, error: apply_patch_json(core, now, PROVIDER, json, error)
    lib.wheelhouse_complete = lambda core, request, outcome, number, message, error: complete(
        core, request, outcome, workspace_id(number), message, error)
    return lib




def typed(value):
    if isinstance(value, bool):
        return {'type': 'bool', 'value': value}
    if isinstance(value, list):
        refs = all(isinstance(item, dict) for item in value)
        return {'type': 'entity-refs' if refs else 'string-list', 'value': value}
    return {'type': 'text', 'value': value}


def patch(kind, identity, **facts):
    """An entity's facts as flotillad's tables give them: named by its
    address, labelled by it unless the facts say otherwise."""
    facts = {'entity.kind': kind, 'entity.id': identity, 'display.label': identity, **facts}
    return update(kind, identity, **facts)


def update(kind, identity, **facts):
    """A producer's partial update: only the facts it changes."""
    return {'type': 'metadata-patch', 'target': {'kind': 'entity', 'value': {'kind': kind, 'id': identity}},
            'source_id': 'native-test', 'set': {k: {'value': typed(v)} for k, v in facts.items()}, 'unset': []}


def parent(kind, identity):
    return [{'kind': kind, 'id': identity}]


def cr(repo, number):
    return f'forge:fixture/repo:flotilla-org%2F{repo}/cr:{number}'


# The test's own entities, by address.
PROJECT = 'project:p'
CONVOY = 'project:p/convoy:c'
OTHER_CONVOY = 'project:p/convoy:c2'
SESSION = 'host:h/convoy:c/role:coder/session:s1'
ISSUE = 'forge:fixture/repo:flotilla-org%2Fwheelhouse/issue:1'
# The fixture's (data/sidebar/fixture.jsonl).
BUILD = 'project:p/convoy:build'
READINESS_CONVOY = 'project:p/convoy:readiness'
SUPERSEDED = 'project:p/convoy:superseded'
LANDED = 'project:p/convoy:landed'
FIXTURE_ISSUE = 'forge:fixture/repo:flotilla-org%2Fwheelhouse/issue:137'
# Every readiness a change request's chip presents (wheelhouse-tables'
# readiness.rs).
READINESS = ['ready_to_merge', 'ci_failing', 'awaiting_review_response', 'conflicting', 'draft',
             'checks_pending', 'review_required', 'merged_not_landed', 'closed', 'unknown']


class NativeSidebarTests(unittest.TestCase):
    def setUp(self):
        self.core = None
        self.reset_core()
        self.facts = [patch('project', PROJECT, **{'display.label': 'p', 'subject.state': 'Active'}),
                      patch('convoy', CONVOY, **{'display.label': 'c', 'subject.parent': parent('project', PROJECT),
                            'subject.state': 'Active', 'action.primary.recipe': 'flotilla attach --host test terminal'}),
                      patch('convoy', OTHER_CONVOY, **{'display.label': 'c2', 'subject.parent': parent('project', PROJECT),
                            'subject.state': 'Active'}),
                      patch('session', SESSION, **{'display.label': 'coder', 'subject.parent': parent('convoy', CONVOY),
                            'subject.state': 'Live', 'action.primary.recipe': 'flotilla attach terminal'}),
                      patch('issue', ISSUE, **{'display.label': 'flotilla-org/wheelhouse#1', 'subject.parent': parent('convoy', CONVOY)})]
        for item in self.facts:
            self.assertEqual(lib.wheelhouse_apply_patch_json(self.core, 0, Text.of(json.dumps(item)), None), 1)
        self.snapshots = []

    def reset_core(self):
        # A fresh core is the process boundary used by the host restart path.
        for snapshot in getattr(self, 'snapshots', []):
            lib.wheelhouse_snapshot_release(snapshot)
        if self.core:
            lib.wheelhouse_destroy(self.core)
        config = DAILY_DRIVER.read_bytes()
        error = C.c_char_p()
        self.core = lib.wheelhouse_create(config, len(config), C.byref(error))
        self.assertTrue(self.core, error.value)
        self.snapshots = []

    def test_region_hints_match_shipped_order(self):
        # Shipped placement hints preserve today's order across the native ABI.
        _, nodes = self.snapshot()
        hints_seen = [(n.key.string(), n.default_host.string(), n.has_order, n.order) for n in nodes if n.is_section]
        # The workspace fallback is always emitted, unhinted; Wheelhouse places it last.
        # Running sessions are rows of their convoys: there is no Sessions region.
        self.assertEqual(hints_seen, [('tree', 'sidebar', 1, 10), ('git', 'sidebar', 1, 40),
                                     ('local', 'sidebar', 1, 50), ('.unplaced', '', 0, 0)])

    def open_workspace(self, identity, workspace_id):
        snapshot, nodes = self.snapshot()
        node = next(n for n in nodes if n.entity_id.string() == identity)
        kind, request, _, _ = self.dispatch(snapshot, node.activate)
        self.assertEqual(kind, 1)
        self.assertTrue(lib.wheelhouse_complete(self.core, request, 1, workspace_id, Text.of(''), None))
        workspace = Workspace(workspace_id, 0, Text.of(identity), 1)
        self.assertTrue(lib.wheelhouse_observe(self.core, C.byref(workspace), 1, None, 0, None))

    def publish_fixture(self):
        for line in (ROOT / 'data/sidebar/fixture.jsonl').read_text().splitlines():
            item = json.loads(line)
            item['source_id'] = 'native-test'
            self.assertEqual(lib.wheelhouse_apply_patch_json(self.core, 0, Text.of(json.dumps(item)), None), 1)

    def values(self, snapshot, node, detail=False):
        start, count = (node.first_detail, node.detail_count) if detail else (node.first_field, node.field_count)
        result = []
        for index in range(start, start + count):
            field = Field()
            self.assertTrue(lib.wheelhouse_snapshot_field(snapshot, index, C.byref(field)))
            result.append(field.text.string())
        return result

    def children(self, nodes, identity):
        parent = next(i for i, n in enumerate(nodes) if n.entity_id.string() == identity)
        return [n for n in nodes if n.parent == parent]

    def section(self, nodes, key):
        index = next(i for i, n in enumerate(nodes) if n.is_section and n.key.string() == key)
        return [n for n in nodes if n.parent == index]

    @unittest.skipUnless(shutil.which('cc') or (os.environ.get('CI') == 'true' and sys.platform != 'win32'),
                         'A C compiler is required for the standalone layout test')
    def test_chip_layout_name_floor_and_attention(self):
        self.assertIsNotNone(shutil.which('cc'), 'C compiler required for Unix CI width coverage')
        # Exercise the production resolver with measured widths independent of
        # the native display. Status space is subtracted by the caller.
        import subprocess
        import tempfile
        source = r"""
#include <assert.h>
#include "uishell/uishell_sidebar_chips.h"
int main(void) {
  // A name fades rather than abbreviating: it gives way to its floor (80)
  // before any chip folds.
  float names = 180;
  UIShell_ChipMeasure chips[] = {{50, 1, 0, 0}, {60, 1, 0, 0}, {35, 0, 0, 0}, {35, 0, 0, 0}};
  UIShell_ChipLayout r = uishell_chip_layout(400, names, 80, chips, 4, 30);
  assert(r.folded == 0 && r.name_width == 220);
  r = uishell_chip_layout(320, names, 80, chips, 4, 30);
  assert(r.folded == 0 && r.name_width == 140);
  r = uishell_chip_layout(260, names, 80, chips, 4, 30);
  assert(r.folded == 0 && r.name_width == 80);
  r = uishell_chip_layout(240, names, 80, chips, 4, 30);
  assert(r.folded == 2 && !chips[0].folded && !chips[1].folded);
  assert(chips[2].folded && chips[3].folded && r.chip_width == 140);
  // Activity/selection pins a workspace even when it is last in order.
  chips[3].attention = 1;
  r = uishell_chip_layout(240, names, 80, chips, 4, 30);
  assert(r.folded == 1 && chips[2].folded && !chips[3].folded);
  assert(r.content_width > r.chip_width);
  // Impossible widths retain attention in the scrollable viewport, with
  // nonnegative name/viewport widths and the same caller-owned status slot.
  r = uishell_chip_layout(50, names, 80, chips, 4, 30);
  assert(!chips[0].folded && !chips[1].folded && !chips[3].folded);
  assert(r.name_width == 0 && r.chip_width == 50);
  r = uishell_chip_layout(400, names, 80, chips, 4, 30);
  assert(r.folded == 0 && !chips[2].folded);
  // Owner policy: an unopened action folds before a later quiet issue.
  // Generate widths spanning no fold, one fold, both folds and clipping.
  UIShell_ChipMeasure mixed[] = {{60, 0, 0, 1}, {50, 0, 0, 0}};
  for(int width = 0; width <= 300; width++) {
    r = uishell_chip_layout(width, names, 80, mixed, 2, 30);
    assert(!mixed[1].folded || mixed[0].folded);
    assert(r.name_width >= 0 && r.chip_width >= 0);
  }
  r = uishell_chip_layout(160, names, 80, mixed, 2, 30);
  assert(r.folded == 1 && mixed[0].folded && !mixed[1].folded);
  // At tighter width both classes must fold, after unopened-only folding above.
  r = uishell_chip_layout(80, names, 80, mixed, 2, 30);
  assert(r.folded == 2 && mixed[0].folded && mixed[1].folded);
  mixed[0].attention = 1;
  r = uishell_chip_layout(160, names, 80, mixed, 2, 30);
  assert(!mixed[0].folded && mixed[1].folded);
  return 0;
}
"""
        with tempfile.TemporaryDirectory() as directory:
            source_file = Path(directory) / 'chips.c'
            source_file.write_text(source)
            executable = Path(directory) / 'chips'
            subprocess.run(['cc', '-std=c99', '-Wall', '-Werror', '-I', str(ROOT / 'native/src'),
                            str(source_file), '-o', str(executable)], check=True)
            subprocess.run([str(executable)], check=True)

    # The fixture through the real core: a convoy's change requests and issue
    # are inline chips under it, joined by their parents, each kind by label;
    # one linked to two convoys is under both; finished convoys and issues
    # follow their toggles; only running sessions are rows, under their convoys.
    def test_fixture_chips_join_their_convoys_by_parent(self):
        self.publish_fixture()
        snapshot, nodes = self.snapshot()
        subjects = [n for n in self.children(nodes, BUILD) if n.entity_kind.string() in ('cr', 'issue')]
        self.assertEqual([n.entity_id.string() for n in subjects],
                         [cr('cleat', 1000), cr('wheelhouse', 2508), cr('wheelhouse', 281), FIXTURE_ISSUE])
        self.assertTrue(all(n.layout.string() == 'inline' for n in subjects))
        # Readiness is presented (the chip's status), not a field. Each
        # names its repository by the shortest prefix of its name no other
        # repository in the tree shares (cleat, fearnought, wheelhouse).
        self.assertEqual([self.values(snapshot, n) for n in subjects], [
            ['c!1000', 'cr'], ['w!2508', 'cr'], ['w!281', 'cr'], ['w#137', 'issue']])
        readiness = [n for n in self.children(nodes, READINESS_CONVOY) if n.entity_kind.string() == 'cr']
        self.assertTrue(readiness)
        self.assertTrue(all(self.values(snapshot, n)[0].startswith('f!') for n in readiness))
        self.assertEqual([[v for v in self.values(snapshot, n, detail=True) if v.startswith('Readiness:')] for n in subjects], [
            ['Readiness: ci_failing'], ['Readiness: awaiting_review_response'], ['Readiness: ready_to_merge'], []])
        self.assertIn('host:h/convoy:build/role:reviewer/session:s2', [n.entity_id.string() for n in self.children(nodes, BUILD)])
        sessions = [n.entity_id.string() for n in nodes if n.entity_kind.string() == 'session']
        self.assertIn('host:h/convoy:multi/role:coder/session:s1', sessions)
        ids = [n.entity_id.string() for n in nodes]
        self.assertNotIn('host:h/convoy:multi/role:planner/session:s0', ids)
        self.assertNotIn(SUPERSEDED, ids)
        self.assertNotIn(LANDED, ids)
        self.toggle_variable('Show finished')
        _, nodes = self.snapshot()
        self.assertEqual([n.entity_id.string() for n in self.children(nodes, SUPERSEDED)], [cr('wheelhouse', 281)])
        self.assertIn(LANDED, [n.entity_id.string() for n in nodes])
        self.toggle_variable('Issues')
        _, nodes = self.snapshot()
        self.assertNotIn(FIXTURE_ISSUE, [n.entity_id.string() for n in nodes])

    # Each readiness the fixture gives is its chip's, and a change request's
    # chip follows its readiness through every value, in its hover and in its
    # convoy's strip. No readiness hides a chip: the daily driver has no
    # finished rule for change requests.
    def test_chip_readiness_follows_its_change_request(self):
        self.publish_fixture()
        snapshot, nodes = self.snapshot()
        given = [[v for v in self.values(snapshot, n, detail=True) if v.startswith('Readiness:')]
                 for n in self.children(nodes, READINESS_CONVOY)]
        self.assertEqual(given, [['Readiness: ' + r] for r in ['conflicting', 'draft', 'checks_pending', 'review_required',
                                                               'merged_not_landed', 'closed', 'unknown', 'unknown']])
        pr = cr('wheelhouse', 281)
        for readiness in READINESS:
            # A producer's partial update: no identity or label.
            self.apply_fact(update('cr', pr, **{'change_request.readiness': readiness}))
            snapshot, nodes = self.snapshot()
            chip = next(n for n in self.children(nodes, BUILD) if n.entity_id.string() == pr)
            self.assertIn('Readiness: ' + readiness, self.values(snapshot, chip, detail=True))
            self.assertIn(('linked', 'cr/' + pr, readiness), self.strip('convoy', BUILD, status=True))

    # A linked change request or issue has no URL: activating its chip
    # inspects it, and its hover gives what its rows observed.
    def test_linked_subjects_inspect_and_detail_their_rows(self):
        self.publish_fixture()
        for identity in (cr('wheelhouse', 281), FIXTURE_ISSUE):
            # Inspecting changes the snapshot.
            snapshot, nodes = self.snapshot()
            node = next(n for n in nodes if n.entity_id.string() == identity)
            self.assertFalse(node.openable)
            self.assertEqual(node.copy_url, Size(-1).value)
            self.assertEqual(self.dispatch(snapshot, node.activate)[0], 2)  # inspect, no URL launch
        pr = next(n for n in nodes if n.entity_id.string() == cr('cleat', 1000))
        details = self.values(snapshot, pr, detail=True)
        for expected in ['Readiness: ci_failing', 'operator']:
            self.assertIn(expected, details)

    def apply_fact(self, item):
        self.assertEqual(lib.wheelhouse_apply_patch_json(self.core, 1, Text.of(json.dumps(item)), None), 1)

    # A workspace opened on a subject survives the host's restart seam: it
    # saves only the subject's identity, a fresh core replays the producer's
    # facts (parents first or children first), and the latent row's effect
    # rebinds the existing workspace ID. This exercises the ABI, not native
    # CFG serialization.
    def test_workspace_restore_after_restart(self):
        for children_first in (False, True):
            with self.subTest(children_first=children_first):
                self.reset_core()
                for item in self.facts:
                    self.apply_fact(item)
                self.open_workspace(CONVOY, 44)
                saved = {'kind': 'convoy', 'id': CONVOY, 'workspace_id': 44}
                self.reset_core()
                for item in reversed(self.facts) if children_first else self.facts:
                    self.apply_fact(item)
                snapshot, nodes = self.snapshot()
                node = next(n for n in nodes if (n.entity_kind.string(), n.entity_id.string()) ==
                            (saved['kind'], saved['id']))
                self.assertTrue(node.openable)
                self.assertEqual(node.state, 1)  # latent, before host restore
                kind, request, _, _ = self.dispatch(snapshot, node.activate)
                self.assertEqual(kind, 1)
                self.assertTrue(lib.wheelhouse_complete(self.core, request, 1, saved['workspace_id'], Text.of(''), None))
                workspace = Workspace(saved['workspace_id'], 0, Text.of('c'), 1)
                self.assertTrue(lib.wheelhouse_observe(self.core, C.byref(workspace), 1, None, 0, None))
                snapshot, nodes = self.snapshot()
                node = next(n for n in nodes if n.entity_id.string() == CONVOY)
                self.assertEqual((node.state, node.workspace_id, node.selected), (3, 44, 1))
                self.assertEqual(self.values(snapshot, node)[2], '')  # live, not ended

    def test_git_fixture_groups_and_materializes_worktrees(self):
        for line in (ROOT / 'data/sidebar/git-fixture.jsonl').read_text().splitlines():
            self.assertEqual(lib.wheelhouse_apply_patch_json(self.core, 0, Text.of(line), None), 1)
        snapshot, nodes = self.snapshot()
        repos = [node for node in nodes if node.entity_kind.string() == 'repo']
        worktrees = [node for node in nodes if node.entity_kind.string() == 'worktree']
        self.assertEqual(len(repos), 2)
        self.assertEqual(len(worktrees), 4)
        for node in worktrees:
            parent = nodes[node.parent]
            self.assertEqual(parent.entity_kind.string(), 'repo')
            self.assertIn(parent.entity_id.string().split('/')[-1], node.entity_id.string())
            self.assertEqual(node.state, 1)  # latent
            fields = []
            for index in range(node.first_field, node.first_field + node.field_count):
                field = Field()
                self.assertEqual(lib.wheelhouse_snapshot_field(snapshot, index, C.byref(field)), 1)
                fields.append(field.text.string())
            self.assertTrue(any(text.startswith('dirty:') for text in fields), fields)
        self.assertEqual(lib.wheelhouse_dispatch(self.core, snapshot, worktrees[0].activate, None), 1)
        batch = lib.wheelhouse_effects_take(self.core, None)
        effect = Effect()
        self.assertEqual(lib.wheelhouse_effects_get(batch, 0, C.byref(effect)), 1)
        self.assertEqual(effect.recipe.string(), '/bin/sh')
        self.assertEqual(effect.has_cwd, 1)
        self.assertEqual(effect.cwd.string(), worktrees[0].entity_id.string())
        lib.wheelhouse_effects_release(batch)

    def test_snapshot_validity_tracks_core_changes(self):
        displayed = lib.wheelhouse_snapshot_acquire(self.core, None)
        self.snapshots.append(displayed)
        self.assertEqual(lib.wheelhouse_snapshot_is_current(self.core, displayed, None), 1)
        self.assertEqual(lib.wheelhouse_tick(self.core, 100, None), 1)
        self.assertEqual(lib.wheelhouse_snapshot_is_current(self.core, displayed, None), 1)
        change = update('convoy', CONVOY, **{'action.primary.recipe': 'exec changed'})
        self.assertEqual(lib.wheelhouse_apply_patch_json(self.core, 100, Text.of(json.dumps(change)), None), 1)
        self.assertEqual(lib.wheelhouse_snapshot_is_current(self.core, displayed, None), 0)
        fresh = lib.wheelhouse_snapshot_acquire(self.core, None)
        self.snapshots.append(fresh)
        self.assertEqual(lib.wheelhouse_apply_patch_json(self.core, 200, Text.of(json.dumps(change)), None), 1)
        self.assertEqual(lib.wheelhouse_snapshot_is_current(self.core, fresh, None), 1)

    def test_finished_toggle_keeps_failures_and_active_entries(self):
        # Landed and Abandoned convoys follow Show finished; any other state,
        # one the daily driver doesn't name included, stays.
        states = ('Active', 'Landed', 'Abandoned', 'Failed', 'Pending')
        for state in states:
            self.apply_fact(patch('convoy', 'project:p/convoy:' + state.lower(),
                                  **{'subject.parent': parent('project', PROJECT), 'subject.state': state}))
        for show in (False, True, False):
            snapshot, nodes = self.snapshot()
            ids = {node.entity_id.string() for node in nodes}
            for state in ('Active', 'Failed', 'Pending'):
                self.assertIn('project:p/convoy:' + state.lower(), ids)
            for state in ('Landed', 'Abandoned'):
                self.assertEqual('project:p/convoy:' + state.lower() in ids, show)
            controls = []
            for node in nodes:
                for index in range(node.first_control, node.first_control + node.control_count):
                    control = Control()
                    self.assertTrue(lib.wheelhouse_snapshot_control(snapshot, index, C.byref(control)))
                    if control.label.string() == 'Show finished':
                        controls.append(control)
            self.assertEqual(len(controls), 1)
            self.assertEqual(bool(controls[0].checked), show)
            self.assertTrue(lib.wheelhouse_dispatch(self.core, snapshot, controls[0].action, None))

    def tearDown(self):
        for snapshot in self.snapshots:
            lib.wheelhouse_snapshot_release(snapshot)
        lib.wheelhouse_destroy(self.core)

    def snapshot(self):
        snapshot = lib.wheelhouse_snapshot_acquire(self.core, None)
        self.assertTrue(snapshot)
        self.snapshots.append(snapshot)
        self.assertEqual(lib.wheelhouse_snapshot_diagnostic_count(snapshot), 0)
        nodes = []
        for i in range(lib.wheelhouse_snapshot_node_count(snapshot)):
            node = Node()
            self.assertEqual(lib.wheelhouse_snapshot_node(snapshot, i, C.byref(node)), 1)
            nodes.append(node)
        return snapshot, nodes

    def dispatch(self, snapshot, action):
        self.assertEqual(lib.wheelhouse_dispatch(self.core, snapshot, action, None), 1)
        batch = lib.wheelhouse_effects_take(self.core, None)
        self.assertEqual(lib.wheelhouse_effects_count(batch), 1)
        effect = Effect()
        lib.wheelhouse_effects_get(batch, 0, C.byref(effect))
        result = (effect.kind, effect.request_id, effect.workspace_id, effect.recipe.string())
        lib.wheelhouse_effects_release(batch)
        return result

    def toggle_variable(self, label):
        snapshot, nodes = self.snapshot()
        for node in nodes:
            for index in range(node.first_control, node.first_control + node.control_count):
                control = Control()
                self.assertTrue(lib.wheelhouse_snapshot_control(snapshot, index, C.byref(control)))
                if control.label.string() == label:
                    self.assertTrue(lib.wheelhouse_dispatch(self.core, snapshot, control.action, None))
                    return
        self.fail('no control ' + label)

    # Lifecycle scenario through the real daily-driver KDL and C ABI: an ended
    # workspace stays on its subject, follows Show finished, and remains focusable.
    def test_ended_workspace_retains_subject_after_producer_removal(self):
        self.open_workspace(CONVOY, 42)
        # Removal has the real producer shape: every fact of the row unset.
        convoy = next(item for item in self.facts if item['target']['value']['id'] == CONVOY)
        self.apply_fact(dict(convoy, set={}, unset=list(convoy['set'])))
        _, nodes = self.snapshot()
        self.assertTrue(any(n.workspace_id == 42 for n in nodes))
        self.toggle_variable('Show finished')
        snapshot, nodes = self.snapshot()
        retained = next(n for n in nodes if n.workspace_id == 42 and n.entity_id.string() == CONVOY)
        self.assertEqual((retained.entity_kind.string(), retained.entity_id.string(), retained.state), ('convoy', CONVOY, 3))
        self.assertEqual(self.values(snapshot, retained)[2], 'ended')
        project = nodes[retained.parent]
        self.assertEqual((project.entity_kind.string(), project.entity_id.string()), ('project', PROJECT))
        self.assertFalse(any(n.entity_kind.string() == '.workspace' for n in nodes))
        kind, request, identity, _ = self.dispatch(snapshot, retained.activate)
        self.assertEqual((kind, identity), (0, 42))
        self.assertTrue(lib.wheelhouse_complete(self.core, request, 0, 0, Text.of(''), None))
        self.assertTrue(lib.wheelhouse_observe(self.core, None, 0, None, 0, None))
        _, nodes = self.snapshot()
        self.assertFalse(any(n.workspace_id == 42 for n in nodes))

    def test_open_ended_subject_is_visible_with_show_finished_off(self):
        # Owner ruling on #188: the open ended subject remains reachable in its
        # original project path, marked ended, without enabling Show finished.
        self.open_workspace(CONVOY, 42)
        self.apply_fact(update('convoy', CONVOY, **{'subject.state': 'Landed'}))
        snapshot, nodes = self.snapshot()
        live = [n for n in nodes if n.workspace_id == 42]
        self.assertTrue(live, 'open ended workspace has no sidebar entry')
        convoy = next(n for n in live if n.entity_id.string() == CONVOY)
        self.assertEqual(nodes[convoy.parent].entity_id.string(), PROJECT)
        self.assertEqual(self.values(snapshot, convoy)[2], 'ended')
        self.assertTrue(lib.wheelhouse_observe(self.core, None, 0, None, 0, None))
        _, nodes = self.snapshot()
        self.assertFalse(any(n.entity_id.string() == CONVOY for n in nodes))

    def test_local_sidebar_has_only_observed_workspaces(self):
        lib.wheelhouse_destroy(self.core)
        config = (ROOT / 'data/sidebar/local.kdl').read_bytes()
        self.core = lib.wheelhouse_create(config, len(config), None)
        self.assertTrue(self.core)
        _, nodes = self.snapshot()
        self.assertFalse(any(not n.is_section or n.control_count for n in nodes))
        workspaces = (Workspace * 2)(Workspace(70, 0, Text.of('local'), 0),
                                     Workspace(71, 1, Text.of('local'), 1))
        self.assertEqual(lib.wheelhouse_observe(self.core, workspaces, 2, None, 0, None), 1)
        snapshot, nodes = self.snapshot()
        entries = [n for n in nodes if not n.is_section]
        self.assertEqual([n.workspace_id for n in entries], [70, 71])
        self.assertTrue(all(n.entity_kind.string() == '.workspace' for n in entries))
        self.assertTrue(all(n.control_count == 0 for n in nodes))
        kind, request, identity, _ = self.dispatch(snapshot, entries[1].activate)
        self.assertEqual((kind, identity), (0, 71))
        self.assertEqual(lib.wheelhouse_complete(self.core, request, 0, 0, Text.of(''), None), 1)
        workspaces[0].name = Text.of('Renamed')
        self.assertEqual(lib.wheelhouse_observe(self.core, workspaces, 1, None, 0, None), 1)
        _, nodes = self.snapshot()
        self.assertEqual([(n.workspace_id, n.label.string()) for n in nodes if not n.is_section], [(70, 'Renamed')])

    def test_coverage_after_withdrawal_restart_and_unplaced_kind(self):
        # Unobserved subjects retain exact inventory IDs at the top of the
        # tree, including after a fresh core simulates daemon restart; a kind
        # no rule lists is a row under its parent, by the default rule.
        # Nothing lands in Other workspaces.
        for scenario in ('withdrawn', 'restart', 'unplaced-kind'):
            with self.subTest(scenario=scenario):
                if scenario == 'restart':
                    self.reset_core()
                kind = 'unplaced' if scenario == 'unplaced-kind' else 'convoy'
                identity = 'project:p/convoy:missing'
                item = patch(kind, identity, **{'subject.parent': parent('project', PROJECT),
                                                'subject.state': 'Active', 'action.primary.recipe': 'exec sh'})
                if scenario == 'withdrawn':
                    # Entity facts don't expire: the producer unsets them.
                    self.assertTrue(lib.wheelhouse_apply_patch_json(self.core, 10, Text.of(json.dumps(item)), None))
                    withdrawal = dict(item, set={}, unset=list(item['set']))
                    self.assertTrue(lib.wheelhouse_apply_patch_json(self.core, 12, Text.of(json.dumps(withdrawal)), None))
                elif scenario == 'unplaced-kind':
                    # Its parent, which the restart took away.
                    self.assertTrue(lib.wheelhouse_apply_patch_json(self.core, 12, Text.of(json.dumps(self.facts[0])), None))
                    self.assertTrue(lib.wheelhouse_apply_patch_json(self.core, 12, Text.of(json.dumps(item)), None))
                binding = patch(kind, identity)
                binding['target'] = {'kind': 'tab', 'value': workspace_text(70)}
                self.assertTrue(lib.wheelhouse_apply_patch_json(self.core, 12, Text.of(json.dumps(binding)), None))
                workspace = Workspace(70, 0, Text.of('Open workspace'), 1)
                self.assertTrue(lib.wheelhouse_observe(self.core, C.byref(workspace), 1, None, 0, None))
                snapshot, nodes = self.snapshot()
                entries = [n for n in nodes if n.workspace_id == 70]
                self.assertEqual(len(entries), 1)
                if scenario == 'unplaced-kind':
                    self.assertEqual((entries[0].entity_kind.string(), entries[0].selected), ('unplaced', 1))
                    self.assertEqual(nodes[entries[0].parent].entity_id.string(), PROJECT)
                else:
                    self.assertEqual((entries[0].entity_kind.string(), entries[0].selected), ('.workspace', 1))
                    self.assertEqual(self.values(snapshot, nodes[entries[0].parent]), ['Projects'])
                self.assertEqual(self.section(nodes, '.unplaced'), [])
                kind, request, identity, _ = self.dispatch(snapshot, entries[0].activate)
                self.assertEqual((kind, identity), (0, 70))
                self.assertTrue(lib.wheelhouse_complete(self.core, request, 0, 0, Text.of(''), None))
                self.assertTrue(lib.wheelhouse_observe(self.core, None, 0, None, 0, None))

    def test_unplaced_workspaces_focus_exact_ids_and_reject_stale_actions(self):
        workspaces = (Workspace * 2)(Workspace(70, 0, Text.of('local'), 0),
                                     Workspace(71, 1, Text.of('local'), 1))
        self.assertEqual(lib.wheelhouse_observe(self.core, workspaces, 2, None, 0, None), 1)
        snapshot, nodes = self.snapshot()
        fallback = [n for n in nodes if n.entity_kind.string() == '.workspace']
        self.assertEqual([n.workspace_id for n in fallback], [70, 71])
        self.assertEqual([n.selected for n in fallback], [0, 1])
        self.assertNotEqual(fallback[0].key.string(), fallback[1].key.string())
        kind, request, identity, _ = self.dispatch(snapshot, fallback[1].activate)
        self.assertEqual((kind, identity), (0, 71))
        self.assertEqual(lib.wheelhouse_complete(self.core, request, 0, 0, Text.of(''), None), 1)
        self.assertEqual(lib.wheelhouse_observe(self.core, workspaces, 1, None, 0, None), 1)
        self.assertEqual(lib.wheelhouse_dispatch(self.core, snapshot, fallback[1].activate, None), 0)
        _, nodes = self.snapshot()
        self.assertEqual([n.workspace_id for n in nodes if n.entity_kind.string() == '.workspace'], [70])

    # Terminal states retain open workspaces. Stale facts preserve that history;
    # fresh lifecycle evidence reconciles it when the provider reconnects.
    def test_finished_open_workspace_stays_visible_with_show_finished_off(self):
        self.open_workspace(CONVOY, 42)
        for state in ('Landed', 'Active'):
            if state == 'Active':
                self.assertTrue(lib.wheelhouse_provider_set_stale(self.core, PROVIDER, 1, None))
            self.apply_fact(update('convoy', CONVOY, **{'subject.state': state}))
            _, nodes = self.snapshot()
            self.assertTrue(any(n.workspace_id == 42 for n in nodes))
        self.toggle_variable('Show finished')
        snapshot, nodes = self.snapshot()
        live = next(n for n in nodes if n.entity_id.string() == CONVOY and n.workspace_id == 42)
        self.assertEqual(self.values(snapshot, live)[2], 'ended')
        self.assertTrue(live.stale)
        self.assertTrue(lib.wheelhouse_provider_set_stale(self.core, PROVIDER, 0, None))
        snapshot, nodes = self.snapshot()
        live = next(n for n in nodes if n.entity_id.string() == CONVOY and n.workspace_id == 42)
        self.assertNotEqual(self.values(snapshot, live)[2], 'ended')
        self.assertFalse(live.stale)
        kind, request, identity, _ = self.dispatch(snapshot, live.activate)
        self.assertEqual((kind, identity), (0, 42))
        self.assertTrue(lib.wheelhouse_complete(self.core, request, 0, 0, Text.of(''), None))

    def test_hover_details_use_templates_without_changing_compact_rows(self):
        self.apply_fact(update('convoy', CONVOY, **{'card.badges': ['ci', 'review']}))
        snapshot, nodes = self.snapshot()
        convoy = next(n for n in nodes if n.entity_id.string() == CONVOY)
        detail = self.values(snapshot, convoy, detail=True)
        self.assertIn('Status: Active', detail)
        self.assertIn('ci, review', detail)
        compact = self.values(snapshot, convoy)
        self.assertNotIn('Status: Active', compact)
        self.assertNotIn('ci, review', compact)
        project = next(n for n in nodes if n.entity_id.string() == PROJECT)
        self.assertIn('Status: Active', self.values(snapshot, project, detail=True))

    def test_hierarchy_and_truthful_openability(self):
        snapshot, nodes = self.snapshot()
        find = lambda identity: next(n for n in nodes if n.entity_id.string() == identity)
        self.assertEqual(nodes[find(CONVOY).parent].entity_id.string(), PROJECT)
        self.assertEqual(nodes[find(OTHER_CONVOY).parent].entity_id.string(), PROJECT)
        self.assertEqual(nodes[find(ISSUE).parent].entity_id.string(), CONVOY)
        # A running session is a row of its convoy.
        self.assertEqual(nodes[find(SESSION).parent].entity_id.string(), CONVOY)
        self.assertTrue(find(CONVOY).openable)
        self.assertTrue(find(SESSION).openable)
        self.assertFalse(find(ISSUE).openable)
        # A session is a workspace subject: it opens without an opening
        # recipe, its primary Slot unfilled until one arrives.
        bare = patch('session', 'host:h/convoy:c/role:bare/session:b', **{'subject.parent': parent('convoy', CONVOY),
                                                                          'subject.state': 'Live'})
        self.assertEqual(lib.wheelhouse_apply_patch_json(self.core, 0, Text.of(json.dumps(bare)), None), 1)
        snapshot, nodes = self.snapshot()
        find = lambda identity: next(n for n in nodes if n.entity_id.string() == identity)
        self.assertTrue(find('host:h/convoy:c/role:bare/session:b').openable)
        kind, _, _, recipe = self.dispatch(snapshot, find('host:h/convoy:c/role:bare/session:b').activate)
        self.assertEqual((kind, recipe), (1, ''))

    def test_siblings_keep_independent_bindings_when_parent_collapses(self):
        snapshot, nodes = self.snapshot()
        project = next(n for n in nodes if n.entity_id.string() == PROJECT)
        self.assertEqual(lib.wheelhouse_dispatch(self.core, snapshot, project.toggle, None), 1)
        snapshot, nodes = self.snapshot()
        children = self.children(nodes, PROJECT)
        self.assertEqual({n.entity_id.string() for n in children}, {CONVOY, OTHER_CONVOY})
        original_keys = {n.entity_id.string(): n.key.string() for n in children}
        self.assertTrue(next(n for n in nodes if n.entity_id.string() == PROJECT).collapsed)
        other = next(n for n in nodes if n.entity_id.string() == OTHER_CONVOY)
        kind, request, _, recipe = self.dispatch(snapshot, other.activate)
        self.assertEqual((kind, recipe), (1, ''))
        self.assertEqual(lib.wheelhouse_complete(self.core, request, 1, 43, Text.of(''), None), 1)
        workspace = Workspace(43, 0, Text.of('c2'), 1)
        self.assertEqual(lib.wheelhouse_observe(self.core, C.byref(workspace), 1, None, 0, None), 1)
        snapshot, nodes = self.snapshot()
        other = next(n for n in nodes if n.entity_id.string() == OTHER_CONVOY)
        convoy = next(n for n in nodes if n.entity_id.string() == CONVOY)
        self.assertEqual((other.workspace_id, other.selected), (43, 1))
        self.assertFalse(convoy.selected)
        self.assertEqual(other.key.string(), original_keys[OTHER_CONVOY])
        self.assertEqual(convoy.key.string(), original_keys[CONVOY])
        self.assertTrue(next(n for n in nodes if n.entity_id.string() == PROJECT).collapsed)
        kind, _, identity, _ = self.dispatch(snapshot, other.activate)
        self.assertEqual((kind, identity), (0, 43))

    def test_subject_selection_with_convoy_and_session_workspaces(self):
        # A convoy and its session can both own open workspaces. Only the
        # subject owns selection, however its rows are collapsed.
        self.open_workspace(CONVOY, 43)
        self.open_workspace(SESSION, 42)
        for selected in (42, 43):
            for project_closed in (False, True):
                for convoy_closed in (False, True):
                    with self.subTest(selected=selected, project=project_closed, convoy=convoy_closed):
                        for identity, closed in [(PROJECT, project_closed), (CONVOY, convoy_closed)]:
                            snap, nodes = self.snapshot()
                            node = next(n for n in nodes if n.entity_id.string() == identity)
                            if bool(node.collapsed) != closed:
                                self.assertTrue(lib.wheelhouse_dispatch(self.core, snap, node.toggle, None))
                        workspaces = (Workspace * 2)(Workspace(42, 0, Text.of('coder'), selected == 42),
                                                     Workspace(43, 1, Text.of('c'), selected == 43))
                        self.assertTrue(lib.wheelhouse_observe(self.core, workspaces, 2, None, 0, None))
                        _, nodes = self.snapshot()
                        convoy = next(n for n in nodes if n.entity_id.string() == CONVOY)
                        sessions = [n for n in nodes if n.entity_id.string() == SESSION]
                        self.assertEqual((convoy.workspace_id, bool(convoy.selected)), (43, selected == 43))
                        self.assertTrue(sessions)
                        self.assertTrue(all(n.workspace_id == 42 and bool(n.selected) == (selected == 42) for n in sessions))

    def test_nested_collapse_survives_refresh_and_parent_reopening(self):
        def toggle(identity):
            snapshot, nodes = self.snapshot()
            node = next(n for n in nodes if n.entity_id.string() == identity)
            self.assertNotEqual(node.toggle, Size(-1).value)
            self.assertEqual(lib.wheelhouse_dispatch(self.core, snapshot, node.toggle, None), 1)

        # Convoys start closed; c2 is opened away from that default.
        _, before = self.snapshot()
        self.assertTrue(all(n.collapsed for n in before if n.entity_id.string() in (CONVOY, OTHER_CONVOY)))
        toggle(OTHER_CONVOY)
        toggle(PROJECT)
        _, before = self.snapshot()
        keys = [(n.key.string(), n.parent) for n in before]
        # A producer update and host observation must not reset collapse, change
        # placement identities, or remove the children needed for reopening.
        self.apply_fact(update('issue', ISSUE, **{'display.label': 'renamed issue'}))
        self.assertEqual(lib.wheelhouse_observe(self.core, None, 0, None, 0, None), 1)
        _, after = self.snapshot()
        self.assertEqual([(n.key.string(), n.parent) for n in after], keys)
        find = lambda identity: next(n for n in after if n.entity_id.string() == identity)
        self.assertTrue(find(PROJECT).collapsed)
        self.assertTrue(find(CONVOY).collapsed)
        self.assertFalse(find(OTHER_CONVOY).collapsed)
        project_index = next(i for i, n in enumerate(after) if n.entity_id.string() == PROJECT)
        self.assertEqual(after[project_index + 1].parent, project_index)
        toggle(PROJECT)
        _, after = self.snapshot()
        self.assertFalse(find(PROJECT).collapsed)
        self.assertTrue(find(CONVOY).collapsed)
        self.assertFalse(find(OTHER_CONVOY).collapsed)
        # The renamed issue is still its convoy's chip, once.
        issues = [n for n in after if n.entity_id.string() == ISSUE]
        self.assertEqual([after[n.parent].entity_id.string() for n in issues], [CONVOY])
        self.assertEqual(issues[0].label.string(), 'renamed issue')
        toggle(CONVOY)
        _, after = self.snapshot()
        self.assertFalse(find(CONVOY).collapsed)

    def test_issues_toggle_filters_placements_and_restores_identity(self):
        snapshot, nodes = self.snapshot()
        original = next(n.key.string() for n in nodes if n.entity_id.string() == ISSUE)
        for checked in (True, False):
            controls = []
            for node in nodes:
                for index in range(node.first_control, node.first_control + node.control_count):
                    control = Control()
                    self.assertTrue(lib.wheelhouse_snapshot_control(snapshot, index, C.byref(control)))
                    if control.label.string() == 'Issues':
                        controls.append(control)
            self.assertEqual(len(controls), 1)
            self.assertEqual((controls[0].value_kind, bool(controls[0].checked)), (1, checked))
            self.assertTrue(lib.wheelhouse_dispatch(self.core, snapshot, controls[0].action, None))
            snapshot, nodes = self.snapshot()
            self.assertEqual(any(n.entity_id.string() == ISSUE for n in nodes), not checked)
            self.assertTrue(any(n.entity_id.string() == CONVOY for n in nodes))
        self.assertEqual(next(n.key.string() for n in nodes if n.entity_id.string() == ISSUE), original)

    def test_loop_keys_group_siblings_but_separate_placements_under_other_parents(self):
        # A change request linked to two convoys is a chip under each.
        both, sibling = cr('wheelhouse', 1), cr('wheelhouse', 2)
        self.apply_fact(patch('cr', both, **{'subject.parent': parent('convoy', CONVOY) + parent('convoy', OTHER_CONVOY)}))
        self.apply_fact(patch('cr', sibling, **{'subject.parent': parent('convoy', CONVOY)}))
        _, nodes = self.snapshot()
        keys = {}
        for node in nodes:
            if node.entity_id.string() not in (both, sibling):
                continue
            self.assertTrue(node.loop_key.len)
            keys.setdefault(node.entity_id.string(), []).append(node.loop_key.string())
        self.assertEqual(len(keys[both]), 2)
        self.assertEqual(keys[both][0], keys[sibling][0])
        self.assertNotEqual(keys[both][0], keys[both][1])

    def strip(self, kind, identity, status=False):
        strip = lib.wheelhouse_strip_get(self.core, Entity(PROVIDER, Text.of(kind), Text.of(identity)), None)
        self.assertTrue(strip)
        try:
            entries = [strip.contents.entries[i] for i in range(strip.contents.count)]
            return [('related' if e.section == 0 else 'linked', e.entity.kind.string() + '/' + e.entity.id.string())
                    + ((e.status.string(),) if status else ()) for e in entries]
        finally:
            lib.wheelhouse_strip_free(strip)

    def test_shipped_strips_list_related_workspaces_and_linked_items(self):
        # A subject names its parents.
        reviewer = 'host:h/convoy:c/role:reviewer/session:s2'
        for item in [patch('session', reviewer, **{'display.label': 'a', 'subject.parent': parent('convoy', CONVOY),
                                                   'subject.state': 'Live'}),
                     update('session', SESSION, **{'display.label': 'b'}),
                     patch('convoy', 'project:p/convoy:landed', **{'subject.parent': parent('project', PROJECT),
                                                                   'subject.state': 'Landed'}),
                     patch('cr', cr('wheelhouse', 12), **{'subject.parent': parent('convoy', CONVOY),
                                                          'change_request.readiness': 'draft'}),
                     patch('issue', 'forge:fixture/repo:flotilla-org%2Fwheelhouse/issue:3',
                           **{'subject.parent': parent('convoy', OTHER_CONVOY)}),
                     patch('session', 'host:h/session:orphan', **{'subject.state': 'Live'})]:
            self.apply_fact(item)
        # A convoy: its project, its sessions by label, then its change
        # requests and issues, each chip coloured as the sidebar colours it.
        self.assertEqual(self.strip('convoy', CONVOY, status=True), [
            ('related', 'project/' + PROJECT, 'Active'), ('related', 'session/' + reviewer, 'Live'),
            ('related', 'session/' + SESSION, 'Live'),
            ('linked', 'cr/' + cr('wheelhouse', 12), 'draft'), ('linked', 'issue/' + ISSUE, '')])
        # A session: its convoy, never its siblings.
        self.assertEqual(self.strip('session', SESSION), [('related', 'convoy/' + CONVOY)])
        # A project: its convoys that haven't landed.
        self.assertEqual(self.strip('project', PROJECT), [
            ('related', 'convoy/' + CONVOY), ('related', 'convoy/' + OTHER_CONVOY)])
        self.assertEqual(self.strip('session', 'host:h/session:orphan'), [])


if __name__ == '__main__':
    lib = load(Path(sys.argv.pop(1)))
    unittest.main()
