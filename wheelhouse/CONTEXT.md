# Wheelhouse

Wheelhouse is a native application shell for composing interactive workspaces from reusable controls, tabbed panels, and embedded views.
This glossary retains some `UIShell` names from the original source and design
work. The product and build target are Wheelhouse; current work order is in the
[roadmap](docs/roadmap.md).

## Language

**Core**:
`wheelhouse-core` and its C ABI (`wheelhouse-ffi`): the host-independent library that owns the **Dashboard**'s and each **Workspace**'s logical state, placement and evaluation, which every frontend (the native app, and later web and TUI) drives. It was Andamento, a separate repo with a Zellij frontend, until it joined this repo (#440, #426); older records use that name.
_Avoid_: Andamento (for current work), engine

**Panel**:
A tabbed container that hosts one or more **Views**.
_Avoid_: Sidebar, workspace, region

**Panel ID**:
A **Panel**'s stable identity within its arrangement: a **Workspace**'s, or the **Dashboard**'s sidebar. It is unique only within that arrangement, so a **Panel** is addressed by its arrangement's owner and its Panel ID.
_Avoid_: Panel node, panel config

**Detached Card**:
An entity's card that outlives the hover that opened it: floating free of the sidebar where it was dragged, expanded under its row, or pinned into a pinned area. It is **Presentation State**, not a **Panel**.
_Avoid_: Floating Panel (there are none), popup

**View**:
A renderable content surface hosted by a **Panel** or future layout host.
_Avoid_: Widget, pane, control

**View Address**:
Which **View** this is, on this device: an owner (a **Workspace**, the **Dashboard**, a window, or a transient host), a key, and an instance (current, or the previous one a keep-previous rebind kept). A workspace View's key is its **Slot** key. **Presentation State** and view state are keyed by it.
_Avoid_: View ID, Slot (a Slot is logical and can show as two Views)

**Active Panel**:
The **Panel** that is the current keyboard-input target within a **Workspace** — input reaches its **Selected View**. Exactly one per panel tree. Orthogonal to which **View** any panel shows; "active" is about input, not presentation.
_Avoid_: Focused tab, selected panel, current pane

**Selected View**:
The single **View** a **Panel** currently shows (its front tab). Every **Panel** has exactly one, whether or not it is the **Active Panel**. Which View is selected is part of the **Workspace**'s arrangement, shared between frontends; being selected is not focus.
_Avoid_: Focused view, active tab, current tab

**Region**:
A layout host that may contain a **Panel**, a single **View**, a **Control Surface**, or nested layout.
_Avoid_: Panel, tab, content pane

**Frame-Bearing Region**:
A **Region** whose boundary participates in shell chrome frame resolution. Frame-bearing regions can contribute visible borders, shared seams, outer-edge policy, and selection-handle openings, but they do not draw their own borders directly.
_Avoid_: Bordered box, outlined panel, drawable rect

**Terminal View**:
A **View** that renders an interactive terminal session.
_Avoid_: Terminal panel, terminal workspace

**Terminal Provider**:
A **Content Provider** that resolves a terminal target into terminal input, output, and state.
_Avoid_: Terminal view, Ghostty integration

**Cleat Terminal Provider**:
A **Terminal Provider** implemented through cleat APIs or sessions.
_Avoid_: Bespoke PTY backend, direct Ghostty dependency

**Terminal Provider ABI**:
A C-callable interface used by UIShell to create, drive, and render terminal sessions.
_Avoid_: Cleat CLI, daemon protocol

**Terminal Snapshot**:
A coherent pull-based view of terminal cells, cursor state, and damage visible to UIShell.
_Avoid_: Callback event, tty transcript

**Terminal Input Event**:
A structured keyboard, mouse, focus, paste, or resize event sent from UIShell to a **Terminal Provider**.
_Avoid_: Shell command, raw byte stream

**Terminal Render Feed**:
A provider-supplied terminal update stream shaped for graphical rendering rather than only tty byte output.
_Avoid_: TTY stream, terminal process

**Terminal Cell Feed**:
A **Terminal Render Feed** made from grid cells, attributes, cursor state, scrollback, and terminal image state.
_Avoid_: Texture feed, foreign renderer

**Terminal Glyph Rendering**:
The conversion of terminal cells, graphemes, style attributes, and cursor state into drawn glyphs, including fallback fonts, emoji, box drawing, Powerline/private-use symbols, wide cells, grapheme clusters, and terminal-specific sprite-like graphics.
_Avoid_: Font stuff, terminal provider

**Terminal Glyph Renderer**:
The subsystem that performs **Terminal Glyph Rendering**. It may be UIShell-owned, provider-assisted, or backed by a separate Ghostty-derived wrapper.
_Avoid_: Cleat provider, VT engine

**Terminal Sprite**:
A grid-fitted terminal glyph or decoration better rendered procedurally or from an atlas than through ordinary font fallback, such as box drawing, block elements, braille, Powerline separators, rounded corners, diagonals, underlines, and cursor shapes.
_Avoid_: UI icon, image placement, emoji

**Terminal Sprite Atlas**:
A renderer-owned atlas of rasterized **Terminal Sprites** keyed by codepoint, cell metrics, style, and presentation, drawn as textured quads by the **Terminal Glyph Renderer**.
_Avoid_: Kitty image atlas, font fallback cache, Cleat texture

**Shell Chrome**:
The shell-owned visual furniture around view content — title bar, tab strips, panel dividers, status bar, scrollbars. Its visibility, style, and density are configurable properties, not fixed features.
_Avoid_: Theme (the visual parameter set), layout, view content

**Look**:
A named set of defaults for the settings that shape the window: panel gaps, corners and lines, the tab style, row and section padding. **Cards** has rounded panels on a ground of their own; **Classic** has flush panels with lines between them. It goes with any **Theme**, and a person's own value for a setting wins over the Look's.
_Avoid_: Theme (colours), Profile, skin

**Selection Handle**:
A shell chrome element that represents the currently selected content through a selection relationship or binding. It may visually attach to the region that content occupies when the geometry supports it, but it is not a general mechanism for merging arbitrary regions; examples include the selected tab for a **Selected View** and the **Workspace Inventory Entry** for the **Visible Workspace**.
_Avoid_: Notch, selected item, active tab

**Frame Integration**:
A shell chrome effect where a **Selection Handle** and the frame-bearing region selected by its binding share or elide frame edges so they read as one connected shape. Frame integration requires compatible geometry; a binding can exist without it. When themes differ across the binding, the selected handle normally reads as part of the selected region; unselected handles remain theme/preference-defined.
_Avoid_: Notch, merge, border hack

**Control Surface**:
A non-tabbed interactive surface that summarizes, selects, or creates **Workspaces**.
_Avoid_: Sidebar, panel, tab

**Control Region**:
The **Region** in a **Controlled Split** that contains the **Control Surface** owning workspace selection. It may contain additional controls or views, but its selection relationship targets the sibling **Workspace Region**.
_Avoid_: Sidebar, control side, left pane

**Workspace**:
A remembered working area that can reconnect controls, panels, and embedded views to live local or remote resources.
_Avoid_: Tab, project, session

**Workspace Subject**:
The domain entity a **Workspace** represents, such as a project or convoy. A **View** requiring a **Workspace Subject** uses that entity as the context for its content.
_Avoid_: Workspace ID, target reference, selected view

**Picker**:
What `+` opens: a subjectless **Workspace** whose one **View** chooses what to start in it: a terminal, an empty workspace, or one of the workflows flotilla offers, as a convoy. A local kind is made in the picker's own **Workspace**; with a workflow it becomes the convoy's from Start, and once flotilla takes the start its choices are remembered for that project and workflow, and the workflow for where `+` was pressed; a start flotilla refuses hands the picker back with the reason. Left without starting anything, it closes.
_Avoid_: New workspace dialog, launcher

**Runtime Instance**:
A live attachment between a **View** or **Control Surface** and an external or in-process resource.
_Avoid_: Workspace, config, layout

**Target Reference**:
A durable reference that a provider can resolve into content or layout for a **Workspace** or **View**.
_Avoid_: Runtime instance, process handle, provider state

**Instance Namespace**:
The identity scope for resource IDs and provider state owned by one **Runtime Instance**.
_Avoid_: Global namespace, workspace namespace

**Content Provider**:
An external or in-process service that resolves a **Target Reference** into content, layout, or live resources.
_Avoid_: Workspace, runtime instance

**Suggested Layout**:
The baseline for a target: the **Slots** its provider publishes, arranged by the **Workspace Layout** in use. A provider may also hint at an arrangement, used when no Workspace Layout matches. The Suggested Layout is what the provider offers; the Workspace Layout is how the user sees it arranged.
_Avoid_: Workspace, user layout

**Workspace Overlay**:
The user's saved changes to a **Workspace** relative to a **Suggested Layout**.
_Avoid_: Suggested layout, runtime instance

**Latent Workspace**:
A provider-known workspace candidate that has not yet been materialized as a saved **Workspace**.
_Avoid_: Workspace, runtime instance

**Materialized Workspace**:
A saved **Workspace** with live **Runtime Instances** attached. A saved Workspace can exist without being materialized, for example straight after a restart.
_Avoid_: Visible workspace, selected workspace

**Visible Workspace**:
The **Workspace** holding a **Controlled Split**'s **Workspace Mount** and content input focus. Other children may be on screen as **Workspace Previews** without being visible in this sense.
_Avoid_: Materialized workspace, saved workspace, workspace preview

**Workspace Preview**:
A presentation of a **Workspace Inventory** entry other than the **Visible Workspace**: a **Materialized Workspace** shown through a **View Surface** (rebuilt at whatever frequency the budget allows, or retained from its last build), or a **Latent Workspace** shown as **Entry Content**. A preview's interior receives no input; interacting with a preview selects or zooms it.
_Avoid_: Thumbnail, screenshot, separate build mode

**Mounted Workspace**:
A **Workspace** currently attached to a region for UI and rendering.
_Avoid_: Materialized workspace, saved workspace

**Workspace Mount**:
The attachment between a **Workspace** and the **Region** where it builds UI and renders.
_Avoid_: Runtime instance, saved workspace

**Workspace Region**:
The **Region** in a **Controlled Split** where the **Visible Workspace** is mounted. It may be frame-bearing at the split boundary and may contain ordinary workspace layout inside it.
_Avoid_: Main pane, content side, non-control side

**Workspace Selection Binding**:
An association where a **Control Surface** selects which **Workspace** is mounted in a **Workspace Region**.
_Avoid_: Sidebar split, tab selection, layout link

**Workspace Address**:
The path through nested **Controlled Splits** to a **Workspace**.
_Avoid_: Workspace name, global ID

**Workspace ID**:
A stable identifier for a **Workspace**, assigned once when the Workspace is first saved and unique across Dashboards and devices. Its **Workspace Subject** is an attribute, not its identity. A Dashboard has at most one Workspace per subject at a time, but a subject can have successive Workspaces over time, such as one closed and later recreated. A **Kept Workspace** keeps its ID.
_Avoid_: Workspace address, layout position, display name

**Window ID**:
A window's stable identity in its **Dashboard**'s **Presentation State**.
_Avoid_: Window config, wheelhouse_records

**Kept Workspace**:
A **Workspace** the user closed but chose to keep. It keeps its **Workspace ID** and **Workspace Overlay**, and activating its subject again reopens it rather than creating a new Workspace.
_Avoid_: Detached workspace, archived workspace

**Workspace Variable**:
A named, typed value the **Views** of a **Workspace** share. One View sets it when a person chooses something there; others show it or are narrowed by it. Its name and what sets it are saved with the workspace; what it holds is **Presentation State**.
_Avoid_: selection, binding, filter

**Workspace Home**:
Where a local (subjectless) **Workspace** lives in the sidebar: a local group, or a project, which wins over the group. A Workspace whose group is gone lives in the default group. A **Workspace** with a **Workspace Subject** lives where its subject is placed, and has no home.
_Avoid_: lives_in, lives_with, parent group

**Workspace Focus**:
The focused panel, view, or control a **Workspace** remembers in a given window. It is **Presentation State**: each window and frontend keeps its own.
_Avoid_: Window focus, global focus

**Command Context**:
The mounted workspace, focused surface, and runtime references used when executing a command.
_Avoid_: Command registry, workspace state

**Input Route**:
The resolved destination for an input event before default focus navigation, view handling, or global command handling consumes it.
_Avoid_: Focus, command binding, raw event

**Input Owner**:
The active view, control, or shell layer that has claimed a class of input for the current interaction.
_Avoid_: Focused widget, selected panel

**Input Ownership**:
The policy that decides which **Input Owner** receives keyboard, text, mouse, scroll, paste, or shortcut input.
_Avoid_: Terminal key hack, focus traversal

**Workspace Extraction**:
An explicit operation that turns part of a **Workspace** into a separate **Workspace**.
_Avoid_: Tab move, panel split

**Workspace Adoption**:
An explicit operation that brings a separate **Workspace** into another **Workspace**.
_Avoid_: Tab move, panel split

**Workspace Template**:
A reusable starting point for creating a **Workspace**.
_Avoid_: Suggested layout, latent workspace

**Workspace Inventory**:
The collection of saved workspaces, latent workspaces, and templates shown by a **Control Surface**.
_Avoid_: Tab list, panel list

**Workspace Inventory Entry**:
An item presented by a **Control Surface** that represents a **Workspace**, **Latent Workspace**, or **Workspace Template**. Activating an entry may make a **Workspace** visible directly, or first turn a latent/template candidate into a **Workspace**.
_Avoid_: Tab, selected item, sidebar item

**Materialized Workspace Inventory**:
The first workspace inventory containing only materialized workspaces and workspace creation.
_Avoid_: Provider inventory, template gallery

**Controlled Split**:
A two-sided layout relationship with a **Control Region**, a **Workspace Region**, and a **Workspace Selection Binding** between them. It is the current concrete arrangement for workspace selection, not the only possible future arrangement.
_Avoid_: Sidebar split, panel split

**Entry Metadata**:
The key/value facts attached to a **Workspace Inventory** entry (e.g. repo, branch, project, agent status), supplied by enrichers and orchestrators, that drive grouping and presentation.
_Avoid_: Config, layout, tags (the theme-matching mechanism)

**Presentation**:
Plain data describing how to show a set of items: an **Item Source**, a **Structure**, a **Layout** and the **Item Views** to use. A Presentation can be nested inside another one's **Item View**. Flotilla can serve one, Wheelhouse can store one, and an agent can share one. The sidebar, each overview surface and each table are Presentations (#954, #957).
_Avoid_: View Spec (a **View**'s definition), Presentation State (per-device state around it)

**Named Presentation**:
A stored **Presentation** with a name, such as "Overview" or "Convoys by host": its **Item Source**, its **Structure** (including the kind filter) and a **Profile** for each level. The UI's top-level switcher picks one and labels it "Presentation" ("Perspective" if space is short). The name fades when inherited and gains `*` when edited (#954, #967).
_Avoid_: View (a **View** is a content surface), profile (a Profile never changes which items are shown)

**Item Source**:
Where a **Presentation**'s items come from, such as workspace subjects, a Flotilla described table, or an agent's endpoint. Items have stable IDs and arrive as a snapshot followed by deltas. A source also supplies the **Relations** between items. Workspace subjects are a local one (`subject_source` in the Core, #975): every entity record in the Core's store, each item's ID a hash of its provider, kind and ID, its kind the one its address's last segment names; a narrowed source is a predicate and a subscription over that store, and its verbs are the existing workspace intents.
_Avoid_: Provider (that is a **Content Provider**), feed

**Relation**:
A link between items that an **Item Source** supplies, such as a parent reference, a foreign key or a reference column. A **Structure** may nest items by a Relation.
_Avoid_: Hierarchy (a Structure's choice, not a fact of the source)

**Structure**:
The stage that applies filter, grouping and sort to an **Item Source**'s items and produces a tree of **Groups** and items. Hierarchy is one grouping choice made over **Relations** ("nest by parent", like "by status"). A Structure is shared across complementary frontends (text and GUI) so that they group the same things the same way. The serialization and delivery mechanism are not part of the concept. It was called the Grouping Projection, and the overview's "logical layout".
_Avoid_: Grouping Projection, logical layout, render template, sidebar config

**Group**:
A node a **Structure** makes for a grouping, such as a project, a convoy or a status. A Group is itself an item: it has a heading, summaries of its hidden items, and actions of its own.
_Avoid_: Section (a sidebar arrangement)

**Layout**:
The stage that places a **Structure**'s tree in space, given the viewport. The sidebar tree, overview rows, grid and globe, tables and scatter plots are all Layouts. Transitions and the camera are not part of it. It was the overview's "scene layout".
_Avoid_: Scene layout, view mode; layout for a **Workspace**'s panel tree (see Flagged Ambiguities)

**Item View**:
How one item is drawn at a given size. Item Views are registered per item kind, for example `chip`, `row`, `card`, `tile` and `live-preview`, and each declares a minimum and a preferred size. A **Layout** gives each item a size, and the richest view that fits is drawn, falling back to smaller ones. A **Presentation** may pin or rank the views for a kind. A nested **Presentation** is itself an Item View: its source is the item's children, and it is built only once the item is big enough on screen.
_Avoid_: Tier, profile (for the choice of view), render template

**Profile**:
A named, partial bundle of settings for how things look, never for what is shown. An item-kind Profile holds an **Item View**'s features (a card profile). A level Profile holds a level's **Layout**, channel bindings, pinned or ranked Item Views, and the item-kind Profiles its members use. Profiles layer field by field, from built-in to source, shared, a program's for its own subject, the person's for the kind, area and instance. Choosing a Profile is itself a setting, and local edits are marked `*`. A custom Profile is based on a shared role (Compact, Standard, Detailed, Preview), which it falls back to where a kind lacks it (#965, #967).
_Avoid_: Preset, mode, View; profile for a whole **Named Presentation**

**Card**:
What is shown of one subject: a header no **Profile** changes, then the **Parts** its Profile chooses. The Core resolves it and a client draws it ([docs/design/cards.md](docs/design/cards.md)).
_Avoid_: Panel, tile, detail

**Part**:
One thing a **Card** shows, such as its agents, its checks or a level out of a total, with its values, the room it needs and what it does with less.
_Avoid_: Widget, section, field, feature

**Item Action**:
An action on an item. It comes from the item itself (open, open in split, its link, remove) or from its **Item Source**'s verbs, in the source's words, and has a role: primary (click or Enter), secondary (`⋯` or right-click) or inline (pills and buttons). An **Item View** chooses where to show them; it never defines its own. Every item's primary action is Open, into its **Best Workspace**; "open as its own workspace" and "open in split" are secondary. A source's verb that opens the item is that Open, not a second action. `item_actions` in the Core (#974).
_Avoid_: Row action, intent (for the concept)

**Best Workspace**:
Where opening an item goes. Walking up the item's facet address from the item itself, the first **Workspace** that can focus it: one whose **Workspace Subject** is the item, or whose subject is a level above it and that holds the item's pane or terminal. The walk stops before a level that only aggregates (convoy, project, host); with none found, the item's own workspace opens, as its provider describes it (#966, #967, #974).
_Avoid_: Nearest workspace, parent workspace

**Presentation Action**:
An edit to a **Presentation**'s data: switching **Layout**, grouping, sort, filter or search. The overview's pill bar, the palette, key bindings and agents all make the same edits.
_Avoid_: View mode toggle

**Entry Content**:
What a projected inventory node resolves to for display — text, badges, images, previews. Each frontend chooses its own best presentation of the same content, through the **Item Views** it registers.
_Avoid_: Render template (a per-frontend mechanism), theme

**View Surface**:
A texture-backed rendering of a view's content that the shell can place, transform, and post-process — source-agnostic: produced by an in-process render pass or imported from an external process. Views draw direct by default; a surface exists only when an effect, preview, zoom, or external source demands one, and every surface-based presentation degrades back to direct drawing.
_Avoid_: Texture (the raw resource), framebuffer, transport names (e.g. jackstay)

**Theme**:
The declarative visual parameter set the shell applies to what it draws — colors today, extending to metrics, density, assets, and post-effects on **View Surfaces**. Attached per **Workspace** ("mood per workspace") with a user-level default.
_Avoid_: Skin, metaphor view, layout

**Glass**:
The quality cap for floating surfaces (menus, hover cards, a **View**'s bars): `off < tint < blur < liquid`. The **Theme** sets the default and the user's `glass` setting replaces it either way; a software GL renderer, reduce transparency and increase contrast only lower it. A menu is opaque where the renderer cannot give it the blur it was to have. A blurred surface inside a **View Surface** blurs that surface's own content.
_Avoid_: Background blur, opaque backgrounds (the settings it replaced)

**Metaphor View**:
A **Presentation** whose **Layout** comes from a **Content Provider**, showing the shared model (sessions, **Entry Metadata**, the **Structure**) through an alternative representation such as a map, an RTS, a dashboard or an aquarium. The provider is typically an external process, for example Godot or a small custom engine. It can embed live **View Surfaces**, such as terminals, inside itself.
_Avoid_: Theme, skin, easter egg

**Chrome Host**:
A region that carries placeable shell controls rather than workspace content — the title bar today; the **Control Surface** (sidebar) and a status bar later. Distinct from a **Region**, which hosts content (**Panels**, **Views**). A host lays out an ordered sequence of **Niches**.
_Avoid_: Toolbar, bar, region

**Niche**:
A named, anchored slot within a **Chrome Host**. **Platform-reserved** niches (mac window decorations, owner-drawn window controls) are sized and presence-controlled by the window manager; the shell flows around them. **Shell-owned** niches hold **Chrome Elements**. A niche is an anchored flex container, so it can hold fixed-size controls and a growable element side by side.
_Avoid_: Slot, zone, region, toolbar

**Chrome Element**:
A placeable shell control — sidebar-collapse, new-workspace, overview toggle, the main menu, the workspace **Tab Strip**. Each declares a **Placement Chain** and whether it may fully hide. Not bound to one host.
_Avoid_: Button, widget, toolbar item

**Placement Chain**:
A **Chrome Element**'s ordered list of acceptable placements — niches that may span hosts — ending in a terminal option (hidden, or an overflow menu). The first entry is its default. **Placement Resolution** walks the chain when space is tight.
_Avoid_: Anchor, slot list, fallback list (informal)

**Placement Resolution**:
The per-host, measured process that decides where **Chrome Elements** actually land: reserve platform niches, sum the *actual* widths of assigned elements, and while they overflow, move the lowest-priority element to the next link in its **Placement Chain** — replacing hardcoded width breakpoints. A user/config placement override is the element's default placement (declared in code), so resolution is the same default-in-code / override-in-config model as code-declared settings. Physical space wins over a user override: if an element cannot fit even where pinned, resolution still relocates it (rather than clipping). Hosts resolve in a fixed order (title bar, then sidebar), so an element overflowing from one host joins the next host's pool before it resolves — which also guarantees termination.
_Avoid_: Breakpoint, responsive grid, docking (the content-layout system)

**Tab Strip**:
The docking system's row of tabs for a **Panel**. As a **Chrome Element** it can be placed in the title-bar **Chrome Host**: the topmost docking row is then promoted to *be* the chrome row (tab baseline on the title-bar border, browser-style), and the title bar's resolved end-zone widths are handed to the docking layout as **edge insets** on the top-tabbed strips that touch a window edge. The single-panel case is inset on both ends; a split top row insets only the edge-touching strips.
_Avoid_: Title bar tabs (the outcome, not the element), tab bar widget

**Local Endpoint**:
A logical local IPC address — scope, name and transport kind — that each platform renders directly: a Unix socket under the runtime directory, or a named pipe on Windows. Runtime-directory metadata may accompany it, but never determines the address. Accepting a connection reports the peer's identity. See ADR 0011.
A Tender **Binding** gives a service on another machine a Local Endpoint here (Flotilla's CONTEXT.md, flotilla-org/flotilla#3995). A service published through Tender sees the Tender that connects as its peer, not the remote client.
_Avoid_: Socket path (one platform's rendering), pipe name, marker file

**Dashboard**:
A user's choice of which **Content Providers** to subscribe to, together with the **Structure**, section, order and display choices that turn their entries into a **Workspace Inventory**. Likely to be called a *flotilla dashboard*, even while the **Core** defines it. It can be shared across devices and frontends, for example through cloud storage. Each Wheelhouse process opens one, as a directory of the core's records (`--dashboard`) and its list of provider subscriptions, each with a subscription ID that is the provider of every entity it publishes. Wheelhouse reads a Flotilla subscription through a **Content Provider** over a flotillad's described tables: its own on this machine, or another host's through the Tender Binding of its publication, whose state the subscription shows while it isn't following.
_Avoid_: Project, RAD project, sidebar config

**You**:
A person's settings and shortcuts, the same on every device: only what they changed from the defaults, as one KDL record the core reads and writes and the host stores. A device can differ in any of them, and those only ever a device's (fonts, permissions) are never part of it. See `docs/design/settings.md`.
_Avoid_: User file (this device's settings), preferences, profile

**Presentation State**:
State that belongs to one frontend on one device: absolute geometry (window size and position, pixel sizes), **Detached Cards**, the **Visible Workspace** and **Workspace Focus** of each window, section collapse, fonts, and the settings that differ on this device. It also holds a **Presentation**'s view state: selection, focus and the camera. It is keyed by stable IDs from the **Dashboard** and **Workspaces**, and is never shared between frontends. A workspace's panel tree, including relative split weights, is not Presentation State: it is part of the **Workspace**, and each frontend adapts it to its own space.
_Avoid_: Workspace, layout (ambiguous), project

**View Spec**:
The logical definition of a **View**: the content it shows and, optionally, a preferred presentation. The content is either a provider **Facet**, meaning an entity such as an agent, convoy or artifact together with which Facet of it to show, or a local recipe such as a command and working directory, a file, a URL or a Jackstay launcher. Each frontend picks a renderer it supports for the content.
_Avoid_: View kind, view settings, tab

**Facet**:
One way an entity can be shown, named by the entity's provider: an agent's terminal, conversation (watch-only or two-way) or page, or a change request's review or checks. A **View Spec** names the entity and a Facet; switching Facet changes what the **Slot** shows without changing its address.
_Avoid_: Form (A2UI forms are surfaces inside a conversation), aspect, mode, face

**Renderer**:
A frontend's way of drawing one or more kinds of **View Spec** content, such as Wheelhouse's terminal view or a Cleat pane in the TUI. Each frontend has one list of its Renderers; control views such as sidebar sections are Renderers too.
_Avoid_: View kind, view rule, widget

**Handler**:
A frontend's rule for showing a kind of **View Spec** content: which **Renderer** shows it and, when another program produces it, how to launch that program and connect to what it publishes. A web page's Handler launches Luchs and connects to its Jackstay endpoint. Each frontend has its own Handlers, as it has its own Renderers.
_Avoid_: Plugin, opener, launcher (a Jackstay "launcher" in a **View Spec** is the setting that names an endpoint)

**Presented Page**:
A web page a person views, such as a preview or a document. Any instance of it will do, so each frontend chooses how to show it: a Luchs view, an iframe, or a link to open.
_Avoid_: Browser view, embedded browser (an **Agent Browser** is a different thing)

**Agent Browser**:
A browser an agent drives. There is one instance, on a host the orchestrator chose, and people watch it as a Jackstay source; a person who controls it takes over from the agent.
_Avoid_: Presented Page, web view, headless browser

**Rich Text**:
The core's model of styled, flowing content, shown read-only for now: a keyed tree of **Containers** whose leaves are **Blocks**. Markdown, agent conversations and logs are sources of it. It records what content is; each frontend chooses how to present it and draws it with its own text engine.
_Avoid_: Document (the arrangement is a document), markdown view, prose

**Block**:
A leaf of **Rich Text**: text that Rich Text lays out itself (a paragraph, heading, code or log chunk), or an embed that a **View** presents by media type (a table, an image). It is the unit that is measured, virtualized and replaced when content streams in.
_Avoid_: Node, element, line

**Container**:
A keyed, non-leaf node of **Rich Text**, such as a Turn, a Section (a tool call or reasoning), a list or a quote. It is drawn as decoration over its **Blocks**, and collapsing it hides them.
_Avoid_: Group, wrapper, message (a Turn is one kind of Container)

**Container Style**:
A frontend's rule for presenting a kind of **Container** (with its role) inside **Rich Text**: its insets, maximum width, alignment and chrome, such as a chat bubble for a user Turn. A View picks a set of them (document, chat); Rich Text with none presents Containers plainly.
_Avoid_: Presenter, theme, skin

**Interrupt**:
Something a run needs from outside before it can continue, such as an approval or an answer. The run ends waiting for it, and a new run resumes from it.
_Avoid_: Pause, prompt, interrupted

**Agent View**:
A **View** of one agent session, the stable agent that outlives any one process. It shows one **Facet** of the agent at a time, switched in place, and its **View Dock** holds the agent's state and sources whichever Facet shows. Another Facet can also be opened as a **Slot** of its own.
_Avoid_: Chat view, agent tab, terminal (a terminal is one Facet)

**Producer**:
A program that serves an agent's conversation, state and input to watchers, for one harness or agent loop. An orchestrator may run it as the agent's channel, or a person may run it by hand; watchers never depend on which.
_Avoid_: Bridge, adapter (Flotilla's word for the per-harness definition), server

**Composer**:
Where a person writes input to an agent in an **Agent View**. It offers only the **Agent Commands** its **Producer** advertises and sends plain text, which the harness interprets.
_Avoid_: Input box, prompt field

**Agent Command**:
An entry in a **Producer**'s list of what the **Composer** may offer, such as a slash command, skill or subagent, with the text it inserts.
_Avoid_: Slash command (one kind), action (Wheelhouse's own actions stay off it)

**Checklist**:
The agent's own list of steps for a thread, with each step's status. A subagent's is its own thread's.
_Avoid_: Todo, plan (a plan is a proposed plan, which is content in the conversation)

**Agent Task**:
Work an agent started that runs apart from its turn: a subagent, a shell or a monitor. A finished one is kept with its final status.
_Avoid_: Job, process, background shell

**Embedded View**:
A **View** laid out inline inside another View's content, such as a table **Block** in **Rich Text** or a text View in a table cell. It resolves through the same **Handlers** by media type, and its state is part of its parent's, never a separate **Slot**.
_Avoid_: Child view, widget, inline pane

**View Dock**:
The panels a **View** shows inside its own content, beside it, holding other Views. Its Views are **Slots** of the host's **Workspace**, placed in the dock instead of the Workspace's panels: one dragged out to the Workspace keeps its **View Address** and state, and closing it there sends it back.
_Avoid_: Inner panel, side panel, sidebar (the sidebar is the **Dashboard**'s)

**Slot**:
A **View**'s place in a **Workspace**. It is identified by a slot key: the provider's key for a View from a **Suggested Layout**, or a short generated key, in a separate namespace, for a View the user adds. It carries the View's **View Spec** and the progress of resolving it.
_Avoid_: Tab, pane, panel

**Slot Host**:
The wrapper every **Slot**'s **View** is drawn in for the Slot's whole life. It draws the **Renderer** when the Slot is current and a placeholder for that kind of content otherwise, and keeps a live instance showing when its resolution is lost.
_Avoid_: Pending view, placeholder view

**Following View**:
A **View** whose **Slot** shows whatever another Slot of its **Workspace** has selected. Its content changes in place as the selection does, and it keeps its last item when the View it follows closes.
_Avoid_: Preview pane, detail pane, linked view

**Workspace Layout**:
A named, task-focused arrangement of a **Workspace**'s **Slots**, defined as a template keyed by subject kind and hints. A Workspace has one set of Slots; switching layouts rearranges them and never creates or destroys them. Slots a layout leaves out wait in the **Tool Strip**.
_Avoid_: Suggested Layout (the provider's baseline), arrangement, preset

**Tool Strip**:
The list at an edge of the **Workspace Region** of a **Workspace**'s agents, what it can show and where it goes, with its **Workspace Layout** at the foot. It is narrow (icons) or wide (names too), and lists the same things either way.
_Avoid_: Toolbar, workspace controls, tab strip

**Arrange Mode**:
A state of one window in which every **Panel** shows a temporary bar with its name and controls, and its **View** is drawn smaller below it without being resized. It is never saved.
_Avoid_: Edit mode, layout mode

**Detached Slot**:
A **Slot** whose content the user has overridden in a **Workspace Overlay**, so it no longer follows the provider's **Suggested Layout**. Reattaching drops the override. Being detached is independent of whether the Slot's content is currently resolved.
_Avoid_: Detached workspace, orphaned view

**Target Resolution**:
The cached result of resolving a **Target Reference** into a way of connecting, such as a Cleat session on a host, a Jackstay endpoint, or the page a web **View** had reached. It is always disposable: when it no longer works, the **Target Reference** is resolved again. A portable resolution (a remote session or endpoint) is kept with the **Workspace**; a machine-local one (a local socket or attach token) is kept per device.
_Avoid_: Runtime instance (the live attachment), binding, target reference

**Overlay Sync**:
An explicit operation that proposes a **Workspace Overlay**, or **Dashboard** changes, back to the source that owns the canonical version, such as flotilla. Without it, a user's overlay stays personal to them. Proposed, not built.
_Avoid_: Autosave, replication

**Automation Endpoint**:
The routes on a **Local Endpoint** that let local clients — agents, test harnesses, scripts — observe the shell's **Semantic Tree** and **Placement Tree** and invoke named commands. Observation and invocation are separately gated.
_Avoid_: Agent API (not agent-specific), control socket (collides with **Control Surface**)

**Semantic Tree**:
The logical description of the shell served to automation clients: **Workspaces**, their panel trees and **Views**, and later the **Dashboard**'s sections and rows. Each node has an **Automation ID**, kind and state, and no geometry. Any frontend could serve the same tree.
_Avoid_: UI dump, box tree, accessibility tree, visual tree

**Placement Tree**:
What the shell has drawn where, per window: placed regions, **Panels**, **Views**, **Detached Cards** and overlays, with their bounds. It shares **Automation IDs** with the **Semantic Tree**, and it is what interpreting a screenshot needs.
_Avoid_: Visual tree, layout dump, accessibility tree

**Accessibility Tree**:
The per-element tree published to the platform's assistive-technology APIs (UIA, AX, AT-SPI) for screen readers and other assistive tools. Finer-grained than the **Placement Tree**, and shares **Automation IDs** with it where nodes correspond.
_Avoid_: Semantic tree, a11y dump

**Foreign Subtree**:
An **Accessibility Tree** subtree supplied by something other than the toolkit's own boxes and grafted under a **View**'s node: a Jackstay plugin view, a web page, a porthole-exported window or app, or a recogniser's description of a terminal's regions. Its source answers actions on its nodes.
_Avoid_: Alien tree, embedded tree, iframe

**Automation ID**:
A locale-independent identifier for a **Semantic Tree** node, an **Accessibility Tree** node or a command. It is stable for as long as its node exists. A durable ID also survives relaunch; one for a window or overlay lasts only while the app runs. It is stored with its node, never recovered from a UI key, and never derived from display text.
_Avoid_: Label, display name, UI key

**Caller Context**:
Where an automation client is calling from: the **View**, **Workspace** and **Workspace Subject** that currently host the caller's terminal session. It is resolved at the time of each call, because a session can move or reattach.
_Avoid_: Self, current view, environment view ID

## Relationships

- A **Panel** hosts one or more **Views**.
- A **Terminal View** is a kind of **View**.
- A **Terminal Provider** supplies the live terminal state used by a **Terminal View**.
- A **Cleat Terminal Provider** is the intended first provider for local **Terminal Views**.
- A **Cleat Terminal Provider** exposes a **Terminal Provider ABI** to UIShell.
- A **Terminal Provider** may expose a **Terminal Render Feed** when graphical terminal state is available.
- A **Terminal Cell Feed** is the initial feed shape for **Terminal Views**.
- A **Terminal View** uses **Terminal Glyph Rendering** when drawing a **Terminal Cell Feed**.
- A **Terminal Render Feed** may eventually reduce or replace parts of UIShell-owned **Terminal Glyph Rendering** when a provider exposes a richer rendering shape.
- A **Terminal Glyph Renderer** is not necessarily part of a **Terminal Provider**.
- A **Terminal Glyph Renderer** may use a **Terminal Sprite Atlas** to draw **Terminal Sprites**.
- A **Terminal Snapshot** is pulled through the **Terminal Provider ABI**.
- UIShell sends **Terminal Input Events** through the **Terminal Provider ABI**.
- A **Workspace** contains one or more **Regions**.
- A **Region** may host a **Panel**, a single **View**, a **Control Surface**, or nested layout.
- A **Panel** body may be a **Frame-Bearing Region**; its **Tab Strip** is **Shell Chrome** that can contribute **Selection Handles** and tab-strip background, but does not itself own the content frame.
- A **Workspace Region** may be frame-bearing at the boundary where it participates in a **Controlled Split**; its internal regions may also be frame-bearing within the workspace.
- A **Controlled Split** contains exactly one **Control Surface** region and exactly one selected **Workspace** region.
- A **Controlled Split** owns the **Workspaces** selected by its **Control Surface**.
- Docking preserves a **View**'s owning **Controlled Split** level. A fleet-level
  control View cannot become content of a selected child **Workspace**; its
  visual position and tab presentation do not change its scope.
- A **Workspace Region** cannot contain the **Control Surface** that selects it.
- The workspace-selecting **View** may move while retaining its **Workspace Selection Binding**, but cannot close.
- A selected **Selection Handle** may create **Frame Integration** with the region selected by its binding; unselected handles may have their own boundaries or themed previews, but they do not open the selected region's frame.
- An entity, such as a **Workspace Subject**, is identified by its **Content Provider**, kind and ID. The provider is the **Dashboard**'s subscription, not what the producer claims; the identity a provider reports is checked against the subscription but is not part of the entity's key.
- A **Workspace ID** identifies a **Workspace** wherever it is shown; a **Workspace Address** only says where it is shown.
- A **Workspace Address** locates a **Workspace** by composing stable IDs through nested **Controlled Splits**.
- A **Control Surface** may select or create many **Workspaces** over time.
- A **Workspace** may have many **Runtime Instances** attached while it is active.
- A **Workspace** may have a **Target Reference** when its layout or content is resolved by a **Content Provider**.
- A **View** may have a **Target Reference** when only that view needs provider-specific content.
- A **Runtime Instance** owns one **Instance Namespace**.
- A **Runtime Instance** may move between **Workspaces** only through an explicit shell operation.
- A **Content Provider** may resolve a **Target Reference** into a **Suggested Layout**, a **View**, or a **Runtime Instance**.
- A **Workspace Overlay** modifies or filters a **Suggested Layout** without replacing the provider's baseline.
- A **Latent Workspace** may appear in a **Control Surface** before it is opened or saved as a **Workspace**.
- A **Materialized Workspace** may exist without being a **Visible Workspace**.
- A **Controlled Split** has exactly one **Visible Workspace** at a time; it may present any number of its other children as **Workspace Previews**.
- A **Controlled Split** may build any **Materialized** child, not only the **Visible Workspace**; a previewed child's content runs normally, differing only in presentation, input routing, and build frequency.
- A **Visible Workspace** is a **Mounted Workspace** in the controlled workspace region.
- The first implementation has one **Workspace Mount** per window.
- Nested **Controlled Splits** may introduce additional **Workspace Mounts** later.
- A **Workspace** remembers its own **Workspace Focus** in each window.
- A **Workspace** moves from **Latent Workspace** (no ID) to saved (it has a **Workspace ID**) to **Materialized Workspace** (live) and back; closing it either removes it or leaves a **Kept Workspace**.
- **Workspace Focus** is the **Active Panel**'s **Selected View** — the destination of keyboard input. A **Selected View** alone is not focus; only the **Active Panel**'s **Selected View** is focused.
- Commands execute against a **Command Context**.
- An **Input Route** may be influenced by **Workspace Focus**, but it is not the same thing as focus.
- An **Input Owner** may claim specific input classes without owning every event.
- **Input Ownership** resolves before default focus navigation consumes navigational keys.
- **Workspace Extraction** and **Workspace Adoption** are explicit workspace operations, not ordinary tab moves.
- A **Workspace Template** may create a new **Workspace**.
- A **Workspace Inventory** may include **Workspaces**, **Latent Workspaces**, and **Workspace Templates**.
- A **Materialized Workspace Inventory** includes only **Materialized Workspaces** and a way to create a new **Workspace**.
- A **Chrome Host** contains an ordered sequence of **Niches**; a **Region** contains content. They are different layout kinds.
- A **Niche** is platform-reserved (window-manager owned) or shell-owned; only shell-owned niches hold **Chrome Elements**.
- A **Chrome Element** declares a **Placement Chain** spanning niches across hosts; **Placement Resolution** decides its actual niche by measured overflow.
- A **Placement Chain** ends in a terminal option (hidden, or overflow menu); an element that may never fully hide (e.g. the main menu) terminates in a representation, not in hidden.
- A **Chrome Element**'s default placement is declared in code and overridden in config — the same provenance model as code-declared settings.
- The **Tab Strip** is a **Chrome Element**; placing it in the title-bar host promotes the topmost docking row to the chrome row and feeds the title bar's end-zone widths to the docking layout as edge insets.
- A **Dashboard** aggregates **Workspace Inventory Entries** from several **Content Providers**: local workspaces, one or more flotilla instances, and later other orchestrators.
- A **Workspace Overlay** records which version of its **Suggested Layout** it was made against, so it can be reapplied when the provider's baseline changes. If reapplying conflicts, the conflict is flagged, not dropped.
- A **Workspace Overlay** is a set of edits keyed by **Slot** and panel, together with the version of the **Suggested Layout** it was made against. Once the user makes a structural change (split, move, close, reorder), the Overlay owns the Workspace's arrangement; Slots the provider adds later are placed by a default rule. Split weights and the selected tab are per-key overrides that never take ownership.
- A **Dashboard** relates to its template the way a **Workspace Overlay** relates to a **Suggested Layout**.
- A **Workspace Overlay** keeps **Slot** edits once and arrangement edits per **Workspace Layout**, so rearranging one layout leaves the others alone.
- **Overlay Sync** moves user changes towards the canonical source; reapplying an overlay moves provider changes towards the user. Both are explicit.
- A Wheelhouse process opens one **Dashboard**. How its windows relate to that Dashboard is still open.
- A **Target Reference** may have a **Target Resolution**; a **Runtime Instance** is attached by using that resolution.
- A **Workspace** holds its content **Views** in **Slots**; control views such as sidebar sections belong to the **Dashboard**, not to a Slot.
- When a **Slot**'s **Target Resolution** changes, the View keeps its Slot and rebinds. Whether the previous **Runtime Instance** stays reachable is the Slot's policy.
- A frontend that cannot render a **View Spec**'s content shows a placeholder for it; it never drops the **Slot**.
- **Presentation State** refers to **Workspaces** and **Views** only by stable IDs; it never defines what they are.

## Example Dialogue

> **Dev:** "Should the file browser be a **Panel**?"
> **Domain expert:** "No. If it selects which **Workspace** is visible, it is a **Control Surface**. A **Panel** is specifically the tabbed thing that hosts **Views**."

## Flagged Ambiguities

- "Sidebar" describes an initial visual placement, but not the concept. Resolved: use **Control Surface** unless the physical side placement is the point.
- "Layout" was used for both the selected working area and the tree structure inside it. Resolved: use **Workspace** for the selected working area.
- "Workspace" was used for both saved shape and live processes. Resolved: a **Workspace** is the remembered working area; live resource attachments are **Runtime Instances**.
- "Target" may apply at different levels. Resolved: use workspace-level **Target References** for provider-resolved workspaces and view-level **Target References** for self-contained local content.
- "Provider layout" should not imply ownership of the user's arrangement. Resolved: provider output is a **Suggested Layout**; user changes are a **Workspace Overlay**.
- A selector is not a tab strip. Resolved: a **Control Surface** presents a **Workspace Inventory**.
- Workspace existence, materialization, visibility, and mounting are distinct. Resolved: a **Materialized Workspace** has live runtime instances; a **Mounted Workspace** has somewhere to build UI and render.
- The first cut should keep mounting simple without forbidding nesting. Resolved: start with one **Workspace Mount** per window, while allowing nested **Controlled Splits** later.
- Focus should survive workspace switching. Resolved: **Workspace Focus** belongs to each **Workspace**, per window; commands route through the mounted workspace.
- Commands should not be owned by individual workspaces. Resolved: command registration remains global or modular; command execution uses a **Command Context**.
- Input capture should not be terminal-specific. Resolved: use **Input Ownership** so terminal views, text editors, property editors, web views, and shell focus navigation can share one routing policy.
- Tab is both text/editor input and focus traversal depending on context. Resolved: route it through **Input Ownership** before default focus navigation.
- First-cut workspace selection should not depend on providers. Resolved: start with a **Materialized Workspace Inventory**.
- Terminal panes should not become layout primitives. Resolved: use **Terminal View** for terminal content and **Runtime Instance** for live PTY or VT state.
- Ghostty is not a shell-level concept. Resolved: terminal backends sit behind a **Terminal Provider** boundary.
- "Font stuff" mixes several problems. Resolved: use **Terminal Glyph Rendering** for drawing cells as glyphs, and **Terminal Render Feed** for provider-supplied render data.
- Terminal glyph fidelity is not the same problem as terminal session brokering. Resolved: keep **Terminal Glyph Renderer** separate from **Terminal Provider** unless a capability explicitly combines them.
- Terminal glyph fidelity is not ordinary UI text rendering. Resolved: keep the ordinary text rendering API for UI/code text, and use a terminal-shaped **Terminal Glyph Renderer** for **Terminal Cell Feeds**.
- UIShell should not grow a second production PTY backend. Resolved: use a **Cleat Terminal Provider** for local terminal sessions and evolve cleat's API as needed.
- The first UIShell terminal integration should not be shaped by cleat's CLI or daemon protocol. Resolved: define a **Terminal Provider ABI** first; IPC can implement the same model later.
- Cleat is closer to a terminal session broker than a simple terminal client. Resolved: UIShell may consume a **Terminal Render Feed**, not only a tty byte stream.
- The first terminal feed should not require renderer interop. Resolved: start with a **Terminal Cell Feed**, including Kitty-style image state where needed.
- Terminal providers may poll PTYs or transports on background threads. Resolved: UIShell consumes pull-based **Terminal Snapshots** with dirty or damage reporting.
- Terminal input is not keyboard-only. Resolved: send structured **Terminal Input Events** for keyboard, mouse, focus, paste, and resize, with raw byte writes available separately.
- Terminal protocol encoding belongs to the terminal side. Resolved: UIShell sends structured input; the **Terminal Provider** encodes mode-dependent key and mouse protocols.
- Embedded content resource IDs are not shared globally. Resolved: IDs such as terminal image IDs belong to an **Instance Namespace**.
- Moving live content should not be confused with reopening saved layout. Resolved: **Runtime Instances** may move explicitly; **Views** and **Regions** are saved shape.
- Terminal and web content should remain usable as tab children. Resolved: make them **Views**, not a separate pane container category.
- Workspace identity should not depend on layout position. Resolved: use stable **Workspace IDs** and treat **Workspace Addresses** as locators.
- Cross-workspace movement should not be a first-cut tab feature. Resolved: defer arbitrary tab moves between workspaces; preserve room for **Workspace Extraction** and **Workspace Adoption**.
- Sidebar organisation should not depend on an orchestrator being present. Resolved: the **Structure** evaluates locally over **Entry Metadata**; orchestrators (e.g. flotilla) are enrichers/providers, not a dependency. Whether an orchestrator eventually owns the projection is an open experiment.
- "Text vs GUI" frontends are not different data models. Resolved: complementary frontends share **Entry Metadata** and the **Structure**; presentation of **Entry Content** is per-frontend.
- "Very customizable look" mixes parameters with representations. Resolved: a **Theme** is declarative shell parameters; radical representations are **Metaphor Views** — content from providers, not theme files.
- Offscreen panel rendering and external content import are not two pipelines. Resolved: both produce **View Surfaces**; compositing, effects, previews, and zoom operate on surfaces without knowing the source.
- "Optional status bar" and similar knobs are not one-off toggles. Resolved: they are **Shell Chrome** properties carried by the existing config system.
- "Visible" and "on screen" diverge once previews exist. Resolved: the **Visible Workspace** is the child holding the **Workspace Mount** and content input focus; other children on screen are **Workspace Previews**.
- A preview is not a degraded build mode. Resolved: a previewed **Materialized Workspace** builds as an ordinary container child of the **Controlled Split** — everything in it runs; only build frequency, render scale, and input routing differ. A workspace carousel or zoom-out is this container presenting many children; showing exactly one is the degenerate case.
- "What goes in the title bar" is not a layout question. Resolved: it is a **Placement Resolution** problem over **Chrome Hosts** (title bar, sidebar, status bar) made of **Niches**; **Chrome Elements** declare a **Placement Chain** and resolve by measured overflow, defaulting in code and overriding in config. No element is hardcoded to the title bar.
- Tabs in the title bar is not a special tab mode. Resolved: it is the **Tab Strip** element placed in the title-bar host; the topmost docking row becomes the chrome row and the title bar's end-zone widths become **edge insets** to the docking layout. Tab overflow within the inset span stays clipped for now (a later overflow dropdown is separable). See ADR 0006.
- The project selector is not assumed useful in uishell. Resolved: a uishell user overwhelmingly has one context bringing all threads together; the project/owner selector is not a fixed title-bar fixture — it is a **Chrome Element** like any other, present only if placed.
- "Project" means two different things. The RAD project file holds all app state, while a flotilla project is a domain entity that the core picks up. Resolved for new work: the user-level aggregation is the **Dashboard**; per-device layout is **Presentation State**; "project" on its own refers only to the flotilla/domain entity.
- A **Workspace ID** was scoped to its owning **Controlled Split**. Resolved: it is unique across Dashboards and devices, and a **Workspace Address** remains only a locator. Entities from several **Content Providers** are told apart by the provider, not by the ID string.
- "Presentation" named five things in code (#955). Resolved (#957): **Presentation** means the plain data above. The others are renamed when their code is next touched:
  - the core's `presentation` module (the sidebar's placement tree) becomes `placement`;
  - `PresentationState` (whether a subject has a live workspace) becomes `Liveness`;
  - binnacle's `presentation()` (the layered Layout) becomes `effective_layout()`;
  - `Facet.presentation` (what a facet opens) becomes `opens`.

  **Presentation State** keeps its name, for per-device state.
