# Sidebar group and section headers

Settled with the operator on 2026-10-08 (workstream A: #261, #263, #250 and
#210 item 1). The choices were tried in
[sidebar-header-controls-prototype.html](sidebar-header-controls-prototype.html),
preset "Groups redesign"; the operator's knob values are at the end.

## Groups

- **One look for every group.** Project groups and local groups look the
  same: an inset card. Any difference comes later from an icon or badge, or
  from what the group opens (opening recipes).
- **The card** is inset equally from the left and right, its background
  faintly tinted with a project's colour (a neutral one for a local group).
  It has no side accent strip, and no horizontal rule under the title.
- **The header** has no icon. Its title is semibold and lines up with the
  rows' icons. Collapse indicators follow the
  title at every level, before inline actions. A group's indicator is a
  small control (below). A collapsed group shows its count, dimmed, after the indicator, in
  room its title always leaves it, so collapsing moves neither the indicator
  nor the header's buttons. A project keeps its chips.
- **Three levels:** section (small uppercase), group (semibold), row
  (regular, with an icon). A UI font chosen in Settings has no semibold
  of its own, so its group titles are slightly larger instead.
- **Gestures (provisional):** the whole header drags the group, past the
  usual threshold, except its buttons and chips. A click collapses it. A
  double-click renames a local group in place; a project's name is its data.
  Opening stays on dedicated targets: a project's overview chip, and later a
  group's opening recipe.
- **Small controls** of sections and groups (the grip, collapse indicators,
  `+`, `⋯`, `×` and a section's toggles) are always there, faint, and plain once the pointer is on
  their row or header. So nothing appears or moves under the pointer. The theme
  says how faint (`controls` in its shape), and Small Controls in Settings
  overrides it; at 0 they show only under the pointer. `⋯` opens the same menu
  as a right-click.
- **Hovered** is one rule (`ui_pointed_at`) for all that shows only then: the
  pointer is over it, nothing on top has the pointer, and no press or drag
  from elsewhere holds it. So nothing shows or hides as a divider is dragged
  past, and a press on a control keeps the control.

## One row, one workspace

Settled with the operator on 2026-11-16, replacing "Expanding rows" (a
collapsed convoy's vessel chips, expanded to vessel rows). Several workspaces
on one row came from a vessel being a workspace; it made the sidebar hard to
predict.

- **A row is one workspace.** A header is a row too: a project's header is
  its project workspace, and nesting stays (roles and convoys under it). A
  click on a project's header opens its workspace; its disclosure collapses
  it. A local group's header is no workspace, so a click collapses it.
  Workspaces that live with a project (its `+`) are rows in its card.
- **A convoy's row is its convoy workspace.** Its vessels are a detail inside
  it (its agents, its strip), not rows or chips. Agents and vessels are to
  come apart, with vessels less in focus.
- **Roles are rows** under the project, first. They may later be an option,
  reached through the project workspace's strip instead.
- **PR and issue references stay inline, small.** A reference shows the
  shortest prefix of its repository's name that no other repository in the
  region shares (flotilla ADR 0049): `f!2343`, or `!2343` when one
  repository shows. Repositories of one name go by their owners too. The
  repository and number come from the subject's address (`subject.repository`,
  `subject.number`). Clicking opens it in the browser for now (#754).
- **New is on the header.** A group or project header has `+`, which opens the picker
  (new-picker/README.md) in a workspace living in the group or project.
  A header's menu is a right-click on it, or `⋯` at its
  end, as a row's is. A project's menu is its level's view (Sort by
  name, My own order; sidebar-rules.md, decision 10) after what any row's
  menu has. Its `⋯`
  always shows, and opens only if the menu has an item: whether it does is
  asked as it is clicked, not every frame. A section header's `+` offers New workspace (when its footer makes
  them: one group, or Workspaces) and New group (a section you made); with
  one, it does that. The footers below open on hover only with the dev
  toggle `sidebar_footer_rows`, kept to compare (see Making workspaces and
  groups), and Workspaces' fixed first row goes with them.
  The toggle and its footers go once making a workspace is settled (#751).
- **A row ends in its status, which becomes `⋯` while pointed at** (or while
  its menu is open): a `⋯` on every row would only be noise. `⋯` opens the
  row's menu (A row's menu, below). An ended
  row stays only while a workspace on its path is open (a convoy's, or one
  opened on its vessel before vessels left the sidebar); Remove from sidebar destroys
  those workspaces, so the row goes. There is no margin control: rows stop a small gap short of the edge
  (and of an overlay scroll bar's strip).
- **A name fades out at its end** when it doesn't fit, rather than ending in
  an ellipsis; there are no abbreviation tiers. A name gives way to its
  references down to a floor (about 40% of the row), then the references
  fold into "+N". A project's header has no overview chip: it is the
  workspace.
- **Rows show no buttons of their own** (a row's controls used to add rows
  below it).
- Follow-ups: #751 (making a workspace), #752 (when a row goes away), #753
  (reference overflow).

## A row's menu

Agreed with Robert on 2026-12-31 (#1008). A row stands for a thing, and its
menu acts on that thing, by `⋯` or a right-click. [Pictures](row-menu/). In this order, with a rule
between groups and an empty group left out:

1. **Openings:** Open, Open in split (beside what the shown workspace has).
2. **What its owner offers:** the verbs its table's server lists for its
   subject, in the server's words and order. Wheelhouse names no verb and no
   kind. One that doesn't apply now, or that the server marks `unlisted`,
   isn't listed.
3. **Its link:** Open in browser, Copy link, where its owner publishes one.
4. **The owner's destructive verbs,** in the theme's `bad` color, and Remove
   from sidebar for an ended row, which changes this Wheelhouse only.

- A verb with fields or a question opens its form where the menu was: what it
  does, to what, the question, Cancel. It is the form a table's row has
  (`uishell_acts.c`). A question stands in place of the verb's help, never
  beside it. A destructive verb always asks, with its help if its server gave
  no question, and the button that runs it is in the theme's `bad`. Any other
  runs at once.
- **The row says how it went:** Sending… in its status's place, and a refusal
  with its reason on lines under the row, until its × or the next run. A
  refusal whose row is gone is a notice.
- **A finished crew that something holds open** (sidebar-rules.md, 15) has the
  ways out in place of Remove from sidebar, which wouldn't ask: among the
  openings, Go to the terminal something runs in ("Go to htop"), and last,
  Close “coder” anyway… for each held workspace. That one asks where the menu
  was, and says what closing stops: a program Wheelhouse runs itself ends, and
  one in a Cleat daemon's session goes on. The row of the held workspace's own
  subject offers the same.
- The server's verbs are read when a menu first opens, never for a row or a
  frame. Until they are there the menu says it is waiting, or why the fleet
  can't be reached.
- **A table's row** (a section that lists a table, as Inbox does) has the same
  menu (#1012). Open does what choosing the row does. Its verbs are those the
  table's server lists for the row's own kind, not for what the row is about,
  and the table runs them without selecting the row. A refusal's lines
  move the rows below down.
- **A form outlives its act.** When the row leaves, or its server no longer
  offers the act, the form stays with what was typed and says it can't be done
  any more.
- Detach Workspace and Close Workspace are commands in the palette, on the
  shown workspace. A workspace of no subject has Close workspace in its row's
  menu too, as nothing else would.

## Making workspaces and groups

With the dev toggle `sidebar_footer_rows` (otherwise a header's `+` opens
the footer, already a name field; see One row, one workspace):

- **New workspace** is a footer. When the pointer reaches a group's last
  row, a "+ New workspace" row pushes in below it, and leaves with the
  pointer. A footer stays as it is while a button is held (dragging the
  scroll bar would otherwise open and close it as rows pass the pointer). Choosing it turns the row into a name field (Enter creates, Esc
  cancels). For a project, the workspace lives with the project.
- **New group** shares the trigger. At the section's last group, "+ New
  group" opens too, at the section's level: below the card when the group is
  a visible card, beside New workspace when it isn't (a one-group section,
  or Workspaces). Below the last card, anywhere under its last row keeps
  both open, so the pointer can reach New group. Choosing one makes it the
  name field, which takes the keyboard even from a focused terminal.
- **Workspaces** uses the same footer instead of a first-entry row.

## A panel's Views share its header

Settled with the operator on 2026-10-09. A sidebar panel has no tab strip;
its section header is one, so tabs no longer repeat the header. The header
has two levels:

- **The section (the panel) owns the ends of the row.** The grip on the left
  drags the whole section; collapse and × sit together on the right. Collapse
  is the section's state (a panel option), so every View in it shows the same;
  × closes every View it holds.
- **The titles between are tabs.** The selected View's title is the header's
  title, with its count, controls and menu; the others sit beside it as
  compact titles, in tab order, split by hairlines like unselected browser
  tabs. Beside others, the selected title shows full strength over an accent
  underline, and so do its View's display controls, which are its alone.
  Later, unselected titles may recede further. A click on another title selects it (opening a collapsed
  section); a click on the selected one collapses or expands, as before; a
  drag moves that one View; a middle click closes it. There are no per-title
  ×s.
- **Narrow,** compact titles shrink to 3em, then those that don't fit go
  behind a "+N" chip whose menu selects them.
- **The row is the panel's tab strip for drops** (drag-model.md, "Drop-target
  visuals"): a View dropped on it lands in the gap under the pointer, marked
  with an accent bar. A one-View panel's header takes them too, so a View can
  join it first or second, and a one-group section's title drag can join
  another section as a tab (#262).
- **A whole section drops as its Views.** Dragged by its grip onto another
  header, a three-View section joins a one-View one as four, in order at the
  gap, not as a nested section; at an edge, its Views make the new panel
  there together. With one View, the grip's drag is that View's, so a
  one-group section keeps its group rules.
- **No `+`.** While [arranging](arrange-mode.md), **New section** (an empty
  section of its own at the sidebar's end, its name field open) is under the
  closed sections, above the sidebar's footer. The
  tray is likely to grow into a palette to drag Views out of.

## Collapse gives space back

A collapsed section's panel shrinks to its header along its parent's vertical
split, and the next open section below it (or above, at the end) takes the
space, so expanding restores one neighbour rather than all. Once all are
collapsed the last takes what's left. Expanding restores the size it had.
A boundary beside a collapsed section can't be dragged (only its header
shows; dragging would only eat into the size it returns to), and a drag
never leaves a saved size too small for a header. How space is shared may
be tuned later.
In a side-by-side split, the row shrinks only once all of its panels are
collapsed. A size the operator set by hand is kept.

## A section nobody has sized

In a sidebar sized by hand, a section that arrives (a new one the template
declares, or one put back) is given the others' average share. That is room
it may have, not a size anyone chose: it takes no more of it than its rows
need, and the next open section below it (or above) has the rest. Dragging a
boundary beside it makes the size it is left at its own, as for the others.
The window's `sidebar_presentation` says which sections these are, by the
`weight` it keeps for a section sized from its content.

## Scrollbars

The overlay scrollbar shows while scrolling, while it is dragged, and while
the pointer is on its own strip at the outermost edge, then fades after about
a second. A faded thumb takes no clicks. A row stops short of the widest
scrollbar strip, so the bar never covers its status or `⋯`. This is a change
to the shared scroll region, so every scrolled area gets it.

On macOS it follows "Show scroll bars": when that is "Always", the bar keeps
the subtle style but its width is reserved.

## Not here

Card controls (minimum size, distinguishable glyphs, hover reveal when
docked; #210 item 4) belong with the card features and profiles work (#89).

## Prototype values

```json
{"gHead":"new","gWeight":"600","discHover":"hover","gActs":"hover","newWs":"footer",
 "trigger":"edge","newGroup":"beside","tabs":"on","scroll":"activity","plus":"footer",
 "btn":"quiet","toggles":"segmented","vis":"hoverKeepOn","secClose":"hoverX",
 "tipStyle":"unified","tipText":"rich","count":"collapsed","disc":"after","grab":"gripHover",
 "rowClose":"margin","status":"trailing","both":"detachClose","proj":"card","margin":18,
 "pdisc":"after","width":338}
```
