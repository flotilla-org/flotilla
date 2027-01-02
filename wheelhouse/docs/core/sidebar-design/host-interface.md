# The host interface (ABI 23)

What a host such as Wheelhouse uses to drive the core through its C ABI.
`crates/wheelhouse-ffi/include/wheelhouse.h` is generated from the FFI crate
by cbindgen (`scripts/generate-header.sh`; CI fails if it is stale), so each
declaration's comment there is its contract. This page is the map. The model
behind it is in [Slots and arrangements](slots-and-arrangements.md),
[The sidebar arrangement](sidebar-arrangement.md) and the
[Workspace Overlay](workspace-overlay.md).

`wheelhouse_abi_version()` returns 23. Each call has one form: there is no
compatibility with earlier versions, and a host requires exactly the version
it was built against.

## Conventions

- **Text** is `WheelhouseText {data, len}`: UTF-8, length-delimited. Input is
  borrowed for the call; output is borrowed from whatever returned it, and
  empty output text has a non-NULL pointer.
- **Errors.** A call that mutates returns 1 (or a status) on success, and
  changes nothing on invalid input. `error_out`, when not NULL, is cleared on
  entry and receives a message to free with `wheelhouse_string_free`. A panic
  poisons the sidebar: destroy and recreate it.
- **Getters** that fill an `out` struct return 0 for NULL handles or output
  and invalid indices, leaving `out` untouched.
- **Documents** (arrangements, slots, plans, the overlay, the Dashboard) are
  returned as one struct in one allocation, with every pointer and string in
  it valid until its `_free` call. `_free(NULL)` is harmless. A struct the
  host passes in is only read during the call.
- **Compare-and-set** calls return `WHEELHOUSE_COMMITTED`, `WHEELHOUSE_STALE`
  (no error, nothing changed: read again) or fail with an error
  (`WHEELHOUSE_INVALID`). Generations come from one clock per sidebar: they
  are never reused (not even across an import) and never persisted, so a
  host never keeps one across sessions.
- `WHEELHOUSE_NONE` (`SIZE_MAX`) is an index that names nothing.

## Identity

- **Workspace IDs** are 16 bytes (`WheelhouseWorkspaceId`) the host supplies,
  UUIDv7 in practice. The core only compares and prints them (as a
  hyphenated UUID, which is also their JSON form).
- **Entities** are `WheelhouseEntity {provider, kind, id}`. The provider is
  the Dashboard subscription the facts came from; the same kind and ID under
  two providers are two entities. `"local"` is the core's own provider
  (local sections, groups and refs); a host's subscription is never called
  that. Every entity a host passes names its provider.

## Facts and topology

| Call | |
|---|---|
| `wheelhouse_apply_patch_json(h, now_ms, provider, json)` | One producer patch, from `provider` (required, not `"local"`), stamped over every entity it names. |
| `wheelhouse_apply_entity`, `wheelhouse_apply_workspace` | Scalar facts (`WheelhouseFact`) on an entity, or on a workspace (a tab target), from `provider`. |
| `wheelhouse_tick(h, now_ms)` | Advance time without facts. |
| `wheelhouse_provider_retract`, `wheelhouse_provider_set_stale` | Drop a subscription's facts; mark one stale or fresh. |
| `wheelhouse_set_direct_attach(h, enabled)` | Prefer primaries' direct Cleat endpoints (the default) or their command recipes; open primaries rebind. |
| `wheelhouse_observe(h, workspaces, n, panes, m)` | The whole topology: `WheelhouseWorkspace {id, position, name, selected}`, `WheelhousePane`. |
| `wheelhouse_observe_workdirs` | Directory associations, replaced whole. |
| `wheelhouse_workspace_register` / `_forget` / `_registered` | Workspaces the host made itself; a forgotten one's record goes. |
| `wheelhouse_workspace_life` / `_free` | `WheelhouseWorkspaceLife`: whether a workspace is kept (`kept_known` 0 until seeded), its Workspace Home's `group` and `project`, and its one home (`WHEELHOUSE_HOME_*`). |
| `wheelhouse_life_generation` | Moves whenever any workspace's life does, or one is forgotten. Cheap to read each frame. |
| `wheelhouse_workspace_seed_life(h, ws, kept, group, project)` | Seeds a life the record doesn't have yet, from the host's own state, once. |

## The snapshot and effects

`wheelhouse_snapshot_acquire` returns the sidebar as nodes in preorder; `wheelhouse_snapshot_is_current`
checks it cheaply. An `WheelhouseNode` carries what ABI 2 kept in side calls:
its entity with provider, `stale`, `loop_key`, `workspace_id` (16 bytes, LIVE
nodes), a section's `default_host`/`has_order`/`order`, and `copy_url`. An
`WheelhouseControl` carries its display variable's name and `persist`. Fields,
diagnostics and a node's detail template are read by index as before. An
entity's details come from its card, asked for by entity with
`wheelhouse_card_acquire` ([Structured details](../typed-detail-abi.md)).

`wheelhouse_dispatch(h, snapshot, action)` queues effects;
`wheelhouse_effects_take` drains them. An `WheelhouseEffect` carries
`workspace_id` (FOCUS, OPEN_WORKSPACE, CLOSE_WORKSPACE, SHOW_WORKSPACE, and
a MATERIALIZE's Kept Workspace when `kept`), `entity` with provider
(MATERIALIZE, INSPECT), the recipe or URL, `name` (MATERIALIZE, OPEN_WORKSPACE), `kept` (CLOSE_WORKSPACE), and
`has_primary_target`/`primary_target` (MATERIALIZE).
`wheelhouse_complete(h, request_id, outcome, workspace_id, message)` completes
every FOCUS and MATERIALIZE request. `wheelhouse_copy_subject_url`
takes an entity.

A row's menu is a handle, there only while the menu is open.
`wheelhouse_row_menu_open` takes the row's entity and its subscription's tables
provider; `wheelhouse_row_menu_read` gives what the menu shows this frame, and
allocates nothing when nothing changed. An item is an intent for
`wheelhouse_dispatch`, or an act of the entity's owner, which has the fields and
question of a table's act. `wheelhouse_row_menu_run` sends an act over the
connection the tables are read on, so this machine needs no `flotilla`; the
answer comes back from `wheelhouse_tables_provider_answer`. The core keeps how
it stands on the row: its `acting`, and a `refusal`, until
`wheelhouse_clear_refusal` or the next run.

`wheelhouse_tables_provider_offer` adds the tables a subscription's server
lists to a list, those linked to the open links it is given first;
`wheelhouse_tables_provider_listings` counts the listings that differed, so a
host fills its list again only then. `wheelhouse_tables_provider_title` is what
the listing calls the table of a link, and `wheelhouse_table_link_source` the
subscription a link names.

## Records

The core owns the Dashboard's and each workspace's logical state, and hands
it to the host as **records** to store as they are: their bytes (JSON, today)
are private to the core and may change from one build to the next. The host
decides where to keep them; the core never touches a filesystem.

| Call | |
|---|---|
| `wheelhouse_record_names` | `dashboard`, then `workspace/<id>` per registered workspace, one per line. |
| `wheelhouse_record_generation(h, name)` | A counter: nonzero, changes whenever the record does. Cheap to poll; store the record when it differs from the one last stored. |
| `wheelhouse_record_get` / `_put` | The bytes to store, and restoring them before the first observe. A record that doesn't read is rejected without change; putting `workspace/<id>` registers the workspace. |

There are no record versions or migrations: a Dashboard directory from before
ABI 4 is not imported.

## The Dashboard

| Call | |
|---|---|
| `wheelhouse_set_display_variable` | Set or reset a declared display variable. |
| `wheelhouse_local_set` / `_remove` | A local section, group or ref with its facts (`WheelhouseLocalFact`; an `ENTITY` fact names its provider). |
| `wheelhouse_set_sibling_order(h, loop_key, entities)` | The host's order for one sibling run, keyed by a node's `loop_key`. |
| `wheelhouse_dashboard_get` / `_free` | `WheelhouseDashboard`: the dashboard record's `generation`, the local entities with their facts (in the form `local_set` takes), and each saved sibling order with its `loop_key` (the same text nodes carry) and entities. Read again when the generation moves. |

## Workspaces

| Call | |
|---|---|
| `wheelhouse_slots_get` / `_free` | `WheelhouseSlots`: each `WheelhouseSlot` with its View Spec, rebind policy, `in_baseline`, `detached`, `WHEELHOUSE_SLOT_FLAG_*` flags and saved portable resolution (`has_saved`, `saved`). |
| `wheelhouse_slot_set` / `_remove` / `_reattach` | The user's own slots (`u:<id>`) and edits of baseline slots. |
| `wheelhouse_slot_plan(h, ws, key, applied)` / `_plan_free` | `WheelhouseSlotContent`: state, token, resolution identity, target, recipe, rebind, previous instance and the saved resolution. |
| `wheelhouse_slot_valid` / `_complete` / `_retry` / `_release_previous` | The plan protocol. |
| `wheelhouse_slot_resolution_set` / `_clear` | Compare-and-set of a slot's saved portable resolution, at the slot's generation (0 for none). |
| `wheelhouse_overlay_get` / `_free` | `WheelhouseOverlay`: baseline version, the user's name and mood, the subject's name (its display label now), `owned`, and TOMBSTONED and DEPARTED notes. A workspace is named by the user's name if it has one, else the subject's. |
| `wheelhouse_workspace_content_revision` | Poll to learn when to read slots, plans and arrangements again. |
| `wheelhouse_layouts_get` / `_free` | `WheelhouseLayoutList`: a workspace's [Workspace Layouts](workspace-layouts.md) in the template's order, each `WheelhouseLayout` with `WHEELHOUSE_LAYOUT_DEFAULT` and `_CURRENT` flags. Empty when its subject's kind has no template. |
| `wheelhouse_layout_choose(h, ws, has_name, name)` | Show a layout, or (`has_name` 0) follow the default. The shown layout's edits are kept for when it is shown again; the arrangement's generation moves. Resetting a layout is `wheelhouse_arrangement_resolve` FOLLOW. |
| `wheelhouse_strip_get(h, ws, views, count)` | `WheelhouseStrip`: what the workspace's [tool strip](tool-strip.md) lists, in sections, given the Views the host has in tabs. Borrowed until the next call; it allocates nothing while neither the core nor the Views changed, so read it each frame. |

## The overview

A window's [overview](../../design/overview-scene.md) is a scene every live
workspace in the sidebar sits in, and a camera on it that is the window's
workspace region. Each core handle has one, as each window has one core.

| Call | |
|---|---|
| `wheelhouse_overview_update(h, current, aspect, now_ms, motion)` | Each frame: the current workspace (zeroes for none), the region's width over height, the time, and 0 for a cut instead of every flight (a setting, or the system's reduce motion). A new current workspace flies from wherever the camera is. The sidebar's workspaces are read again when the snapshot's revision moves. |
| `wheelhouse_overview_open` / `_close` / `_back` | Show the overview; open the current workspace; go back one level (a group to the overview, the overview to the workspace; 0 when already open). |
| `wheelhouse_overview_zoom_group` / `_activate(h, item_id, now_ms)` / `_pick` | Fit a group (a heading's or a closed cluster's click); open a tile's item as its sidebar row does (its node's workspace, else its primary Item Action), flying into its tile and queueing the effects for `wheelhouse_effects_take`, 0 for an id the frame doesn't draw; fly into a workspace's tile, which the host also makes current. |
| `wheelhouse_overview_set_grid(h, packing, readable_width, region_width, now_ms)` | Each frame, before reading it: the grid's packing (`WHEELHOUSE_OVERVIEW_SHELVES`, `_TREEMAP`), the smallest width a tile is readable at (0 always fits the whole grid) and the region's width, in the same units. A current tile narrower than that with the whole grid in view zooms the overview in on it. A new packing changes the layout as a new view mode does; a new readable width goes back to the current tile from wherever the overview was scrolled, and a resize keeps the scrolling. |
| `wheelhouse_overview_slide` / `_pan(h, dx, dy)` | Cuts: slide a row, scroll the overview (rows only down; a grid both ways, when zoomed in). Either stops a glide. |
| `wheelhouse_overview_grab(h, group, now_ms, caught_out)` / `_drag(h, dx, dy, now_ms)` / `_release(h, now_ms)` | A press on row `group` (`WHEELHOUSE_NONE` between rows), its move since the press as shares of the region's width and height, and its end. A press catches whatever glides or springs back, where it is drawn, and says so (it isn't then a click). The first drag picks what it moves: sideways a row too long for the region, else a grid wider than it; up or down an overview taller than it. Past an end it stretches; let go, it glides on or springs back, `flying` until it stops. The host decides when a press has moved far enough to drag. |
| `wheelhouse_overview_zoom(h, factor, at_x, at_y)` / `_fit_all(h, now_ms)` | Zoom a grid by hand: in by `factor` (below 1 out) about a point given as shares of the region (a pinch, a Cmd+scroll at the pointer), from the whole grid in view to its narrowest tile filling the region, as a cut; or the Fit all toggle, a flight out to the whole grid or back to where it starts. The frame says whether a grid is open to zoom (`zoomable`) and all in view (`fits_all`). Zoom and pan go back to where the grid starts when the overview opens, the view mode or packing changes, or the readable width changes; they are kept across resizes and workspaces coming and going. |
| `wheelhouse_overview_set_view_mode(h, view_mode, now_ms)` / `_toggle_cluster` | Change the layout: the view mode (`WHEELHOUSE_OVERVIEW_ROWS`, `_GRID`), or collapse a cluster. Each tile moves to its new place over a moment, and the camera flies to the same place in the new scene; without motion both cut. Workspaces coming and going move the same way. |
| `wheelhouse_overview_frame(h, now_ms)` / `_free` | `WheelhouseOverviewFrame`: the resolved visible scene. The mode, whether the camera is `flying` (draw again) or the workspace is `settled` (draw it as itself), the `view` (the part of the scene shown), a `content_version` that moves when what is drawn does and not when only the camera does, and the tiles, clusters, groups and cluster regions in scene units, with any stretch past an end drawn in (and said: `stretch_group`, `stretch_x`, `stretch_y`). Tiles, clusters and groups carry ids that hold while their subjects do; a tile its Item View (`WHEELHOUSE_ITEM_VIEW_*`); a cluster its count and attention, and a closed one nothing else: it has no tiles, and is drawn as a summary over its `bounds`. Its text is borrowed: free it before changing the overview. |

## Arrangements

Both arrangements cross as the same document: an array of
`WheelhouseDocPanel`, each naming its parent by index.

```c
typedef struct {
    size_t parent;               /* an earlier SPLIT panel, or WHEELHOUSE_NONE for a root */
    WheelhouseText id;            /* stable, nonempty, unique in the document */
    double weight;               /* relative to siblings; finite and positive */
    uint32_t kind, axis;         /* WHEELHOUSE_PANEL_SPLIT/TABS, WHEELHOUSE_AXIS_ROW/COLUMN */
    const WheelhouseText *tabs;   /* a TABS panel's keys, in order */
    size_t tab_count;
    size_t selected;             /* an index into tabs, or WHEELHOUSE_NONE */
} WheelhouseDocPanel;
typedef struct { const WheelhouseDocPanel *panels; size_t panel_count; } WheelhouseArrangementDoc;
```

A split's children are the panels naming it as parent, in array order. A
host writes a document by walking its tree in preorder, and reads one in a
single pass, appending each panel to its parent.

- **A workspace's** (`wheelhouse_arrangement_get`, `_commit(h, ws, doc,
  expected)`, `_free`): at most one root; tabs are slot keys. Commit and get
  return `WheelhouseWorkspaceArrangement` with `status`, `generation`,
  `owned`, `flags` (PROVIDER_CHANGED, SOFT, UNRESOLVED), the Workspace Layout
  it arranges (`has_layout`, `layout`) and notes (PLACED, GONE, UNRESOLVED,
  and UNPLACED: slots the layout doesn't show, in slot order).
  `wheelhouse_arrangement_resolve` KEEPs or FOLLOWs after a provider or
  template change, and FOLLOW resets a layout at any time.
- **The sidebar's** (`wheelhouse_sidebar_arrangement_get`, `_commit(h, doc,
  expected)`, `wheelhouse_sidebar_restore_section`, `wheelhouse_sidebar_reset`,
  `_free`, and `wheelhouse_sidebar_arrangement_generation` to poll): an
  `WheelhouseSidebarDoc {dock}`, the dock with at most one root; tabs are
  section keys. Every call
  returns `WheelhouseSidebarArrangement` with notes CLOSED, UNRESOLVED,
  PLACED, RESTORED and DUPLICATE. UNRESOLVED also lists saved dashboard keys
  the template no longer resolves, as `display:`, `collapse:`, `order:` or
  `variable:` and the key.

Committing an arrangement never changes the snapshot's revision.

`wheelhouse_arrangement_commit_over_stale` and
`wheelhouse_sidebar_arrangement_commit_over_stale` commit once more at the
generation that made a commit stale, keeping the core's change and the
host's. The sidebar's returns the keys that retry closed as
CLOSED_WHILE_STALE notes.

## Store sync

A host commits a workspace it changed with one call (flotilla#5058),
`wheelhouse_workspace_sync(h, ws, tabs, seen, doc, expected)`, which
returns a `WheelhouseWorkspaceSynced` (`wheelhouse_workspace_synced_free`).
Each `WheelhouseSyncTab` is a tab's slot key, the spec its View shows (none
for a placeholder), whether it is docked, and whether the user overrode
what the provider gave it. `seen` is the slot keys the host last committed
or followed. In order, the core:

1. pins a host's document that left its dock;
2. leaves to follow a provider's slot, or one its plan resolves, unless
   overridden;
3. sets each other slot whose spec differs from its View's (a command
   compared as the line it runs, an agent binding as a session at its
   socket here; a slot keeps its argv while its line is the View's);
4. removes the slots of tabs in the stored document that are in `seen` but
   not in `doc`, except in a Workspace Layout;
5. commits `doc` over a stale generation.

A slot edit that fails stops it before the commit. The result gives each
tab's `WHEELHOUSE_FOLLOWS_*` mark, the errors to show, whether the commit
was tried and made, the generation after, and `follow`: the core placed
slots, or shows a panel with other space than the host gave it, so the host
follows the arrangement. Specs output with argv also give the line in
`command`, and `wheelhouse_slot_set` keeps a slot's argv while a command's
line is still its line. `wheelhouse_slot_follows_provider` gives a slot's
mark where a View is made from it, as a sync would mark it.

## Editing an arrangement

The rules that edit an arrangement, and docking's, are the core's
(wheelhouse#516), applied to a document the host passes; no sidebar handle is
needed. The edit document, `WheelhouseEditDoc`, is the host's live shape
rather than the stored one: panels in preorder with numeric IDs and a
`next_id`, the root's axis, each panel's provider name (`named`),
Presentation State move (`options_from`) and restore mark, and the tabs
removed since the host last set it. A tab is a `WheelhouseTab`, an opaque
`WHEELHOUSE_TAB_BYTES` copy the core only compares (the native shell's View
Address).

- `wheelhouse_arrangement_apply(doc, edit, hidden, context)` applies one
  `WheelhouseEdit` (`WHEELHOUSE_EDIT_*`, one per rule) and returns the edited
  document and a `WheelhouseEditOutcome`: applied, the panel made or landed
  in, a drop's source, a close's heir and the tabs removed. `hidden` says
  which tabs a settle passes over. `wheelhouse_arrangement_problem` is the
  validity check. Free results with `wheelhouse_edit_result_free`.
- `wheelhouse_arrangement_apply_intent(doc, intent, source, hidden,
  context)` applies a `WheelhouseArrangementIntent` (`WHEELHOUSE_INTENT_*`:
  select-tab, move-tab, close-tab, drop-tab, split-panel, close-panel,
  reorder-panel, resize-panel, equalize-panel; names from
  `wheelhouse_arrangement_intent_name`) to its owner's document. A drop
  whose tab is in another owner's arrangement passes that one as `source`,
  and the result has it settled too.
- `wheelhouse_dock_check`, `_placement`, `_creation` and `_closure` judge a
  View's place (`WHEELHOUSE_DOCK_*`, with `wheelhouse_dock_rule_message`),
  from the host's registrations (`WheelhouseViewRegistration`,
  `WHEELHOUSE_VIEW_TRAIT_*`), hosts and an optional instance counter.
  `wheelhouse_dock_restore` repairs a window's documents and returns them
  with dirty marks and the sidebar sections it moved
  (`wheelhouse_dock_restore_free`).

## From ABI 30

ABI 31 says what holds a finished crew open (wheelhouse#1017).
`wheelhouse_observe_running` takes each terminal something runs in
(`WheelhouseRunningInput`: workspace, slot, name, whether closing stops it)
rather than workspaces. A stream node gains `held` and, for the group,
`close_all`, its button's words. A row menu item gains `workspace`, `slot` and
`question`.

## From ABI 29

ABI 30 adds a View's places to the [tool strip](tool-strip.md#a-views-places):
`WheelhouseStripView` has `places` and `place_count`, an entry that opens one is
`WHEELHOUSE_STRIP_OPENS_PLACE` with its key in `place`, and `WheelhouseStrip`
says the `place_slots` it lists. `WheelhouseSettingsTab` has an `icon`.

## From ABI 28

ABI 29 makes the [tool strip](tool-strip.md) one list. `wheelhouse_strip_get`
takes a workspace and the host's Views, not a subject, and returns sections of
entries that say what they are; the host no longer frees it, and
`wheelhouse_strip_free` and `wheelhouse_strip_shown` are gone.

## From ABI 25

ABI 26 gives a button (`WheelhouseActButton`) `asks` and `act`: an action that asks first is
opened at `act` among the actions, where its question is, rather than pressed. A host built
against ABI 25 must be rebuilt.

## From ABI 24

ABI 25 makes the overview's frame the resolved visible scene
(wheelhouse#976). Tiles gain `item_id` and `view` (`WHEELHOUSE_ITEM_VIEW_CHIP`,
`_CARD`, `_LIVE_PREVIEW`); groups gain `group_id`, `count` and `attention`;
the frame gains `content_version` and `clusters` (`WheelhouseOverviewCluster`:
`cluster_id`, its place, label, count, attention, and whether it is open,
collapsed or current). A closed cluster's members are not in the frame.
`wheelhouse_overview_activate` opens a tile's item through its Item Action.
A host built against ABI 24 must be rebuilt.

## From ABI 22

ABI 23 names a workspace and gives it a mood by intent (wheelhouse#676):
`WHEELHOUSE_INTENT_RENAME_WORKSPACE` and `_SET_WORKSPACE_MOOD` read
`workspace_id`, and `value` when `has_value` (none drops the user's), and
`wheelhouse_workspace_set_name` and `_set_mood` are gone. A workspace's name
and mood are read back with `wheelhouse_overlay_get`.

## From ABI 21

ABI 22 (wheelhouse#789) opens a direct Cleat session through the Tender
Binding of its daemon's publication. `WHEELHOUSE_SLOT_CLEAT_SESSION` is now
`WHEELHOUSE_SLOT_CLEAT_BINDING` (same value, 5), and `WheelhouseViewSpec`
changes layout: the Cleat fields are `cleat_scope`, `cleat_name`,
`cleat_socket` (output only: the Binding's socket on this machine) and
`cleat_session`, then `cleat_transport`, `cleat_host`, `cleat_runtime_root`
and `cleat_daemon`, which the core reads as input only, for views saved before
Tender publications, and opens through a command (the shim can go once layouts
saved before #789 have been rewritten). A host built against ABI 21 must be
rebuilt.

## From ABI 20

ABI 21 moves a workspace's lifecycle and home into the core
(wheelhouse#631). `WheelhouseIntent` gains `workspace_id`, `keep`,
`has_group`, `group` and `project`, read by three new intents
(`WHEELHOUSE_INTENT_NEW_WORKSPACE`, `_CLOSE_WORKSPACE`,
`_SET_WORKSPACE_HOME`) applied with `wheelhouse_apply_intent`. Their effects
are `WHEELHOUSE_EFFECT_OPEN_WORKSPACE`, `_CLOSE_WORKSPACE` and
`_SHOW_WORKSPACE`; `WheelhouseEffect` gains `kept`, which on MATERIALIZE
names the subject's Kept Workspace in `workspace_id`. A stream node gains
`close` (`WHEELHOUSE_CLOSE_*`), what its close control offers. A
workspace's life is read with `wheelhouse_workspace_life`, followed with
`wheelhouse_life_generation`, and seeded once with
`wheelhouse_workspace_seed_life`.

## From ABI 19

ABI 20 zooms a grid by hand (wheelhouse#527): `wheelhouse_overview_zoom` and
`_fit_all`, and the frame's `zoomable` and `fits_all`. Nothing else
changes.

## From ABI 18

ABI 19 moves the overview's drags into the core (wheelhouse#527):
`wheelhouse_overview_grab`, `_drag` and `_release` slide a row or pan, glide
on and spring back, and a frame has a stretch drawn into its tiles, groups,
regions and view, with `stretch_group`, `stretch_x` and `stretch_y` saying
how far. Nothing else changes.

## From ABI 17

ABI 18 animates changes of layout (wheelhouse#450):
`wheelhouse_overview_set_view_mode` takes the time, and a frame is `flying`
while its tiles, groups and cluster regions are moving between layouts.
`wheelhouse_overview_set_grid` takes the readable width and the region's
width rather than their ratio, so a new readable width can be told from a
resize.
Nothing else changes.

## From ABI 16

ABI 17 packs the overview's grid into the region's shape (wheelhouse#450):
`wheelhouse_overview_set_grid` chooses the packing and the readable tile
width, and `wheelhouse_overview_pan` takes a move across as well as down.
Grid tiles now differ in size between groups with the treemap packing; the
largest are 1 high. Nothing else changes.

## From ABI 15

ABI 16 adds the [overview](#the-overview) (wheelhouse#450). Nothing else
changes.

## From ABI 14

ABI 15 adds the edit document, its edits and intents, and docking's rule and
restore (wheelhouse#516), above. Nothing else changes.

## From ABI 13

ABI 14 makes an unknown subscription, one never given or since
unsubscribed, an error from `wheelhouse_changed_since` and `wheelhouse_poll`
(wheelhouse#498). Before, both were quiet for it: 0 and NULL with no error,
as for a subscription with nothing to deliver, so a host that lost its
subscription stopped following without a signal. Now 0 or NULL with no error
means only that there is nothing to deliver. `wheelhouse_unsubscribe` is
unchanged: 0 with no error for an unknown ID. Nothing changes layout. A host
that ignored errors from these two calls should now, on one, follow again
from a new subscription, whose first delta gives everything.

## From ABI 12

ABI 13 removes the snapshot detail exports (wheelhouse#496):
`wheelhouse_snapshot_acquire_details`, `wheelhouse_snapshot_detail_request`,
`_detail_count`, `_detail_find`, `wheelhouse_snapshot_detail`,
`_detail_action`, `_detail_field` and `_detail_relation`, with
`WheelhouseDetail`, `WheelhouseDetailAction` and `WheelhouseDetailRelation`.
A host asks for an entity's card instead (`wheelhouse_card_acquire`) and
applies its actions as intents with `wheelhouse_apply_intent`.
`WheelhouseDetailField` stays, as the card's field (`wheelhouse_card_field`).

## From ABI 11

ABI 12 gives each `WheelhouseStripEntry` what a chip of its entity presents,
whether or not the sidebar shows one: `status`, `attention` and `icon`, as a
`WheelhouseStreamNode` carries them (wheelhouse#447). A card
(`WheelhouseCardInfo`) carries the same for its entity, so a hover card or a
strip's own subject draws its chip icon, and `opening` while its workspace is
being opened. Both structs change layout, so a host built against ABI 11 must
be rebuilt.

## From ABI 10

ABI 11 adds the [change stream](../../design/change-stream.md) and intents.
`wheelhouse_subscribe` gives a subscription; `wheelhouse_changed_since` says
cheaply whether `wheelhouse_poll` has something, and the poll's
`WheelhouseDelta` holds what changed since the subscription's last one (all
of it, the first time), as `WheelhouseDeltaOp`s to apply in order:
sections, node upserts and removals, positional child-list ops
(`WheelhouseListOp`), display variables, diagnostics and activation errors.
A `WheelhouseStreamNode` carries a node's own content and its typed presented
values (status, attention, icon, short and medium labels), and whether its
subject has a URL (`has_url`; a URL that arrives later is an upsert). A node is its
section and opaque placement key. The delta lists the intents accepted since
the last; release it with `wheelhouse_delta_release`.

`wheelhouse_apply_intent` takes a `WheelhouseIntent` (copy a subject's URL,
activate a placement or entity, toggle a placement, set a node variable, or
toggle a display variable), naming nodes by the keys deltas give. It returns
`WHEELHOUSE_INTENT_ACCEPTED` with a request ID and its effects queued for
`wheelhouse_effects_take`, `_REFUSED` with the reason, or `_INVALID`.
Snapshots and `wheelhouse_dispatch` are unchanged, and nothing existing
changes layout; the version moves so a host can require the stream.

## From ABI 9

ABI 10 adds the [tool strip](tool-strip.md): `wheelhouse_strip_get` and
`_free`, which list a subject's related workspaces and linked items as
entities. `WheelhouseLayout` gains `glyph`, and `WheelhouseNote` gains `panel`:
for an UNPLACED slot, the tab panel showing it puts it in. Both structs
change layout, so a host built against ABI 9 must be rebuilt.

## From ABI 8

ABI 9 adds a content kind, `WHEELHOUSE_SLOT_CLEAT_SESSION`: a direct Cleat
packet view of a session (wheelhouse#104). A View Spec gains its fields at the
end: `cleat_transport` (`local` or `ssh`), `cleat_host`,
`cleat_runtime_root`, `cleat_daemon` and `cleat_session`. A primary slot
resolves to one when its provider publishes a direct endpoint
([Suggested Layouts](suggested-layouts.md#the-primary-slot)); MATERIALIZE then
carries no recipe and no primary target, so the host opens the workspace with
its primary waiting and the slot's first plan fills it. `WheelhouseViewSpec`
changes layout, so a host built against ABI 8 must be rebuilt.

## From ABI 7

ABI 8 adds [Workspace Layouts](workspace-layouts.md):
`wheelhouse_layouts_get`, `_free` and `wheelhouse_layout_choose`, the UNPLACED
note, and `has_layout` and `layout` in `WheelhouseWorkspaceArrangement`. A
View Spec gains a role (`has_role`, `role`), which a host may pass when it
sets a slot. Both structs change layout, so a host built against ABI 7 must
be rebuilt.

## From ABI 6

ABI 7 removes floating panels (wheelhouse#380): `WheelhouseSidebarDoc` loses
`floating`, so it and `WheelhouseSidebarArrangement`, which embeds it, change
layout, and a host built against ABI 6 must be rebuilt. Every section docks; a
region's `default-host` no longer places one. A stored record's floating
panels are dropped on import, and the sections only they held are docked;
host views (`u:<id>`) only they held are dropped.

## From ABI 5

ABI 6 removes `has_ttl` and `ttl_ms` from `WheelhouseDetailField`: an entity's
facts have no lease (andamento#173), so they were always 0. `stale` now
follows the provider alone. The struct's layout changed, so a host built
against ABI 5 must be rebuilt.

## From ABI 4

ABI 5 adds `has_subject_name` and `subject_name` to `WheelhouseOverlay`,
after `mood`: the change is additive, but the struct's layout changed, so a
host built against ABI 4 must be rebuilt.

## From ABI 3

| ABI 3 | ABI 4 |
|---|---|
| `wheelhouse_observe3`, `_observe_workdirs3`, `_complete3`, `*3` structs | `wheelhouse_observe`, `_observe_workdirs`, `_complete`, plain structs with 16-byte IDs |
| `wheelhouse_apply_patch_json_from`, `_apply_entity_from`, `_apply_workspace_from`, `wheelhouse_set_default_provider` | `wheelhouse_apply_patch_json`, `_apply_entity`, `_apply_workspace`, each with a required provider |
| `WheelhouseEntity3`, `wheelhouse_set_sibling_order3`, `_local_set3`, `_copy_subject_url3`, `_snapshot_detail_find3`/`_request3` | `WheelhouseEntity` (with provider) and the plain calls |
| `wheelhouse_snapshot_node_workspace`, `_node_provider`, `_node_loop_key`, `_region_hints`, `_copy_url_action`, `_control_variable` | `WheelhouseNode` and `WheelhouseControl` fields |
| `wheelhouse_snapshot_detail_workspace`, `_detail_provider`, `wheelhouse_effects_workspace`, `_effects_provider`, `_effects_primary_target` | `WheelhouseDetail` and `WheelhouseEffect` fields |
| `wheelhouse_content_get`/`_plan`/`_plan_entity`/`_valid`/`_complete`/`_retry`/`_release` (and their `3` forms) | the `primary` slot's `wheelhouse_slot_*` calls; `WheelhouseEffect.primary_target` |
| `wheelhouse_slots_acquire`/`_count`/`_get`/`_flags`/`_release` | `wheelhouse_slots_get`/`_free` |
| `wheelhouse_slot_plan_get`/`_release`, `_slot_plan_resolution` | `wheelhouse_slot_plan` returns `WheelhouseSlotContent`; `wheelhouse_slot_plan_free` |
| `wheelhouse_slot_resolution_acquire`/`_get`/`_release` | `WheelhouseSlot.saved`, `WheelhouseSlotContent.saved` |
| `wheelhouse_overlay_acquire`/`_info`/`_note`/`_release` | `wheelhouse_overlay_get`/`_free` |
| `wheelhouse_set_sidebar_arrangement`, `wheelhouse_sidebar_arrangement_acquire`, `wheelhouse_arrangement_info`/`_panel`/`_tab`/`_floating_first`/`_note_count`/`_note`/`_release` | `wheelhouse_sidebar_arrangement_get`/`_commit`/`_free`; restore and reset return the arrangement |
| nested `WheelhouseDocPanel.children` | `WheelhouseDocPanel.parent` |
| reading the dashboard record's KDL | `wheelhouse_dashboard_get` |
| `wheelhouse_overlay_export` (Overlay Sync proposal), `wheelhouse_dashboard_overlay_acquire`/`_info`/`_note`/`_release`, `.view` pins on refs | gone; template drift is in the sidebar arrangement's UNRESOLVED notes |
| record versions, unknown-node preservation, u64 Workspace IDs, `v2;` loop keys | gone |
