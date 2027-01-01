# Subject workspaces: vessels, convoys and projects

Status: design, grilled with Robert on 2026-10-21 and 2026-10-22 for #90 and
the mission #401. It builds on the View Spec and Slot decisions (#297), the
Workspace Overlay (#298), workspace controls (#122) and
[suggested-layouts.md](../core/sidebar-design/suggested-layouts.md)
in the core. The first stage is below; later stages are recorded so the first
doesn't block them.

A rough mockup of the tool strip and the layouts is in
[subject-workspaces-prototype.html](subject-workspaces-prototype.html).

## Where we are

Opening a project gives a scoped Flotilla TUI. Opening a vessel, or a convoy of
one vessel, attaches a terminal to its crew. Both depend on the subject's
`action.primary.recipe`: without it the subject isn't openable, and the
sidebar says "no opening recipe". Flotilla withdraws that recipe whenever it
re-checks whether a session can be attached, so vessels flip between openable
and not (drydock-vessel-agent-51 did this hundreds of times in one capture).

The core already reads Suggested Layouts and plans slots
(`suggested_layout.rs`, `slots.rs`), and Wheelhouse stores a slot per View.
Nothing publishes a layout of more than one slot yet (flotilla#3012).

## The model

### A subject's workspace always opens

Opening never depends on whether everything in the workspace can connect. The
layout always applies; parts that can't connect yet are shown as unavailable
and connect when they can. The opening recipe stops being a gate and becomes
one Slot's content.

### Slot Host

Every Slot's View is drawn inside a **Slot Host**, which stays for the Slot's
whole life:

- When the Slot is Current, the host draws the real Renderer with no chrome of
  its own.
- Otherwise it draws a placeholder for that kind of content. A Renderer may
  register a placeholder hook in `WH_RENDERERS`; the terminal's says, for
  example, "crew on feta: can't attach yet (checking the session)" or "session
  ended", with the actions that apply (retry, start a new crew). Kinds without
  a hook get the generic placeholder that exists today.
- An Unavailable Slot fills in on its own when its content resolves. Only a
  Failed Slot waits for the user, as #297 decided.
- Losing resolution while a live instance is showing doesn't tear it down. The
  live terminal stays, with a thin "disconnected" or "unverified" band from the
  host. Only a change of content triggers a rebind.
- Commands sent to a Slot that hasn't connected yet are held and replayed when
  it does, as the file view's `pending` view does today
  (`native/src/shell/shell_core.c`).

This is why the host wraps rather than replaces itself, as `pending` does: a
file loads once, but a Slot can lose its connection and regain it many times.
Views relative to a vessel or convoy (files, diffs) get the same behaviour by
supplying a placeholder that says something about their own content.

### One Cleat client per session

Wheelhouse is one Cleat client for a session, however many Views show it
(#417). With Direct Cleat Attach, a session has one **Attachment**: Wheelhouse's
subscription to it, one update stream, over a **Connection** to its daemon (the
local socket, or one ssh bridge per host, runtime root and daemon). Each View
showing the session opens its own Cleat view on that attachment, with its own
role, size and history position (Cleat's ADR 0009), and keeps its selection to
itself. The attachment closes at the end of the frame its last View lets go, and
the connection lingers about 30 seconds after its last attachment
(`native/src/uishell/uishell_cleat_attachments.c`).

The grid takes the size of the View last interacted with of those on screen
([remote-terminals.md](remote-terminals.md), "Size"): a role policy has the
last-touched View (focus moved into it, or typed or clicked in) drive and the
others watch, which letterbox or clip. When that View goes, the most recently
touched remaining View takes over. Which Views a user may make drive, and
defaults for crew vessels, belong in that policy.

Views in open but non-current workspaces keep their attachment; previews and the
overview redraw those Views and hold none of their own. The `flotilla attach`
recipe path, and Direct Cleat Attach turned off, keep one process per View.

### Layouts

A **Workspace Layout** is a named, task-focused arrangement of a Workspace's
Slots. A subject can have several, and the tool strip switches between them.

- A Workspace has **one set of Slots**; a layout only arranges them. Switching
  layouts moves the existing Views, so live terminals, scroll positions and
  Cleat attachments carry over.
- A layout may leave some Slots out. They aren't destroyed: they wait in the
  tool strip's views section and reappear when a layout includes them.
- The Workspace Overlay keeps Slot edits once and arrangement edits per layout:
  rearranging one layout leaves the others alone.
- Which layout a workspace starts with is picked by simple rules for now:
  subject kind first, then hints such as `layout.hint` on a convoy.

### Who defines what

- **Flotilla publishes what exists:** Slots and their content (agents and their
  terminals, vessels, files, promises, artifacts, linked issues and PRs), plus
  hints. Its internal presentation manager probably goes away, apart from
  exposing the PM connection's change stream.
- **The core holds the layouts** as templates, like the sidebar templates,
  keyed by subject kind and hint. A template arranges Slots by their kind and
  role ("agents as tabs on the left, files on the right"), and the selection
  rules live with the templates. Every frontend shares them, and changing a
  layout needs no Flotilla release.
- **The arrangement hint** in suggested-layouts.md becomes an optional fallback
  for when no template matches.
- **Wheelhouse** draws the Slots, their hosts and the tool strip.

### Membership changes

Ended and removed are different:

- **A new agent or vessel** gets a Slot placed by the current layout's rule,
  for example appended to the agents' tabs. It doesn't take focus; the strip
  marks it as new for a moment.
- **An ended agent stays a Slot.** Flotilla keeps listing it as ended, and its
  host shows the gone placeholder. It goes when the user closes it or when the
  convoy is cleaned up.
- **A removed Slot**, one Flotilla stops listing because the agent was
  reassigned or deleted, follows #298: untouched Slots go away; overridden ones
  are kept and flagged.
- A layout can hide ended agents ("live only") without removing them.

## What each workspace holds

These are starting layouts. Each subject can have more.

**Vessel.** The agent view on the left and the vessel's files on the right. The
agent view will become a richer view of its own that, most of the time, uses a
terminal; until it exists, the slot holds the crew's terminal. Several agents in
one vessel go in tabs, which people can drag apart. A shell in the vessel is
offered from the strip, not in the baseline.

**Convoy.** Convoys vary too much for one baseline, so they are where layouts
matter first. The starting layout puts a tab per vessel's agent on the left,
ordered by the convoy's plan, and an overview of the vessels (status, PRs,
progress) on the right, built from the shared table and markdown components.
Files stay per vessel; the strip offers them for the selected vessel. The
vessel workspaces remain, reached through the strip.

**Project.** The scoped Flotilla TUI as the main slot, with files and a terminal
in the project's local checkout beside it. The standing convoys' agents
(today, governors) go in tabs on the left once the agent view exists. Linked
items (the repo, open PRs and issues) open from the strip. The TUI later gives
way to native table views over binnacle; both are just Slots, so swapping them
changes nothing structural.

## Tool strip

The tool strip is one list, between the sidebar and the Workspace Region, of
what the workspace has and where it goes (#122, #484). In order:

1. **Agents**: each once, with its state.
2. **Views**: what the workspace can show, and what each says ("2 of 4"). One
   that could have something is there while it has nothing, faint, so that it
   doesn't move the others when it does.
3. **Go to**: the project, the convoy or its vessels, change requests, issues.
4. At the foot, **Layout**: the current one's name.

The core decides what is listed and what each entry says, from the templates
([tool-strip.md](../core/sidebar-design/tool-strip.md)). Here is how it is drawn
and what it does (`native/src/uishell/uishell_tool_strip.c`).

- **Narrow and wide are the same list.** Wide, an entry is its icon, its name
  and what it says, under its section's title. Narrow, it is its icon, with a
  dot for its state or a number; a rule stands for a section. Its name, its
  section and what it says are then in its tooltip, or on its card.
- **Width.** Dragging the strip's edge widens it, and dragged small enough it
  settles at narrow, as the sidebar's does; a double click gives it back to the
  theme. *Widen or Narrow Tool Strip* switches between narrow and the last
  width. Both are settings of this device (`tool_strip_wide` and
  `tool_strip_width`); until a person sets one, the theme's `strip-wide`
  says how it starts. It takes at most half of what it shares with the
  workspace, and is narrow where that is too little. The entry at the top stays
  there as the width changes.
- **It scrolls as one.** Only *Layout* stays in place.
- **Choosing an entry** does what it is: shows a View, selecting its tab or
  putting it where the layout would; opens an agent's Tasks or Checklist beside
  it; or takes an entity's primary action, which opens its workspace, its page
  or its card. *Layout* opens a menu of the layouts and *Reset*.
- **A View can be dragged** onto a panel, as its tab can.
- **A right click** is an entry's menu: a View's is its panel's, an
  entity's is its row's in the sidebar.
- **The keyboard.** *Go to Tool Strip* puts the keys on the View in front. Up
  and Down move, and show what pointing would; Return chooses, which gives the
  keys back to the workspace; Shift+F10 opens the menu; Escape leaves.
- **Colour** is the theme's, and is for what needs it: a state that waits on
  the person, an agent at work, a change request that can merge or is failing.
- **Whether it is there**: a workspace whose subject's kind declares a `strip`
  always has it; another only while it holds something not on screen. *Toggle
  Tool Strip* (`show_tool_strip`) hides it in every window.

Later: a View that opens another each time, such as another shell; and a
picture of a layout's shape.

## Switching workspaces

Switching straight from one workspace to another is disorienting, so a switch
gets a short transition (#450). It is a camera flight through the overview's
scene, which follows the sidebar's hierarchy:
[overview-scene.md](overview-scene.md) has the design.

Transitions are optional, and off under reduced motion.

## Cases to work out

Plenty of fiddly cases will turn up in use. Known so far:

- **A Luchs view navigated away from its linked item** (a PR page, say) stops
  being that item's view: it becomes unlinked, a Detached Slot, and the linked
  item's next click opens a fresh view rather than showing the one now
  elsewhere. The fresh view binds the item's Slot again; the unlinked one stays
  open as its own Detached Slot until closed.

## Developing against the dummy fleet

These views are hard to use before their affordances exist, and real convoys
rarely go through every motion. Build them against Flotilla's dummy fleet
(`flotilla-dummy-fleet`, `[dummy_fleet]` in `daemon.toml`), which already has
scripted crews, a dummy VCS and forge and a workflow catalog. It needs scenario
scripts for the convoy shapes and their motions: several vessels, a lead agent
using other vessels, agents ending, joining and being reassigned, and attach
capability coming and going, so the Slot Host's placeholders are exercised on
purpose. A Wheelhouse profile pointed at that daemon is the fixture for both
development and diagnostics.

## The wider model

Convoys are where most of this is heading, and they are barely developed yet:

- A convoy is a workflow between agents: uniquely named seats filling roles
  (experimenter-3 in the experimenter role). The workflow can be fixed,
  scripted or ad hoc.
- Roles have promises to keep ("a PR doing this slice", "a screenshot of the
  feature", "a live demo"). They can make new ones, transfer them and keep
  them.
- Agents exchange messages through inboxes, to any permitted agent, not only
  within a vessel or convoy. Some messages expect replies.
- Vessels are sandboxes or machines the agents work in. The agent loop runs in
  the vessel today, but needn't: an agent may later use one or more vessels,
  and allocate or destroy them.

Today is nearly always the degenerate case: one agent, in its vessel, keeping
one or a few promises. So the current vessel orientation is probably temporary,
and the design doesn't presuppose a workflow.

That splits what there is to show in two:

- **Agent-scoped:** promises, inbox and message history. These can appear
  anywhere the agent does.
- **Vessel-scoped:** files, changes, and the machine (size, provider, basic
  performance).

In the simple case the two combine into one coherent view; in general they
don't. That suggests a **composed agent view** whose subviews are embedded but
can still be dragged out, rather than relying only on RAD's tabs and panels.
It is for prototyping, not yet decided.

## Later stages

- **A waiting layout**, applied before the real layout is known, with a waiting
  indicator, that transitions smoothly into the real one once connected.
- **A gone layout** for a subject that has ended: "this is gone", and
  eventually its history and what it did.
- **Saving layout preferences**, possibly as named layouts, perhaps with some
  intelligence to infer what a layout means ("all my agents in a grid").
- **Rich project views**, web first through Luchs (prototypes in
  `~/dev/codebase-insights`), possibly native everywhere in the end: running
  convoys, mission dependency DAGs, queues of work to dispatch or grill, the
  repos' issues and PRs.
- **Other main workspaces**, not yet worked out:
  - *fleet*: all convoys, hosts and sandboxes, their health, spending, and
    preferences such as LLM and sandbox providers;
  - *welcome / overview*: onboarding a project, eventually agent-guided.

## Order

1. **Slot Host** with per-kind placeholders, and the vessel's opening action no
   longer gated on its recipe. This is also the fix for "no opening recipe".
2. **Dummy-fleet scenarios** for the convoy shapes above (Flotilla).
3. **Layout templates and selection rules** in the core, with Flotilla
   publishing content and hints (flotilla#3012 reworked).
4. **Tool strip, first cut** (#122 reworked), then layout switching.
5. **One Cleat client per session**, with remote Cleat (#104): shared
   attachments (#417).
6. **Switching transitions** (#450), on the overview's current layout, then
   through each workspace's real position once the overview follows the
   sidebar's hierarchy (#190).

The lifecycle cleanup in #391 (#229, #389, #390, #69) continues alongside; #69
overlaps the Slot Host's placeholders.
