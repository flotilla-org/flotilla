# Accessibility

Wheelhouse gives the platform's accessibility API (AT-SPI on Linux) a tree of
each window, through [AccessKit](https://accesskit.dev), so screen readers and
computer-use agents can read and drive it (#948). The tree is the
[Placement Tree](protocol/automation-endpoint.md#placement-tree): the same
annotations on the same UI boxes, the same walk, the same Automation IDs. Boxes
without an annotation aren't in it, and nothing on `UI_Box` says a role.

The code is `crates/wheelhouse-accesskit` (the tree, its updates and where
actions go) and `native/src/uishell/uishell_accesskit.c` (the windows, the
walk's hand-off, and the actions done).

## When it runs

Each window has an adapter while the `accessibility` setting is on (the
default; `accessibility: off` in the user file closes them, as does any
value but `on`) and the build
has `WHEELHOUSE_ACCESSKIT` (the default; `WHEELHOUSE_ACCESSKIT=0` when
building leaves AccessKit out). An adapter costs nothing until an assistive
tool connects: only then does each frame annotate its boxes and walk them,
as it does while a Placement Tree client wants them, and one walk serves
both.

A frame sends a window's adapter only the nodes that changed since the last
it sent, and nothing at all when none did. A frame where nothing changed
allocates nothing in Rust.

## Nodes

A node's AccessKit ID is a 64-bit hash (FNV-1a) of its Automation ID, so it
is the same across frames and launches; its `author_id` (AT-SPI's
`AccessibleId`) is the Automation ID itself. Its label is its name: a
window's title, a workspace's label, a tab's title, a row's text.

| Placement Tree kind | Role | Also |
| --- | --- | --- |
| `window` | Window | the root, always there, even before its first walk |
| `workspace` | Group | |
| `panel` | Pane | |
| `tab_strip` | TabList | first in its panel |
| `tab` | Tab | `selected` for the shown View; controls its View |
| `view` | TabPanel | labelled by its tab |
| `section` | Tree | its pieces joined into one |
| `row` | TreeItem | level (`depth` + 1), expanded when it can be, `selected` |
| `card` | Group | |
| `overlay` | Dialog | |
| — | ListBox | `<overlay>/items`, holding the overlay's items |
| overlay item | ListBoxOption | `<overlay>/item/<key>`; the highlighted one `selected`; a repeat is `#2`, `#3`, … |
| `tile` | Button | |

Bounds are each window's in the platform's coordinates: device pixels, from
the window's top-left on Linux; the window's own place is the adapter's
root bounds. Overlay items have no bounds, as in the Placement Tree.

Focus is the Placement Tree's: the highlighted item of a focused overlay, or
the focused overlay, or the focused View, or the active panel, or else the
window.

## Actions

Click and Focus, and no other. An action names a node; the node is looked up
in the tree last sent, and an action on a node that's gone is dropped. They
arrive on the adapter's thread, are queued, wake the UI loop, and are done
at the next frame's start, through the paths the Automation Endpoint uses.
No mouse event is made up. An action the endpoint's path refuses (a tab
that has gone from its panel, say) is logged to stderr; the tool hears
nothing back but the tree it next gets.

| Node | Action | Does |
| --- | --- | --- |
| tab | Click, Focus | selects its View (`select-tab`); Focus also focuses its panel |
| panel | Click, Focus | focuses it (`focus_panel`) |
| view | Click, Focus | focuses its panel |
| row | Click | activates it (`activate-placement`) |
| overlay item | Click | runs it, as choosing it in the palette does |
| tile | Click | opens its workspace, as clicking the tile does |

An overlay item runs through the palette's own accept, not the endpoint's
`POST /v1/commands/invoke`: that refuses a command that asks for more, and
in the palette, asking for more is choosing it.

## Trust

Any process of the user's that reaches the session's accessibility bus can
read every window's tree and do its actions: switch tabs and panels,
activate sidebar rows, open workspaces, and run what the open palette
lists, commands and files alike. That is what assistive tools need, and as
much as the `automation` setting's default, `full`, gives local clients
over the Automation Endpoint. An item runs only while its palette is open
and the item is in the tree last sent, so only one the window shows.
`accessibility: off` takes all of it away.

It is a permission of its own, apart from `automation`: `automation: off`
or `observe` limits clients of the Automation Endpoint, not assistive
tools. A screen reader's user who turns automation off still needs their
tool to act.

## Platforms

- **Linux:** AccessKit's unix adapter, on AT-SPI, under X11 and Wayland.
  Under Wayland no window knows where it is on its screen, so a window's
  bounds start at 0, 0, and so does every node's: a tool can read and act
  on the tree, but not place it on the screen.
- **macOS and Windows** come after this: AccessKit's subclassing adapter on
  each window's content view, and `WM_GETOBJECT` in the window procedure.
  Until then those builds keep the setting and open no adapter.

## Tests

`cargo test -p wheelhouse-accesskit` plays the updates to
`accesskit_consumer`'s tree (as a tool sees it) and checks roles, structure,
IDs, that only changes are sent, where actions go, and the allocations.
`tools/test-accesskit.py` reads a running Wheelhouse over AT-SPI and acts on
it: it needs `dbus-daemon`, `at-spi2-registryd` (`at-spi2-core`), `python3-gi`
and `gir1.2-atspi-2.0`, and a display.
