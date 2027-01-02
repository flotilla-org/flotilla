# The tool strip

Every workspace can have a **tool strip** beside it: one list of its agents,
what it can show and where it goes, with its layout at the foot. The core
decides the sections, the entries, their order, names, states and counts
(`tool_strip.rs`, `sidebar/strip.rs`), so that each frontend lists the same
things; a frontend draws them, narrow or wide.
[Subject workspaces](../../design/subject-workspaces.md#tool-strip) says how
Wheelhouse draws it and what its entries do. Designed in wheelhouse#122 and
wheelhouse#484.

## Declaring a strip

The sections and their titles are the templates', as what a sidebar's row shows
is. A kind's `workspace` block has a `strip`:

```kdl
workspace kind="convoy" {
  strip {
    section "Agents" {
      slots role="agent" entity-kind="session";
      for "session" kind="session" { match "subject.parent" of="convoy"; match "subject.state" value="Live"; };
    };
    section "Views" {
      document "tasks";
      slots role="files" icon="folder";
      slots rest=true;
    };
    section "Go to" {
      for "project" kind="project" in="subject.parent" of="convoy";
      for "cr" kind="cr" { match "subject.parent" of="convoy"; };
    };
  }
}
```

A section lists its items in order, and isn't there when it has no entries:

- **`slots`** lists the workspace's [slots](workspace-layouts.md), shown or not,
  that a matcher takes, as a panel's `accepts` does. Each slot goes to the
  first that names it, else to the first `rest=true`. `title` and `icon` are for
  a View of the subject's own, which would otherwise be called by its slot.
- **`for`** lists entities. It is a [placement loop](placement-model.md) that
  only selects and orders: `kind=`, `match`, `in=`/`of=`, `order` and
  `visibility`. The subject is bound by its kind's name, so it can follow the
  subject's own references or match what points back at it.
- **`document`** lists a state document of the agent in front, such as its
  tasks, whether or not it has one.
- **`places key="t:settings"`** lists the places inside the View in that slot,
  such as Settings' pages. A place's heading starts a section of that title,
  which lasts until the next heading; places before the first are under the
  section's own. While the View has said it has none, the View is listed here
  itself, as its slot. No `slots` item lists a slot that a `places` item names.

An entity is listed once: an agent with a slot is its slot's entry, and no
loop lists it again. The subject itself is never listed.

A `strip` at the top level is for every workspace whose kind declares none, and
for one with no subject. It also says, for every strip:

- `layout "Layout"`: the title of the layout's entry.
- `word "NeedsInput" text="Waiting" attention=true`: how a state or a kind
  reads, and whether it waits on the person. One with no word is read from its
  own: `checks_pending` is "Checks pending".

With no template at all, a strip lists the workspace's slots.

A strip is part of its kind's template, like its slots and layouts: the
highest-ranked layer whose declaration has children supplies all three.

## What an entry says

- **A place**: the name and icon its View gives it, and nothing more. The one
  showing has the mark that the View with the keys otherwise has, while its
  View is on screen.
- **An entity**, and an agent's slot: its label, and its state. That is what its
  template presents as `says` (a session's is what it is doing), else its
  `status`, else its kind. Having ended outranks both. Its icon is its
  template's too: the producer's `presentation.icon`, else the template's
  `icon-override`.
- **Another slot**: its item's title, else its slot's name or, for a View a
  person opened, its tab's. It says "Not shown" while it isn't in a tab.
- **A document**: its View's name, and how much is done: "2 of 4", with a count
  of what is left. Without any it is faint, and says which: "None yet"; "Not
  reported", for an agent in a terminal, which can't say; "No agent"; or "Not
  read yet".

What kinds of View are called, and their icons, is `data/views.kdl`. An icon is
a symbolic name or a glyph. A kind nobody has heard of still has a name, and
no icon: a frontend draws one plain mark for all of them.

The agent in front is the one with the keys or whose document has them, else
the first on screen, else the first.

## A View's places

A View of any kind can have places. Each has a stable key, a name, an icon and
a heading (either may be empty), and whether it is the one showing. The View
says them as it builds (`wh_view_places`), so the list may change while it is
open. Going to one is asked of the View by its key
(`uishell_view_place_go`, `wh_view_place_asked`).

A View that has a picker of its own among its places shows it exactly when the
strip isn't listing them: `wh_view_places` returns whether it is, and that is
the only rule. It is listing them when the window shows the workspace's strip
and that strip has a `places` item for the View's slot. So a View opened beside
something else has its picker, and the strip doesn't change as the keys move
between them.

## Host interface

`wheelhouse_strip_get(h, workspace, views, count)` takes the Views the host has
in tabs, each with its slot, kind, title, whether it is on screen and has the
keys, the documents its thread has been read to have, and its places. It returns sections
of entries, and the slots whose places it lists. It is borrowed until the next call, and allocates nothing while
nothing it is read from changes, so a host reads it every frame.

An entry has:

- `key`: which entry it is, whatever it says now.
- `name`, `says`, `icon`, `count`, and `why` where what it says needs
  explaining.
- `status`, its provider's own word, to colour it by.
- flags: waiting on the person, faint, and having the keys.
- `entity`, whose card and menu it has (`wheelhouse_card_acquire`).
- what choosing it does: show a slot, open an agent's document, go to a
  View's place, or take the entity's own primary action.

`shown` says whether the workspace shows its strip at all: always when its
kind declares one, otherwise only when a View isn't showing, there is a second
layout, or the current one has been rearranged or resized.

An ended subject whose workspace is still open keeps its strip, after a
restart too: its record keeps the facts the loops read.
