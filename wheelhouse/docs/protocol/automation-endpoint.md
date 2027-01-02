# Automation Endpoint

The **Automation Endpoint** is the set of routes on Wheelhouse's ingress
**Local Endpoint** that let local clients (agents running in Wheelhouse
terminals, test harnesses, scripts) observe the shell, invoke its named
commands and apply the Core's intents. It is the endpoint
that [metadata producers](pm-connect.md) publish to: one socket serves both.
The design is on [#343](https://github.com/flotilla-org/wheelhouse/issues/343):
Automation IDs (#346), the Semantic and Placement Trees (#347), Caller
Context and discovery (#348), and gating in
[ADR 0014](../adr/0014-automation-endpoint-invokes-named-commands.md).

The Dashboard part of the Semantic Tree comes later.

## Discovery

**Default listener.** Every instance listens at an address of its own,
`wheelhouse/<instance-uuid>` under the runtime directory, rendered per
platform as [ADR 0011](../adr/0011-windows-local-ipc-uses-named-pipes-with-logical-endpoints.md)
describes. There is no fixed global name, and no instance takes over another's
endpoint.

| Platform | Address |
| --- | --- |
| Unix, with `XDG_RUNTIME_DIR` | `$XDG_RUNTIME_DIR/wheelhouse/<instance-uuid>` |
| Unix, without it (macOS) | `$TMPDIR/wheelhouse-<uid>/<instance-uuid>`; `/tmp/wheelhouse-<uid>/…` when `TMPDIR` is unset or too long for a socket path (104 bytes on macOS) |
| Windows | `\\.\pipe\wheelhouse\<instance-uuid>` |

On Unix the directory is made private to the user (mode 0700), and one that
isn't is refused. If the default listener can't start, Wheelhouse runs without
one and says why on stderr.

**Lock files and the sweep.** On Unix an instance holds an `flock` on
`<instance-uuid>.lock` beside its socket while it listens, and leaves the
file there when it exits; a crash also leaves the socket. So before
listening at its default address, Wheelhouse sweeps that directory: for each
other instance's UUID whose lock nobody holds, it removes the socket if
connecting to it is refused, and then the lock file. A held lock, a socket
that answers, a link or other file in a socket's place, and any name that
isn't an instance's UUID are left alone. It never sweeps a directory named
on the command line. Windows pipes leave nothing to sweep.

**Explicit address.** A launcher or test names the address and learns it from
a file, never from the environment:

- `--automation_socket:<path>` listens there instead. `--andamento_socket:<path>`
  still works, and also turns on the live sidebar; if both are given they must
  name the same endpoint. Wheelhouse exits if an address it was given can't be
  served.
- `--automation_socket_file:<path>` makes Wheelhouse write where it listens to
  that file once the listener is up: exactly the address, with no newline, or
  an empty file when it listens nowhere. The file is replaced whole, so a
  reader never sees part of it, and removed when Wheelhouse exits cleanly.
  After a crash it may name a dead endpoint, so check `GET /v1/health`
  (204) before trusting it.

**Environment.** At startup, before any terminal opens, Wheelhouse replaces
`WHEELHOUSE_SOCKET` in its own environment with its own address, or removes it
when automation is `off` or there is no listener. Its terminals inherit that,
so a client in a Wheelhouse terminal reaches the instance that hosts it, never
an enclosing one: running Wheelhouse inside Wheelhouse is the everyday case.

## Gating

**Who may connect** is who can reach the endpoint, and nothing else: there
is no authentication (ADR 0014's trust boundary is the user). On Unix the
socket is mode 0600. Wheelhouse makes the default address's directory, mode
0700, when it isn't there, and refuses to listen in a directory the user
doesn't own or that others can use; on Windows the pipe's DACL grants only
SYSTEM and the user (ADR 0011).

The user setting `automation: off | observe | full` (default `full`) is read
from the user file at launch. Any other value is taken as `off`, with a
warning on stderr, so a mistyped `off` leaves automation off.

- `off`: there is no default listener and terminals get no
  `WHEELHOUSE_SOCKET`. An address given on the command line is still served,
  for metadata, and the automation routes answer 404 there. Turning it off
  while Wheelhouse runs makes them answer 404 from the next frame, as does
  changing it to a value it doesn't know.
- `observe` serves the reads; [commands](#commands) and
  [intents](#intents) answer 403, with why.
- `full` serves every route.

The metadata routes, `/v1/observed/workdirs` included, are not affected by
the setting. Each Dashboard subscription's own endpoint serves none of the
automation routes.

`automation_terminal_text: off | screen` (default `off`) decides whether a
terminal's screen may be read at all; see [Terminals](#terminals).

## Automation IDs

Typed, path-shaped strings that mirror View Address, compared with `==`.
They never derive from display text or from a UI key. Each node also says
whether its ID is `durable`: it survives relaunch, or lasts only while the
app runs.

| Node | Automation ID | Durable |
| --- | --- | --- |
| Workspace | `workspace/<uuid>` | yes |
| Panel | `workspace/<uuid>/panel/<panel-id>` | yes |
| View | `<owner>/view/<key>`, and `<owner>/view/<key>@previous` for an instance a keep-previous rebind kept. The owner is `workspace/<uuid>`, or `window/<uuid>` for a window's own Views; a workspace View's key is its Slot key. | yes; not on transient hosts |
| Window | `window/<uuid>`, its Window ID | yes |
| A window's sidebar panel | `window/<uuid>/panel/<panel-id>` | yes |
| Tab strip | `<panel>/tabs`, under its panel's ID | yes |
| Tab | `<view>/tab`, under the ID of the View it stands for | as its View's |
| Button | `<view>/button/<what-it-does>`, with `/<node-key>` after it for one beside an item of the View's content, under the ID of the View that draws it | no |
| Sidebar region | `window/<uuid>/section/<region-key>`, under the window that draws it | yes |
| Sidebar row | `window/<uuid>/section/<region-key>/row/<node-key>`, the Core's row key | yes, while the Core keys the row so |
| Detached Card | `window/<uuid>/card/<card-key>`, the key of the row it came from | only when pinned |
| Overlay | `window/<uuid>/overlay/<name>`; the query is named by its command | no |
| Overlay item | `<overlay>/item/<item-key>`, under its overlay's ID. The key is what the row stands for, never what it shows: `command/<name>` for a command, which is that command's own ID; `file/<path>` for a file or folder; `setting/<whose>/<name>` for a setting; `project/<path>`, `theme/<name>`, `view/<name>` and `table/<link>` for a recent project, theme, View and table | no |
| Tool strip entry | `window/<uuid>/strip/<entry-key>`, the Core's key for what it lists; `layout` is the one at the foot | yes |
| Overview tile | `window/<uuid>/overview/tile/<workspace-uuid>` | no |

The Placement Tree (below) carries every kind; the Semantic Tree carries
workspaces, panels and Views.

## Routes

All responses are `Cache-Control: no-store`.

| Route | Answers |
| --- | --- |
| `GET /v1/observed/semantic` | the Semantic Tree, once |
| `GET /v1/observed/placement` | the Placement Tree, once |
| `GET /v1/observed/events?since=<cursor>` | the Semantic Tree, held open: a snapshot first and after every change; with `include=placement`, the Placement Tree too |
| `GET /v1/observed/self?session=<cleat-session-id>` | the Caller Context: the views in this process showing that session |
| `GET /v1/observed/image?id=<automation-id>` | an image of a window or a placed node, its sensitive content blanked ([Images](#images)) |

Each tree route takes:

- `root=<automation-id>`: only that node and what is under it; 404 when no
  node has the ID. Percent-encode the slashes or not: both work, but a `+`
  must be `%2B`. For `self`, the views under it, each still with its own
  workspace and that workspace's subject.
- `include=terminal_text`: terminals' screens, where the setting allows.
  `self` ignores it. On the event stream, screens come with the snapshots
  that other changes send: a screen changing alone sends nothing, by design,
  so a client wanting live text polls `semantic`.
- `include=placement`: on the event stream, the Placement Tree as
  `placement` events. Both values go comma-separated:
  `include=terminal_text,placement`.

Unknown parameters are ignored. 400 is a malformed query (or `self` without
a session), 404 every route while automation is off, and 503 when the UI
didn't build the tree within 5 seconds.

### Response

```json
{"schema": 1, "generation": 7, "nodes": [ ... ]}
{"schema": 1, "generation": 7, "session": "<id>", "views": [ ... ]}
```

`schema` is 1 for every route. Adding fields keeps it, and removing or
changing one bumps it. A response over 4 MiB drops terminal text and says
`"truncated": true`; one still over is a 500.

**Encoding.** JSON by default. With `Accept: application/cbor`, the same value
as CBOR in [flotilla ADR 0063](https://github.com/flotilla-org/flotilla)'s
profile, written by `flotilla-cbor`: deterministic, text map keys, and no
tags. No field in schema 1 can exceed 2^53; one that ever can follows ADR
0063's JSON rule.

**Change detection.** One `generation` counter for both trees. While a read
waits for a tree or an event stream is open, the UI reads an input stamp at
each frame's end: a hash of counters that move with everything the Semantic
Tree is built from. Those are each Core's `wheelhouse_semantic_stamp` (its
workspaces, their arrangements, Slots, subjects and lifecycle) and
`wheelhouse_core_identity`, the config tree's generation (windows, View
settings such as a Slot's wait, the focused panel, the automation setting; a
transient tree such as an open command palette's moves it only when it
changes, not each frame it is used), the live arrangements' version (each
panel's Selected View), a counter of terminals' sessions and sizes, and the
workspace each window shows. The identity keeps a Core made again, whose
clock starts again, from reaching its predecessor's stamp unseen. The
Semantic Tree is built only when the stamp moved, a read waits, or no tree
has been built yet; then it is compared with the last one, and the
generation goes up when it differs. A stamp may move with nothing in the
tree changed, which costs a build and no event, but never stays still when
the tree changes. The Placement Tree is built only while a read waits for it
or a stream asked for it: the UI lays out every frame, so its walk is its
own change signal. Its clients going, or the first coming back, doesn't move
the generation. A terminal's screen text doesn't count as a change, but its
size does: the terminal counter covers only the session and its size, which
is all the tree reads of a terminal, so reading more (its cwd or process)
needs that to move too. Screens are read only for a waiting read that asks
for `include=terminal_text`, or, for a stream that asks, on a frame where
the tree changed.

**Cost.** With no client, a frame does nothing here and allocates nothing.
While a stream is open and nothing changes, a frame reads the stamp and
builds nothing: no allocation in Rust, and about 0.2 µs over 20 workspaces,
against about 120 µs when every frame built and serialised the Semantic
Tree. An open command palette or completion list doesn't
make frames change. A changed frame builds and compares it. The Placement
Tree costs a walk of the window's annotated boxes, copied into a reused
buffer and compared as bytes; nodes and Automation IDs are made only when it
changed. Close streams you no longer read.

### Events

`GET /v1/observed/events` answers `application/x-ndjson` and stays open, as
drydock's `/v1/events` does. Each line is one event:

```json
{"cursor": "<instance-uuid>:<generation>", "event": {"kind": "snapshot", "tree": {"schema": 1, "generation": 7, "nodes": [ ... ]}}}
```

- **The first event is a snapshot,** unless `since` is the current cursor:
  then the stream starts at the next change.
- **After every change,** another snapshot, until the arrangement and Slots
  have Core deltas (#441); `delta` events come then.
- **A cursor that can't be resumed** (another instance's, an older one, or
  nonsense) gets a snapshot. Cursors are opaque, and no history is kept.
- **With a `root`,** a change elsewhere sends nothing. The generation is
  global, so its cursors can skip numbers.
- **The stream ends** when automation is turned off, or when its `root`
  goes. A later snapshot over 4 MiB, even without terminal text, breaks it
  off instead: the body stops unfinished (no final chunk), so a client can
  tell the two apart. A first one over is a 500, as for a single read.
- **With `include=placement`,** a `placement` event, `{"kind": "placement",
  "tree": {...}}`, follows the first snapshot and comes after each change
  to the Placement Tree; a change to one tree sends only that tree's event.
  The stream ends when its `root` is in neither tree.
- **Screen text never makes an event by itself.** A stream that asks for
  `include=terminal_text` gets the screens in the snapshots structural
  changes send, not live screen updates.
- **At most 64 streams** are open at once; more get 503.
- **No keepalive.** An idle stream sends nothing; the endpoint is a local
  socket or pipe, with no proxy to time it out. A client that loses its
  stream reconnects with `since=<last cursor>`: it gets nothing until the
  next change if it missed none, and a snapshot otherwise.

With `Accept: application/cbor`, each event is an ADR 0063 frame: the magic
`WHEVENTS`, a big-endian u32 length, then the event as one CBOR map with
`"type": "event"` beside `cursor` and `event`.

### Nodes

Nested nodes, each `{id, kind, name, state, durable, bounds, props, children}`.
Empty fields are left out, and the Semantic Tree has no `bounds`.

- **kind:** `workspace`, `panel` or `view`; in the Placement Tree also
  `window`, `tab_strip`, `tab`, `section`, `row`, `card`, `overlay`,
  `strip_entry`, `button` and `tile`.
- **state:** flags. `selected` is a window's shown workspace, or the View a
  panel shows. `collapsed` is a panel shown without space. `focused` is the
  View keys go to in its window: the Selected View of the focused panel of
  the workspace the window shows. A window with no focused panel has none.
  In the Placement Tree, `visible` is a node some of which is drawn inside
  every clip above it, `active` a window with the keyboard or a
  workspace's focused panel, and `sensitive` a node whose content an image
  never shows ([Images](#images)).
- **workspace:** `name` is the user's name for it, else its subject's.
  `props.mood` is the theme code name the user gave it, when there is one.
  `props.subject` is its Workspace Subject, `{provider, kind, id}`; a
  workspace without one has `props.home`, its Workspace Home as the sidebar
  places it: `{"home": "group", "id": …}` or `{"home": "project", "id": …}`. Its child
  is its panel tree, followed by the Views of Slots the arrangement doesn't
  place.
- **panel:** a split has `props.split` (`row` lays children out left to
  right, `column` top to bottom) and `props.weights`, one per child. A tab
  panel's children are its Views in tab order.
- **view:** the current instance of a Slot. `props.slot` is the Slot key,
  `props.content` what it shows (`terminal`, `sessions`, `table`, `jackstay`,
  ...), `props.role` its role when it has one, and `props.wait` whether it
  [waits](#waits).

### Terminals

A terminal View carries `props.terminal`:

| Field | |
| --- | --- |
| `session` | the Cleat session it shows, when it has an ID (in-process sessions don't yet: cleat#170) |
| `cwd` | its launch directory |
| `process` | the command it runs |
| `cols`, `rows` | its size, once it has been drawn |
| `text`, `cursor` | with `automation_terminal_text: screen` and `include=terminal_text` only: the visible rows, trailing blanks trimmed, and `{row, col, visible}`. Never scrollback, and never a change by itself. |

Screen text can hold anything a terminal shows. Who may read it is who may
reach the endpoint: the user, through the socket's private directory and
mode 0600, or the pipe's DACL on Windows (ADR 0011).

### Waits

Every View of a Slot that Wheelhouse has built carries `props.wait`: whether
its Slot is attached to its content, and if not, why. It is the Slot's, not
the terminal's, so a Jackstay or web View has it too.

```json
"wait": {"state": "unavailable", "title": "This terminal can't attach yet", "detail": "Its provider hasn't said how to attach yet. It connects on its own once it does."}
```

| Field | |
| --- | --- |
| `state` | `none` (attached), `unavailable` (its provider hasn't said what it is or how to reach it), `held` (its provider is holding it) or `failed` (starting or updating it failed; it waits for the user to retry) |
| `title`, `detail` | the placeholder's words, as drawn, only while a placeholder shows. A crew that failed says so here, with the reason flotilla published; one that has finished says that |

**Key on `state`, never on the words.** The words are for people: they
change (#918) and will be translated (#557). A machine-readable `reason`
joins `state` with #918.

A View that shows a live instance its provider no longer resolves keeps
showing it: its state is `unavailable`, with no words, as no placeholder
shows. A View Wheelhouse hasn't built has no `props.wait`: a Slot the
arrangement doesn't place, or one of a workspace no window has open.

A change of state, or of the words, moves the generation, as any change to
the tree does.

### Example: the Semantic Tree

```json
{
  "schema": 1,
  "generation": 3,
  "nodes": [
    {
      "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6",
      "kind": "workspace",
      "name": "wheelhouse#554",
      "state": ["selected"],
      "durable": true,
      "props": {"subject": {"provider": "flotilla", "kind": "vessel", "id": "convoy-1/work"}},
      "children": [
        {
          "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/panel/1",
          "kind": "panel",
          "durable": true,
          "props": {"split": "row", "weights": [2.0, 1.0]},
          "children": [
            {
              "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/panel/2",
              "kind": "panel",
              "durable": true,
              "children": [
                {
                  "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/view/primary",
                  "kind": "view",
                  "state": ["selected"],
                  "durable": true,
                  "props": {
                    "slot": "primary",
                    "content": "terminal",
                    "role": "agent",
                    "terminal": {"session": "convoy-1-work", "cwd": "/repo", "process": "claude", "cols": 120, "rows": 40},
                    "wait": {"state": "none"}
                  }
                }
              ]
            },
            {
              "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/panel/3",
              "kind": "panel",
              "durable": true,
              "children": [
                {
                  "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/view/u:1",
                  "kind": "view",
                  "durable": true,
                  "props": {"slot": "u:1", "content": "sessions", "wait": {"state": "none"}}
                }
              ]
            }
          ]
        }
      ]
    }
  ]
}
```

### The Placement Tree

What each window drew where (#564), from the shell's annotations on its UI
boxes, walked after layout: an annotated box's node goes under its nearest
annotated ancestor's, and boxes without one are skipped. It shares
Automation IDs with the Semantic Tree, so a client can match a View it
reads about to where it is on screen, and interpret a screenshot.

- **Roots are windows,** with `props.screen_origin` (`{x, y}`, the window's
  place on its screen in points) and `props.scale` (device pixels per
  point).
- **Bounds** are `{x, y, width, height}` in logical pixels (points) in the
  window's coordinates, each edge rounded to the nearest pixel.
- **The shown workspace** holds its panels, nested under their splits as in
  the Semantic Tree, each split bounded by what it holds. Each panel has
  its bounds, its tab strip (`tab_strip`) holding a `tab` per View, named
  by its title, the shown one `selected`, and its Selected View,
  `@previous` included. A window is named by its title, a workspace by its
  label. Workspaces built only for their previews aren't placed.
- **The sidebar** is its window's panels, each holding its regions
  (`section`), each holding its rows (`row`): `props.role` is how the Core
  draws the row (`row`, `card`, `chip`, `section`, `container`,
  `pass-through`; none for a role this build doesn't know), so groups,
  summaries and references are rows too;
  `props.depth` is its steps in from its section, `props.entity` its
  subject, and `props.workspace` the workspace it opens. Rows scrolled out
  of a region aren't built, so aren't placed.
- **Detached Cards** (`card`) are under the window, or the row or region
  that holds them. One floated into a popup window of its own is under its
  window too, with bounds in that window's coordinates where the popup
  shows it, so they may reach past the window's own bounds.
- **An overlay** (`overlay`, the query) has `props.query`, what has been
  typed into it, and `props.items`, the IDs of the rows its list shows, in
  order. Rows scrolled out of it aren't built, so aren't listed. Two rows
  that stand for the same thing have the same ID, so an item can repeat;
  go by position, not by ID, to tell them apart. Items are IDs, not nodes:
  they have no bounds. A command's item ends in that
  command's ID, which `POST /v1/commands/invoke` takes. A file's item ends
  in `file/` and its path, so an absolute one doubles the slash:
  `<overlay>/item/file//home/me/notes.md`. A path that isn't UTF-8 keeps
  its item, and its place, with U+FFFD for what isn't.
- **The overview,** while it shows, is a `tile` per workspace, with
  `props.workspace` and its bounds after the camera, the current one
  `selected`; its workspaces' panels aren't placed.
- **Sensitive nodes** have the `sensitive` state. Terminal Views are
  sensitive unless `automation_terminal_text` is `screen`, and foreign
  content (Jackstay, porthole and web Views) always is. Chrome, the
  sidebar, tab strips, headers, cards and overlays are not. Images blank
  exactly these nodes.
- **Camera flights.** While a window's camera is in a flight, the window is
  reported with its last still placement, bounds included, and the
  generation holds until the camera settles. A window not yet seen still
  is reported without bounds. Actions name their targets by ID, not
  pixels, so bounds that lag a flight don't affect them.

```json
{
  "schema": 1,
  "generation": 12,
  "nodes": [
    {
      "id": "window/0193a0c4-6f1e-7b2a-9c3d-4e5f60718293",
      "kind": "window",
      "state": ["active", "visible"],
      "durable": true,
      "bounds": {"x": 0, "y": 0, "width": 900, "height": 600},
      "props": {"screen_origin": {"x": 120.0, "y": 80.0}, "scale": 2.0},
      "children": [
        {
          "id": "window/0193a0c4-6f1e-7b2a-9c3d-4e5f60718293/panel/7",
          "kind": "panel",
          "state": ["visible"],
          "durable": true,
          "bounds": {"x": 3, "y": 105, "width": 285, "height": 468},
          "children": [
            {
              "id": "window/0193a0c4-6f1e-7b2a-9c3d-4e5f60718293/section/.section:workspaces",
              "kind": "section",
              "name": "Workspaces",
              "state": ["visible"],
              "durable": true,
              "bounds": {"x": 3, "y": 105, "width": 285, "height": 468},
              "children": [
                {
                  "id": "window/0193a0c4-6f1e-7b2a-9c3d-4e5f60718293/section/.section:workspaces/row/1:p7:section5:local8:.section10:workspaces4:item10:wheelhouse10:.workspace36:0192f1a2-3b4c-7d5e-8f60-718293a4b5c6",
                  "kind": "row",
                  "name": "work",
                  "state": ["selected", "visible"],
                  "durable": true,
                  "bounds": {"x": 7, "y": 133, "width": 261, "height": 20},
                  "props": {
                    "role": "row",
                    "depth": 0,
                    "entity": {"provider": "wheelhouse", "kind": ".workspace", "id": "0192f1a2-3b4c-7d5e-8f60-718293a4b5c6"},
                    "workspace": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6"
                  }
                }
              ]
            }
          ]
        },
        {
          "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6",
          "kind": "workspace",
          "state": ["selected", "visible"],
          "durable": true,
          "bounds": {"x": 0, "y": 0, "width": 900, "height": 600},
          "children": [
            {
              "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/panel/1",
              "kind": "panel",
              "state": ["active", "visible"],
              "durable": true,
              "bounds": {"x": 328, "y": 33, "width": 569, "height": 564},
              "children": [
                {
                  "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/panel/1/tabs",
                  "kind": "tab_strip",
                  "state": ["visible"],
                  "durable": true,
                  "bounds": {"x": 328, "y": 33, "width": 536, "height": 33}
                },
                {
                  "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/view/primary",
                  "kind": "view",
                  "state": ["selected", "focused", "visible"],
                  "durable": true,
                  "bounds": {"x": 328, "y": 65, "width": 569, "height": 531}
                }
              ]
            }
          ]
        },
        {
          "id": "window/0193a0c4-6f1e-7b2a-9c3d-4e5f60718293/overlay/query",
          "kind": "overlay",
          "state": ["focused", "visible"],
          "durable": false,
          "bounds": {"x": 455, "y": 60, "width": 315, "height": 96},
          "props": {
            "query": "split",
            "items": [
              "window/0193a0c4-6f1e-7b2a-9c3d-4e5f60718293/overlay/query/item/command/split_panel",
              "window/0193a0c4-6f1e-7b2a-9c3d-4e5f60718293/overlay/query/item/command/new_panel_right"
            ]
          }
        }
      ]
    }
  ]
}
```

### Images

`GET /v1/observed/image?id=<automation-id>` draws a window, or a node the
Placement Tree places, as an image. It is served under `observe` and `full`.

- `id`: the node. Required.
- `max`: the longest side, in image pixels; default and limit 4096. The
  image keeps the node's aspect and is never finer than the pixels its
  source has.
- `format`: `png` (default) or `webp` (lossless).
- `marks=1`: each node drawn with a 1px outline and its short ID (the last
  segment of its Automation ID) at its top left.

**The response** is `multipart/mixed`: the image first, then its metadata
as JSON (CBOR with `Accept: application/cbor`). Each part has its
`Content-Type` and `Content-Length`. The metadata:

- `cursor`: `<instance-uuid>:<generation>`, as a tree's. The image and its
  bounds come from the same frame, whose trees a waiting image builds as a
  read does; they match `/v1/observed/placement` at that generation.
- `scale`: image pixels per logical pixel. `width` and `height`: the
  image's size.
- `nodes`: the node and its subtree, as the Placement Tree has them, with
  bounds in image pixels (the node at `0,0`).
- `redacted`: what the image blanked, each once, in the order drawn (see
  below).

A queued image asks for frames as a waiting tree read does, so an idle
window, which builds no frame of its own accord, builds the one that
serves it.

**What is drawn.** The next frame draws the window, or the workspace,
again offscreen for the image only, at the size `max` asks for, framing
the node; the window's own frame is unchanged. Which one depends on the
owner the ID starts with:

- **Workspaces** (`workspace/…`, its panels and Views): the workspace,
  in its own coordinates, where the camera doesn't apply, so a request
  never waits for a camera flight. Any workspace open in a window can be
  drawn, shown or not. Its image spans its whole region, the window's
  size, including what the window draws over it there (the sidebar, the
  title bar), which the walk leaves as the theme's background.
- **Windows** (`window/…`, the sidebar, the overview's tiles, cards and
  overlays): the window, once a camera flight ends, cropped to what the
  window shows of the node. While a window's camera flies, the requests
  behind its request go first. Popups are drawn in the window, where
  they open. A Detached Card is never cropped to the window: one in the
  window is kept inside it anyway, and one floated into a popup window
  of its own is placed where the popup shows it, which can be past the
  window's edge. Its image is the card whole, on the window's background
  where the popup would show the desktop.

**What is blanked:** every node with the `sensitive` state. It is drawn
as its placeholder and what it holds is never drawn; anything drawn over
it (an overlay, a card) is drawn as it is.

**Previews** (an overview tile, a hover card's workspace, a View being
dragged) are drawn from what they show, blanked the same way, never
copied from the screen. A preview whose workspace this frame didn't build, or the cover
flow's 3D cards, is a placeholder whole, labelled `workspace preview`.

**`redacted`'s IDs:** a placed node drawn as its placeholder is listed by
its own Automation ID, wherever it was drawn: the terminal inside an
overview tile is `workspace/<uuid>/view/<key>`, as in its workspace, not
an ID under the tile. A box no node places (a dragged View, a preview
drawn whole) is listed by the deepest node of `nodes` holding its centre.
Past 256 placeholders in one image, the rest are still drawn as
placeholders, but listed only as the node the image was asked for: the
list then says something was blanked there, not exactly what.

**A preview's first frame:** a workspace a preview shows that wasn't
built before is built for the image, and its terminals haven't drawn yet
on that first frame, so they show empty, never their screens. A second
image shows them.

**A placeholder** is the theme's background colour with one centred line,
what it is and where: `terminal · ~/dev/wheelhouse · 120×40`. It is never a
blur. The label
itself is not blanked: it names what the View is and where, as the trees'
`terminal` prop already does (`process`, `cwd`, `cols` and `rows`); only a
terminal's screen is kept from images.

**Statuses:**

- **404:** automation is off (before the query is read), no node has the
  ID, or its window closes before its frame.
- **400:** a missing `id` or a malformed parameter.
- **409:** the node has no pixels: a View its panel doesn't show (a
  background tab, `@previous` while hidden), or a node its window shows
  none of.
- **503:** no frame could draw it within 5 seconds (a window whose camera
  never settles), or more than 8 requests are waiting. A request that
  waits holds up none behind it; a frame serves one image.

Nothing is drawn or encoded until an image is asked for, and encoding
runs off the UI thread. An image of a workspace keeps it rendered as a
preview is, until the preview cache evicts it.

### Example: the Caller Context

An agent in a Wheelhouse terminal asks where it is:

```sh
curl --unix-socket "$WHEELHOUSE_SOCKET" "http://wheelhouse/v1/observed/self?session=$CLEAT_SESSION"
```

```json
{
  "schema": 1,
  "generation": 3,
  "session": "convoy-1-work",
  "views": [
    {
      "id": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6/view/primary",
      "workspace": "workspace/0192f1a2-3b4c-7d5e-8f60-718293a4b5c6",
      "subject": {"provider": "flotilla", "kind": "vessel", "id": "convoy-1/work"}
    }
  ]
}
```

No view showing the session is an empty list, not an error. Several views
can show one session. The caller states its session and the endpoint
doesn't verify it: Caller Context is a convenience, not security.

## Commands

The shell's named commands, the ones the palette and keybindings run
(ADR 0014). There is no synthetic input: what an agent needs to do is given
a named command.

| Route | Answers |
| --- | --- |
| `GET /v1/commands` | the commands a client may invoke |
| `POST /v1/commands/invoke` | runs one, once the frame that runs it ends |

Both need `automation: full`: `observe` answers 403 with why, and `off` 404.
Responses are `Cache-Control: no-store`, in JSON or, with `Accept:
application/cbor`, CBOR, as for the reads. Errors are text: the reason.

### Discovery

`GET /v1/commands` is built from the command tables
(`native/src/uishell/uishell_commands.h`, `native/src/shell/shell_commands.h`)
as the UI gives them, so it can't drift from them. It lists each command the
palette lists (`ListInUI`), and each internal one whose own entry opts in
with `UIShell_CmdFlag_Automation` (`select_workspace`, for now). There is no
allow-list elsewhere.

```json
{"schema": 1, "commands": [
  {"id": "command/open_url", "display_name": "Open URL", "description": "Opens a web page tab at an address.",
   "tags": ["web", "browser", "page", "url", "open"], "args": [{"name": "string", "required": true}], "targets": "panel"}
]}
```

- **args:** what the command's query slot takes, named `file_path`,
  `string`, `cursor`, `cfg`, `address` (a binary view's offset) or `command`
  (another command, for `run_command` and `open_tab`), and whether it is
  required. Most commands take none.
- **targets:** what it acts on: `panel` for one that opens a tab (the tab
  flag) or whose entry's context filter says `panel`; `view` or `workspace`
  for one whose filter says so; otherwise `none`.

### Invoking

```json
{"command": "command/split_panel", "target": "workspace/<uuid>/panel/1", "session": "<cleat-session-id>", "args": {}}
```

Only `command` is required; any other field is a 422.

- **target:** an Automation ID: `workspace/<uuid>` or `window/<uuid>`, a
  panel (`<owner>/panel/<id>`; a window's are its sidebar's), or a View.
  It fills the window, panel and view registers: a View's panel and window,
  and a panel's Selected View. A command that acts on a panel or a View
  takes a panel or a View, and a workspace's takes any.
- **session:** with no target, a command that acts on something takes the
  one View its **Caller Context** shows, resolved as `self` resolves it.
  Several are a 409; none, or neither field, a 400. It never falls back to
  whatever has focus. A command that acts on nothing runs on that View when
  there is exactly one, and on none otherwise.
- **args:** by name, as the listing gives them: a string for each, but
  `cursor`, `{"line": 3, "column": 1}` (column defaults to 1), and
  `address`, a number. A required argument that is missing is a 422.

**Non-interactive.** An invocation never opens a prompt or palette: a
command that would (`open_palette`, say) refuses, 403. It never raises or
activates the OS window, and moves no keyboard focus, unless the command is
about focus (`focus_panel`, `next_tab`, and the others flagged
`UIShell_CmdFlag_Focus`): focus moves only off a panel it closed.

**Result.** It is taken at a frame's end and runs in the next frame, with
what it pushes; the request waits for that frame's end, and then:

```json
{"cursor": "<instance-uuid>:<generation>"}
```

The cursor is that frame's, as `/v1/observed/events` gives them, so the
tree at it shows what the command did: resume the stream there to follow
what comes after. A 200 says the command ran, not that it did what was
wanted; a user error it logs (a refused dock move, say) is a 422 with that
message instead, until refusal codes come (#557).

| Status | Meaning |
| --- | --- |
| 400 | no target, and no Caller Context to take one from |
| 403 | not invocable: not listed, or it would open a prompt; or `automation: observe` |
| 404 | no such command; or automation is off |
| 409 | the Caller Context shows several views |
| 422 | a target or argument it can't take, or that isn't there; or what refused it |
| 503 | 64 invocations wait already, or the UI didn't run it within 5 seconds |

A 503 for the deadline doesn't take the command back: once the UI has taken
it, it may still run. A command that `run_command` or `open_tab` runs, as
their `command` argument, is held to what invoking it would be: listed, and
needing no argument.

## Intents

`POST /v1/intents/apply` applies one of the Core's intents
(`docs/design/change-stream.md`) by its stable name, and answers with the
Core's receipt: whether a logical change worked, which a command's 200
can't say (ADR 0014's amendment). It needs `automation: full`, as commands
do.

```json
{"intent": "close-tab", "owner": "workspace/<uuid>", "tab": "workspace/<uuid>/view/u:2"}
```

`owner` names whose state it changes, and every panel, tab and row is an
Automation ID; a field the intent doesn't take is refused.

| Intent | Fields |
| --- | --- |
| `select-tab` | `panel`, `tab` (none selects none) |
| `move-tab` | `tab`, `to` (a panel), `after` (a tab; none: first) |
| `close-tab` | `tab` |
| `drop-tab` | `tab` (from any arrangement), `to`, `dir` (none: into `to`), `after` |
| `split-panel` | `panel`, `dir` |
| `close-panel` | `panel` |
| `reorder-panel` | `panel`, `after` (a panel; none: first) |
| `resize-panel` | `panel`, `delta` (of its parent, for the boundary after it; the Core keeps both sides at `floor`), `floor` (0 to 0.5, default 0) |
| `equalize-panel` | `panel` |
| `copy-subject-url`, `activate` | `entity`: `{provider, kind, id}` |
| `activate-placement`, `toggle-placement` | `key`: a row, `window/<uuid>/section/<region-key>/row/<node-key>` as the Placement Tree has it, or `section/<region-key>/row/<node-key>`; the Core's row is the same in every window |
| `set-variable` | `key`, `name`, `value` (none resets it) |
| `toggle-display-variable` | `name` |
| `new-workspace` | `name` (none: the lowest free "Workspace N"), `home` (none: the default group) |
| `close-workspace` | `workspace`, `keep` (default `false`) |
| `set-workspace-home` | `workspace`, `home` |
| `rename-workspace` | `workspace`, `name` (absent or null clears the user's name) |
| `set-workspace-mood` | `workspace`, `mood`: a theme's code name, such as `solarized_dark`, never its display name (absent or null clears it) |
| `remove-ended` | `entity`: `{provider, kind, id}` |

`dir` is `left`, `up`, `right` or `down`. A `home` is
`{"home": "group", "id": "<group>"}`, or `{"home": "project", "id": "<project>"}`
(`"id": null` for none: a re-homed workspace goes back to its group), with
neither ID empty.

- **Arrangement intents** (the first nine) take `workspace/<uuid>`, or
  `window/<uuid>` for a window's sidebar dock, as `owner`, and panels and
  tabs of the owner's (a dropped tab may be another's). Until the Core's
  stores take intents (#441), Wheelhouse applies one as its own commands
  do, to the owner's live arrangement, the dock rules checking a move or a
  drop first, and the store commits it in the next frame. Its `request` is
  the endpoint's own number until then, so don't compare it with a sidebar
intent's, which is the Core's.
- **Sidebar intents** (the rest) take the window whose sidebar it is, or
  `workspace/<uuid>` for the window that shows that workspace. Their host
  effects (opening or focusing a workspace, copying a URL) are carried out
  as for a click. A row is named by the ID the Placement Tree gives it.
  `activate` names its row by subject instead, and the Core finds it,
  whether or not it is placed: a row scrolled out of its region, or under a
  collapsed one, still activates. When no row shows the subject (itself, or
  as a reference's target), it is a 422 that says so, and nothing changes.
- **Lifecycle intents** (the last six, #631 and #676) open, close,
  re-home, name, give a mood to and remove the workspaces of a window, named as for a sidebar intent; the
  `workspace` they name must be one of that window's, by its
  `workspace/<uuid>`. Wheelhouse applies them as the palette, the + entry
  and a row's close and drop do, carrying out what they open, focus, close
  and detach as for a click, and never asking first. Wheelhouse makes a new
  workspace's ID: an accepted `new-workspace` answers with it as
  `"workspace": "workspace/<uuid>"`, and the tree at its cursor has it.
  Closing the last open workspace opens a fresh one, as a click does. The
  Core refuses closing a workspace it hasn't seen open, or a kept one,
  clearing the name of a workspace without a subject (it would have none),
  and removing a subject that hasn't ended; Wheelhouse refuses a mood that
  names no theme it has.

The UI applies an intent at a frame's end; the request waits for the next
frame's end, by when what it changed is committed, and then:

```json
{"accepted": true, "request": 12, "cursor": "<instance-uuid>:<generation>"}
```

The tree at `cursor` shows what it changed, as for a command. A refusal,
by the Core, by the dock rules, or because an ID names nothing there, is
422 with nothing changed:

```json
{"accepted": false, "reason": "close-panel doesn't apply to that arrangement"}
```

Both answers are a receipt: read `accepted`. Other errors are text, as for
commands: 400 for a body that isn't JSON, 503 when the queue is full or the
UI didn't answer within 5 seconds. A 503 for the deadline means the outcome
is unknown: the intent may have been applied, so check the tree before
sending one again, as most intents (`toggle-placement`, `split-panel`)
aren't safe to repeat.

A row's region is read but not checked: the Core keys rows by node key
alone, so a wrong region with a right key still names that row.

### Opening a subject and waiting for it

`activate` with a subject (or `activate-placement` with its row) opens the
subject's workspace, or shows it when it is open, as a click on its row
does. A lifecycle intent opens what it opens the same way. What happens next
arrives on the event stream: the workspace appears with its subject in
`props.subject`, and its primary View (`props.slot` `primary`) either
attaches (`props.wait.state` `none`) or settles into a [wait](#waits). Each
step moves the generation.

1. Open `/v1/observed/events` (or resume it with the last cursor you have),
   so no change is missed.
2. Send the intent and take the `cursor` from its receipt. The tree at that
   cursor already has what the intent did; later steps come after it.
3. Read events until one at or past that cursor shows the subject's
   workspace with its primary View's `props.wait` where you want it, or until
   your own deadline. A Slot that waits on its provider can wait
   indefinitely: decide how long to give it.

```sh
curl -sN --unix-socket "$WHEELHOUSE_SOCKET" http://wheelhouse/v1/observed/events &
curl -s --unix-socket "$WHEELHOUSE_SOCKET" http://wheelhouse/v1/intents/apply \
  -d '{"intent": "activate", "owner": "window/<uuid>", "entity": {"provider": "flotilla", "kind": "vessel", "id": "convoy-1/work"}}'
```

A client that checks only once reads `/v1/observed/semantic` after the
receipt instead: its generation is at least the cursor's.

## Observed workdirs

`GET /v1/observed/workdirs` (README, "Live core facts") gives each terminal's
directory. Each row now also has `view`, the View's Automation ID, or null.
**`view_id` is deprecated:** it is a session-local number that names nothing
outside this process. Use `view`.

## Recording

`--ingress_record` captures these requests with the others, as
`pm-connect.md` describes: for a read or a stream, its method, path (without
the query) and status; for an invocation or an intent, its body too, so a
recorded agent session can be replayed as a test. An image's record has its
metadata as `response`; its pixels are never recorded.
