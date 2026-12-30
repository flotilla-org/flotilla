# Arrange mode

In normal use nothing floats over a View. A panel's controls are in its tab
strip when it has one, in the Tool Strip's menu, and in commands. Arrange mode
brings them out for every panel at once, to move, swap, fill and close panels,
and lets the sidebar's sections and shortcuts be arranged beside them.

## In normal use

- A panel with one View has no tab strip and no `⋯`. Every pixel of it is the
  View's.
- A right click on a View's icon in the Tool Strip opens its panel's menu.
  `panel_menu` opens the Active Panel's.
- A collapsed View Dock has no width. `toggle_dock` opens and closes it. While
  a View is dragged, the right edge of a View with a collapsed dock takes it,
  and opens the dock with it.
- `show_terminal`, `show_conversation` and `show_page` switch a View between
  its entity's Facets, and are in the menu.

## The mode

`toggle_arrange` turns it on and off: Cmd+E on macOS, Ctrl+Shift+E elsewhere,
Window > Arrange Panels and Sidebar, and the button at the right-hand end of the
title bar, which every page has. In the overview that button is greyed out. Esc
leaves. Holding the look
keys, Option+Cmd or Ctrl+Alt, shows the same until they are let go: after a
wait, so that a shortcut typed with them shows nothing, and until a drag under
way has ended. The bars then show their controls' keys, without the look keys.

The sidebar's sections are outlined, and above its footer are the sections that
were closed, each with Bring back, and New section. The footer's shortcuts can
be added, removed and dragged there ([notices.md](notices.md)). So the mode has
something to arrange on a page with only the sidebar. The look keys show the
panels' bars alone, and move nothing.

The mode belongs to a window and is not saved. Showing another workspace, or
the overview, leaves it.

Each panel's bar has a handle with its name, which drags the panel with all of
its tabs, then Swap, Dock, Fill, `⋯` and Close. A panel with tabs has its bar
at the end of its strip. As room runs out the name goes first, then Fill, Dock
and Swap, which stay in `⋯`, then `⋯`. The handle and Close stay, at any width.

## Who does what

The core (`wheelhouse-core`'s `arrange`) has the rules: when the bars show,
when the look keys' wait ends, which panel fills the workspace, which controls
a bar offers and which it keeps. It takes the time as an argument and returns
when it next needs a frame, so it has no timer. Swapping is an arrangement
intent, `swap-panel`. A frontend measures its controls and draws what the core
returns; natively that is `uishell_arrange.c`, from the
[page parts](page-parts.md).

## Drawing a View smaller

A View in the mode is laid out at the size it has outside it, and drawn
scaled into the room below the bar. `UI_Box.shown_rect` says where a
`UI_BoxFlag_RenderToSurface` box is shown when that is not its own rectangle,
and the draw walk scales its surface there, as the overview does with its
tiles. So a terminal keeps its columns and rows, and its program is told
nothing.

A dragged boundary, or dock seam, is only shown until it is let go: Views
stay laid out as they were before the drag, and are laid out once at its end.

A View gets no pointer, wheel or keys in the mode. A box over it takes the
pointer, and it is built with no events, for the Views that read them
directly.
