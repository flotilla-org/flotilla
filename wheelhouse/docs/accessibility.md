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
value but `on`). An adapter costs nothing until an assistive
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
window's title, a workspace's label, a tab's title, a row's text. A panel
the walk leaves unnamed takes its selected tab's title, else its first
section's (a sidebar panel's), and an overlay is
named by the command whose query it is. A node the walk gives no text has
its kind's name: "Empty panel" for a panel with neither, "Command palette"
for the palette's own overlay, "Tabs" for a tab strip, "Commands" for the
palette's item list and "Workspaces" for the overview's. These are constants
in `crates/wheelhouse-accesskit/src/names.rs`, kept together for #557 to
translate. Still unnamed: a workspace without a label and a Detached Card.

| Placement Tree kind | Role | Also |
| --- | --- | --- |
| `window` | Window | the root, always there, even before its first walk |
| `workspace` | Group | bounds are its panels', not the window its box spans |
| `panel` | Group | named by its selected tab, else its first section; holds its tab strip's bounds. Group, not Pane: Pane is AXUnknown on macOS |
| `tab_strip` | TabList | first in its panel |
| `tab` | Tab | `selected` for the shown View; controls its View |
| `view` | TabPanel | labelled by its tab |
| `section` | Tree | its pieces joined into one |
| `row` | TreeItem | level (`depth` + 1), expanded when it can be, `selected` |
| `card` | Group | |
| `overlay` | Dialog | |
| — | ListBox | `<overlay>/items`, holding the overlay's items |
| overlay item | ListBoxOption | `<overlay>/item/<key>`; the highlighted one has focus; a repeat is `#2`, `#3`, … |
| — | ListBox | `<window>/overview`, holding the overview's tiles |
| — | ListBox | `<window>/strip`, named "Tool strip", holding its entries |
| `strip_entry` | ListBoxOption | named by what it is, its section and what it says; the one the keys are on has focus |
| `button` | Button | a control a View draws among its content, named by what it does; the one Tab is on has focus |
| `tile` | ListBoxOption | the current workspace's has focus while the overview shows; AXStaticText on macOS, which can still be pressed |

The palette's highlight and the current workspace's tile are focus, not
`selected`. UI Automation gives Invoke only to a node without `selected`,
and its Select on a node already selected does nothing: no Click is sent.
A selected item or tile could then not be run from a tool, though the one
a screen reader user is on is the one they try. Without `selected`, both
are invocable (Invoke on Windows, AXPress on macOS). Tabs and sidebar rows
keep `selected`: there, re-selecting the shown tab or the selected row doing
nothing is right.

Split panels, a panel holding others, are in the Placement Tree but not
here. The walk has no box for a split, so it has no record for one: the Core
builds splits from the Semantic Tree's arrangement, which the shim doesn't
get. Adding them needs each panel's record to carry its chain of splits.

A node's bounds hold its children's. A hit test searches children last to
first, so a workspace with the window's bounds, drawn after the sidebar,
would answer for every point over the sidebar.

Bounds are each window's in the platform's coordinates: device pixels, from
the window's top-left on Linux; the window's own place is the adapter's
root bounds. An overlay item has its list's bounds, which are the overlay's.
The walk has no box for an item, and its row's box isn't laid out yet when
the item is recorded. The Placement Tree gives items no bounds.

Known gaps in the palette: its search field isn't in the tree, and only the
items it shows are exposed, not the whole list it filters. At open no item
is highlighted, so focus is the palette (the dialog). From the first Down
key, the highlighted item has focus.

A conversation's or a document's buttons are those of its bar, and those
beside a message, a tool call or a code Block (copy, open, expand, remove) while
they show: when the pointer is over what they are for, or Tab is on one. The
text itself isn't in the tree yet (flotilla-org/flotilla#6223).

Focus is the Placement Tree's: the highlighted item of a focused overlay, or
the focused overlay, or the current workspace's tile while the overview
shows, or the View's button Tab is on, or the focused View, or the active panel, or else the window.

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
| view | Focus | focuses its panel |
| row | Click | activates it (`activate-placement`) |
| overlay item | Click | runs it, as choosing it in the palette does |
| tile | Click | opens its workspace, as clicking the tile does |
| tool strip entry | Click | opens it, as clicking it does; *Layout* opens its menu |
| button | Click | presses it, if it still shows |

Rows, overlay items, tiles and buttons take Click only, not Focus, though #948 asked
for every node to be focusable. Keyboard focus in Wheelhouse is a panel's or
the palette's, and none of these has one of its own to move to: a Focus on
one is dropped, and their nodes don't list it.

An overlay item runs through the palette's own accept, not the endpoint's
`POST /v1/commands/invoke`: that refuses a command that asks for more, and
in the palette, asking for more is choosing it.

## Trust

Any process of the user's that reaches the session's accessibility bus can
read every window's tree and do its actions: switch tabs and panels,
activate sidebar rows, open workspaces, press the buttons a View shows, and run
what the open palette lists, commands and files alike. That is what assistive tools need, and as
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
- **macOS:** AccessKit's subclassing adapter on each window's content view
  (`MAC_WM_ContentView`), which answers AppKit's accessibility methods on
  the main thread. The adapter maps node bounds to the screen itself,
  flipping y and dividing by the backing scale. AppKit keeps keyboard focus
  on the window, not the content view, so windows are the window manager's
  own NSWindow subclass, `MAC_WM_NSWindow`, which asks the content view which
  node has focus. AccessKit names no node when focus is the tree's root (the
  window), so the window then answers with itself: with no panel active,
  focus is the window, as on the other platforms. AccessKit's own forwarder
  (`add_focus_forwarder_to_window_class`) isn't used, because it answers
  nothing in that case. NSWindow itself is left alone.
- **Windows:** AccessKit's adapter, answering `WM_GETOBJECT` in the window
  procedure through the window manager's `wm_win32_set_get_object`. UI
  Automation asks for a tree inside that message and won't wait for a
  frame, so a window with no walk yet answers with the window alone, and a
  frame is asked for. UI Automation never says a tool has left: a window
  once asked keeps being walked. accesskit_windows 0.35.3 raises no
  `StructureChanged` event, so a tool doesn't hear that nodes were added or
  removed and has to read the tree again after a change. That is upstream.

## Tests

`buck2 test //wheelhouse:wheelhouse-accesskit-unittest` plays the updates to
`accesskit_consumer`'s tree (as a tool sees it) and checks roles, structure,
IDs, that only changes are sent, where actions go, and the allocations.
`tools/test-accesskit.py` reads a running Wheelhouse over AT-SPI and acts on
it: it needs `dbus-daemon`, `at-spi2-registryd` (`at-spi2-core`), `python3-gi`
and `gir1.2-atspi-2.0`, and a display.
