# The sidebar as one tree, drawn by rules

Settled with the operator on 2026-12-06, after the #804 live run showed an
agent session opening as a workspace with nothing tying it to its convoy.
This replaces the sidebar's fixed regions (Projects, Sessions, Git,
Workspaces) and its level-by-level loops. The keywords in the examples are
illustrative. They show the shape, not the final grammar.

## Why

- **The template spells out each level.** `data/sidebar/daily-driver.kdl`
  loops projects, then convoys, then chips. Sessions are a separate region
  that shows only Live sessions. A subject the loops don't reach ends up in
  "Other workspaces" (`presentation.rs`, `cover_workspaces`). It is
  labelled by its tab or host, not by where it belongs. That is how the
  #804 session came up as one of three identical "coder" rows.
- **Nesting is coming.** Sub-convoys and labelled parts of a large task
  need any depth. A layout with fixed levels can't hold them.
- **C decides too much.** `uishell_sidebar.c` caps indentation at three
  steps. It makes a depth-0 project a card and an inline leaf a chip, and
  it refuses to nest sections. None of that can be shared with the web
  sidebar.
- **The fixed regions split one world in two.** Sessions and Workspaces
  differ only in where their rows come from (flotilla or Wheelhouse). Git
  is a section because the git watcher published its repositories as
  entities of their own.

## Decisions

### The tree

1. **Flotilla's relations own the tree.** The tree is the subjects and
   their `subject.parent` links. Your personal arrangement of it is a view
   setting kept in Wheelhouse, and Reset drops it.
2. **Wheelhouse's own groups and workspaces are nodes in the same tree.**
   Where a node comes from is just one of its properties. There are no
   forced top-level sections:
   - sessions sit under their convoy;
   - git state is facts on the checkout or project it belongs to;
   - local groups and workspaces go wherever they are placed.
3. **Each subject has one home.** Anywhere else it appears is a reference:
   a lighter row that leads to the same subject and workspace, as today's
   pins (`.ref` ghosts) do. Expanded state and reveal belong to the home.
4. **Nesting to any depth comes from a generic parent relation in
   flotilla.** Any subject may name a parent, and Wheelhouse follows the
   links as deep as they go. **Addresses stay flat.** An address is an
   identity and a parent is a mutable field, so re-parenting never renames
   anything. One relation kind holds child, parent and home for every
   subject (flotilla#4706).
   - The forge's own parents and a convoy's "produces" are published as
     derived relations beside the ones people write.
   - **Projects nest only through `project.yaml` for now** and are fixed in
     the tree. Their order in a list is a personal view setting.
5. **What writes through to flotilla:**
   - **To flotilla,** so every machine and session sees it: re-parenting or
     grouping flotilla subjects (projects excepted), and creating a labelled
     part.
   - **Kept in Wheelhouse:** local groups and workspaces, and references to
     flotilla subjects.
   - **Personal:** view settings (group-by, sort, Show filters, collapse)
     and sibling order. Sibling order applies only when no sort is chosen.
6. **An opened subject that is hidden is revealed in place.** Only the
   subject and the line of parents up to it show, not their other hidden
   children. When the workspace closes, the tree goes back to the rules.
   Saved state never changes. Past filters, every open workspace reveals
   its line, not only the current one; through collapsed parents only the
   active one does (below). A subject with several parents reveals one line,
   through the first parent by address, as home does with no mark (7).
   - **A collapsed parent on the active workspace's line** (a group node
     included) draws expanded, showing only the next row on the line.
     Other open workspaces' lines stay folded away under it: collapsing is
     your choice to hide the level. Toggling it by hand behaves as it would
     without the reveal.
   - **A parent hidden by a filter** shows dimmed, with no marker: the core
     flags the row as revealed, and C only draws it.
7. **Flotilla marks which parent link is home.**
   - By default, for a change request, home is the convoy that produces
     it. Convoys that only work on it hold references.
   - **A person's move wins home.** It is written to flotilla like any
     re-parenting.
   - A change request moved away from its producing convoy still shows
     under that convoy as a reference, and the convoy's exit conditions are
     unchanged.
   - With no mark, Wheelhouse uses a stable order: the first parent by
     address.

### Drawing it

8. **The template is a list of rules matched per node.** Each rule matches
   a node by kind and facts and says:
   - how the node draws: its role (card, row, chip, group) and its fields;
   - how its children show by default: shown, collapsed or filtered, and
     their grouping and order.

   A node's children are always its real children. A `default` rule gives
   any node a plain row at its home, so no subject is ever left without a
   place.
9. **The core lays the tree out, and C only draws it.** The core walks the
   tree, applies the rules, your view settings and the reveal path. It sends
   a flat, ordered list of rows, each with:
   - a stable key, a role and a depth;
   - an indent, which the core compresses past a few levels with no cap on
     depth;
   - its fields.

   C draws rows by role, with no kind checks and no depth cap. The web
   sidebar consumes the same list.

### Your view of it

10. **Each level has a view menu:** Group by, Sort by and Show. The
    settings are personal, kept per parent, with the template as the
    default. There is no Reset: each setting's default is one of its items.
    - A level's orders are Sort by name, the default, and **My own order**.
      Dragging a row chooses My own order, and so does the menu, which
      starts from the order shown. Sort by name keeps the order a person
      made for My own order to return to.
    - The project's menu is a row's (sidebar-headers.md, A row's menu), then its
      orders.
      A workspace's layouts are in its tool strip, not in any row's menu.
11. **Group-by adds group nodes** such as "Active" or "Landed":
    - they can be collapsed, with the state kept per parent, field and
      value;
    - they start expanded unless a rule collapses some values by default;
    - they follow the field's own order, and empty groups don't show. The
      order is the column's `constraints.enum` list in flotilla's table
      description (flotilla#4753). Values nothing orders sort by label, and
      the template declares no value order;
    - each has a stable key.
12. **The global Show toggles go** (the I and F buttons in the Projects
    header). Show filters (issues) live in each level's menu. A
    level that hides things ends with a summary row, such as "3 issues",
    which expands in place.
    - The template's children entries say what each level hides: a
      named `hide` block, shown until the person hides it. The
      `sort` choices a level offers are on its `children` block (for the
      top level, on its `roots` blocks, together). A chosen sort orders
      every entry's run at that level. A saved sort the template no longer
      offers counts as no sort.
    - The count is of what is still hidden: a revealed row isn't counted.
    - Expanding it turns on that level's Show filter, the same personal
      setting as the menu's, kept per parent. What it hid is back in its
      place and the summary goes; the menu hides it again.
    - The count goes to the first filter, in declaration order, that hides
      the row. A level's chips end with a muted chip instead, such as
      "+1 issue"; a `hide` block's `one` names a count of one. A rule's
      `hidden=true` children and a collapsed level get no summary.
13. **A workspace whose subject has gone stays where it was** (#752).
    - The row stays at its last home, marked ended, until the workspace
      closes.
    - The subjects on an open workspace's line are kept with their last
      facts, so a home that has gone stays too, as an ended row.
    - If nothing kept the home, the row sits under the nearest ancestor
      that still exists or is kept.
    - A reference in one of your groups stays, marked gone, until you
      remove it.
    - The workspace of a crew that failed, that its fleet no longer lists
      and that holds nothing to open closes by itself (15).
14. **What expanded state is keyed by:**
    - a subject at its home: the subject;
    - a reference: its group plus the subject;
    - a group node: its parent, field and value;
    - the reveal path: kept nowhere, since it is temporary.

    This replaces `PlacementKey`, the path through the template's loops,
    which breaks whenever the template or nesting changes.

15. **Finished crews leave the list** (#1001). A crew is a convoy, and it
    has finished once its record says Landed or Abandoned, or has retired.
    - One with a workspace open moves into a group at the end of its
      project's list, "Ended, still open", with a count and Close all. It
      can be folded, which is remembered. With no workspace open it isn't
      shown. The convoy entry's `finished` names the group.
    - One that finishes while its workspace is shown keeps its place until
      another workspace is shown, so nothing moves under the person. A crew
      still running under a finished one takes its place in the list.
    - Its row ends with how it ended, Landed or Abandoned, in place of the
      ended mark. A retired record is in no listing, so its row is read once
      by its address. Where that says neither, the row says Ended, and its
      workspace that flotilla didn't say how. Where it couldn't be read, its
      workspace says that isn't known yet, and it is read once more when its
      fleet is back.
    - Its workspace closes 4 hours after it was last shown, or after the
      crew finished if that is later (`CLOSE_FINISHED_AFTER_MS`,
      `lifecycle.rs`). The time is kept in the workspace's record. It doesn't
      close while it is shown, or while something holds it (below).
    - A crew that failed can be run again while its fleet lists it, so it
      hasn't finished: it stays in the list. Its row says Failed, and why,
      in its fleet's words (#997). Once its fleet drops it, it has finished
      as Failed. What `+` started and failed before an agent was up stays in
      the list, in place, until the person acts
      ([The picker](new-picker/README.md#starting)). If another's workspace
      never held more than its own empty page, it closes at once rather than
      after 4 hours, with the same exceptions. One that had an agent, or that
      the person changed, waits.
    - Crews of one project with the same name, such as the attempts at a
      standing role, are told apart by the number of their launch:
      "governor #5973".
    - A workspace on a crew's path is **held** while something runs in a
      terminal the person opened in it, while it or its crew is pinned, while
      what the person started in it didn't start, or where it belongs to
      something under the crew that hasn't finished (wheelhouse#1017). A
      shell waiting at its prompt with nothing running under it holds
      nothing. Cleat tells that apart; where it can't, or is too old to say,
      the shell counts as running.
    - A held crew's row says so before anything is clicked, on lines under
      it: what holds it, and in which workspace ("htop is running in
      “coder”"). The lines stay until that is no longer true.
    - Close all closes every crew of the group whose row says nothing holds
      it, with all its workspaces, the one shown included. A crew with one
      held workspace is left whole. The button says how many it closes when
      that isn't all of them ("Close 2 of 3"), and isn't there when it would
      close none. One function in the core (`holds`, `sidebar/finished.rs`)
      decides the lines, the button, what it closes and the row's menu.
    - The row's menu has the ways out of each hold: go to the terminal, or
      close the workspace anyway, which asks first
      ([A row's menu](sidebar-headers.md#a-rows-menu)).
    - A crew whose own workspace isn't open, but one under it is, has a row
      only as that one's parent. The row is dimmed, as any such parent's is
      (6), and goes when that workspace closes.

### Later, not yet

- An ended subject's default workspace content becomes a history of what
  happened.
- A "Show archived/settled" filter in the level menu.

## Examples

### Today's sidebar, as rules

```kdl
roots {
  kind "project" order="display.label"
  kind "group" source="local"
}
rule "project" kind="project" {
  role "card"
  children {
    kind "convoy" collapsed=true order="display.label" finished="Ended, still open"
  }
}
rule "convoy" kind="convoy" {
  role "row"
  children {
    kind "cr"      role="chip" inline=true
    kind "issue"   role="chip" inline=true { hide "issues" one="issue"; }
    kind "session" hidden=true      // revealed when opened
    kind "convoy"  collapsed=true   // sub-convoys
  }
}
rule "session" kind="session" { role "row" }
rule "local group" kind="group" source="local" {
  role "card"
  children { any order="manual" }
}
rule "git" has="git.branch" { badge "git.branch"; badge "git.dirty" }
default { role "row" }
```

### Sub-convoys and labelled parts

These come from data alone, and the template above doesn't change:

```
convoy:big-task        parent project:flotilla
convoy:big-task-api    parent convoy:big-task   label "API"
convoy:big-task-ui     parent convoy:big-task   label "UI"
cr:flotilla!4700       parent convoy:big-task-api (home: produces)
```

```
flotilla
  big-task
    API   [!4700]
    UI
```

Dragging "UI" under "API" writes `parent = convoy:big-task-api` to
flotilla.

### Opening a hidden session

```
flotilla                        flotilla
  gov804-sdk         open →       gov804-sdk
  harness-upgrade-…                 coder ●      the opened session only
                                  harness-upgrade-…
```

### Your view settings

These are stored in the dashboard record, not in the template:

```kdl
view parent="project:flotilla" rule="convoy" {
  group "subject.state"
  sort "subject.updated" descending=true
}
view parent="convoy:big-task" { show "sessions" }
```

### What C receives

| key | role | depth | indent | label |
|---|---|---|---|---|
| `…/project:flotilla` | card | 0 | 0 | flotilla |
| `…/project:flotilla/group:subject.state=Active` | group | 1 | 1 | Active |
| `…/convoy:big-task` | row | 2 | 1 | big-task |
| `…/convoy:big-task-api` | row | 3 | 2 | API |

## What this supersedes

- **`docs/core/sidebar-design/placement-model.md`:** its open question of
  where unmatched entities surface. The answer is: at their home, through
  the default rule.
- **`sidebar-headers.md`:** fixed top-level sections. Its card, header and
  "one row, one workspace" rules still apply to the rows the rules produce.
- **`daily-driver.kdl`:** the `sessions`, `git` and `local` regions, the
  `show-issues` and `show-finished` display variables, and the
  `wheelhouse/activity` visibility policy.

## Work this needs

- **Flotilla:**
  - flotilla#4706: one relation kind for parent and home, with derived
    relations and a write path from Wheelhouse;
  - flotilla#4707: `web_url` on the issues table;
  - flotilla#4695: a convoy offers Attach only when it has a terminal.
- **Wheelhouse core:**
  - the rule engine and the flat row list;
  - reveal, summary rows and group nodes;
  - view settings in the dashboard record;
  - expanded state keyed as in decision 14.
- **Wheelhouse native:** draw rows by role from the list, with the role and
  depth logic in `uishell_sidebar.c` removed.
- **Related:** #460 (shared semantic sidebar model), #190 (Overview structure
  shared with the sidebar), #752 (when a convoy row goes away), #272
  (workspace membership).
