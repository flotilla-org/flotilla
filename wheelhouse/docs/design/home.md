# Home

Home is the screen Wheelhouse opens to when there is nothing to restore. **Open
Home** opens it at any time, or selects the one that is open: it is in the File
menu and the overview's list, and can be put in the sidebar's footer.

It is a workspace template, `home` in `templates/flotilla-default.kdl`, on no
subject ([workspace-layouts.md](../core/sidebar-design/workspace-layouts.md#opening-a-template-by-name)).
Only the command and what the app opens to know its name. Each part is a Slot
with an ordinary View, and none knows it is on Home:

| Part | View | From |
|---|---|---|
| Start something | `picker` | The + screen's own ([new-picker](new-picker/README.md)) |
| Waiting for you | `table`, `rows=list` | flotilla's `inbox` table: what waits on whoever is here, newest first |
| Running now | `table`, `rows=cards` | flotilla's `convoys` table: those whose crew is stalled first, then the newest |

What a table's link says to look like this is in
[page-parts.md](page-parts.md#a-table-on-a-page).

It has two layouts, which the tool strip switches: **reading**, the three parts
in one column, and **running**, the cards large with the rest down the side. A
person's changes are kept over the template as any workspace's are. A simpler
Home is a layout with fewer parts, down to one View that fills it.

## As tall as its rows

A View that says how tall its content is (`rd_view_fit_height`) gets that height
when it is alone in its panel and stacked with others; what is left goes to
the panels that say nothing, or stays empty. Where they don't all fit, each gets
its share and scrolls. They are read together, so none is dimmed for not having
the focus.

Dragging a boundary in such a column sizes it by hand: its panels keep the sizes
they then have, in that layout and on this device (`sized` in the column's
Presentation State). Double clicking the boundary, or resetting the layout, fits
them to their content again.

## What it leaves out

Home shows only what is served. A crew's card has its title, project, state and
change requests, and no line about what it is doing: no table has one. What
finished since you last looked waits for flotilla-org/flotilla#6070.

With no fleet it shows what can be started on this machine, and each table's part
says that none is connected, with a link to connect one.
