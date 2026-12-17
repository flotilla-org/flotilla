# Panel and tab chrome: research beyond the first survey

Scope: four questions for the Wheelhouse panel/tab chrome redesign. The earlier survey (niri tabs, Zellij stacked panes, Dockview basics, VS Code `showTabs`, Unreal hidden tab well) is not repeated. Sources are primary where possible: official docs, release notes, HIG, and source code. Where a claim comes from memory or a secondary source, it is marked **(unverified)** or **(secondary)**.

Researched 2026-12-06.

---

## A. Where per-panel and per-view settings go so that tab entries don't shift

### Findings

**egui_tiles (the Rust/egui tiling crate Rerun uses) names three distinct slots around the tab strip.** The `Behavior` trait has:
- `tab_bar_left_ui`: "custom UI to the leftmost edge of each tab bar, pinned outside the scrollable tab strip";
- `tab_bar_trailing_ui`: UI "immediately after the last tab", which *scrolls with the tabs* (the "+" button position);
- `top_bar_right_ui`: UI at "the top right of each tab bar", laid out right-to-left.

It also has `tab_bar_height`, `is_tab_closable`, `on_tab_close` (return `false` to veto), and `tab_ui` for a full override. This is the closest analogue to an immediate-mode GPU app, and it separates the three positions cleanly: a fixed leading slot, a slot that follows the tabs, and a fixed trailing slot. Only the middle one moves when tabs change.
https://docs.rs/egui_tiles/latest/egui_tiles/trait.Behavior.html

**Dockview** has the same three slots under different names: `prefixHeaderActionsComponent`, `leftHeaderActionsComponent` and `rightHeaderActionsComponent`, each a `FunctionComponent<IDockviewHeaderActionsProps>`. The docs suggest using them for "per-group actions such as split, close, or a context menu". Instead of customising the header, you can set `panel.group.header.hidden = true`. A later PR made these slots re-render when a group moves into a floating or fixed container, so the actions belong to the group, not to the panel.
https://dockview.dev/typedocs/interfaces/dockview.IDockviewReactProps.html · https://dockview.dev/docs/core/groups/controls · https://github.com/mathuo/dockview/pull/1122

**VS Code editor groups.**
- Editor title actions sit at the trailing end of the tab strip, followed by a "More Actions" `...` overflow. "Lock Group" lives in that overflow, and its state persists across restarts (`workbench.editor.autoLockGroups`).
- Pinned tabs have their own sizing (`workbench.editor.pinnedTabSizing`: `normal` / `shrink` / `compact`, where compact shows only an icon or first letter). They can also go on a separate row ("Pinned Tabs On Separate Row").
- `workbench.editor.showTabs` takes `multiple` / `single` / `none` (1.84). With `none`, the group loses its strip entirely.
- 1.86 lets you "Relocate editor actions to the custom title bar" (`workbench.editor.editorActionsLocation`: `default` / `titleBar` / `hidden` **(values unverified)**). So the per-group action set is one movable unit, not something welded to the strip.
- Whole-layout configuration is a separate "Customize Layout" button, the rightmost control in the title bar.

https://code.visualstudio.com/docs/configure/custom-layout · https://code.visualstudio.com/updates/v1_84 · https://code.visualstudio.com/updates/v1_86

**JetBrains tool windows.**
- The header carries an Options button (view mode, position and related settings) and a Hide button. Right-clicking anywhere on the header opens the same options menu, so the context menu is never a separate, second menu.
- A window with several views can show them as tabs or as a dropdown selector. "Group Tabs" in the header context menu switches between the two. This is a per-window strip-versus-dropdown toggle.
- Header icons appear only on hover or focus by default. "Always show tool window header icons" (Advanced Settings) pins them.

https://www.jetbrains.com/help/idea/tool-windows.html

**Zed.**
- `tab_bar.show_tab_bar_buttons` hides the trailing buttons ("+" new-item menu, split, zoom). `show_nav_history_buttons` controls the leading back/forward pair.
- `tabs.show_close_button` takes `hover` (default) / `always` / `hidden`. `tabs.close_position` takes `left` / `right`.
- `tab_bar.show_pinned_tabs_in_separate_row` exists.
- Pane zoom is a tab-bar icon as well as a command.
- In the Agent panel, the "+" (new thread) sits at the toolbar's top-right. Zed chose a sidebar over tabs for parallel agent threads.

https://zed.dev/docs/configuring-zed · https://zed.dev/docs/ai/agent-panel · https://github.com/zed-industries/zed/discussions/42381

**Grafana panel chrome (`PanelChrome.tsx`).**
- The title is top-left. The menu is top-right, using the card pattern of "title on the left and the menu on the right".
- The menu button has class `show-on-hover` (`opacity: 0; visibility: hidden`) until the panel is hovered *or has focus-within*. `showMenuAlways` switches it to `always-show`.
- With `hoverHeader`, the whole header is rendered in a `HoverWidget` and takes 0 height. Status/error then floats top-left (`errorContainerFloating`, `zIndex: 1`).
- The loading bar is always mounted, with `pointerEvents: 'none'` "so let hover and clicks through to the header".
- `titleItems` and the status icons carry `dragClassCancel`, so they do not start a drag. The header itself is the drag handle (`cursor: move`).
- The 9.5 redesign blog states the goals: "Allocate distinct space to each element" and "Limit each element to a single mouse interaction". It also describes the old problem: on titleless panels, "the menu and drag area overlapped with the panel's visuals".

https://raw.githubusercontent.com/grafana/grafana/main/packages/grafana-ui/src/components/PanelChrome/PanelChrome.tsx · https://grafana.com/blog/2023/11/08/grafana-panel-titles-why-we-changed-from-center-to-left-aligned

**Kibana dashboard panels.**
- The panel menu and move handle are revealed on hover. Resize is the bottom-right corner.
- "Show title" can be turned off per panel; the description stays.
- "Maximize" opens the panel full screen. A dashboard shared while a panel is maximized opens that panel full screen, so maximize state is part of the URL.
- Collapsed sections don't load their content.

https://www.elastic.co/docs/explore-analyze/dashboards/arrange-panels

**Chrome Tab Search.** The Refresh 2023 UI moved it from the far right to the *left* end of the tab strip. A right-side option was tested later, and it can be unpinned from the tab strip context menu (secondary reports). The lesson is that a fixed-position "find among tabs" control at the strip's start never moves as tabs open and close.
https://windowsreport.com/chrome-to-allow-moving-search-tabs-button-to-right-side-like-side-panel/ (secondary)

### Conventions observed
1. **Three slots.** Leading (fixed, outside scroll), trailing-after-last-tab (moves), and far-trailing (fixed). Settings and layout actions live only in the fixed slots.
2. **One menu, several entry points.** An overflow `...` button and right-click on the header open the same menu (JetBrains, Grafana, VS Code).
3. **Hover/focus-within reveal with zero layout cost.** Grafana reveals with opacity/visibility and never with display or width, so nothing reflows. Keyboard focus reveals the menu as well.
4. **Strip-or-dropdown per container** (JetBrains "Group Tabs") and **strip-or-nothing** (`showTabs none`, Dockview `header.hidden`).
5. **The action set is relocatable** (VS Code editor actions to the title bar).

### Ideas for Wheelhouse
- Give each panel header three fixed regions: `leading` (identity / view switcher), `tabs` (scrolls, may be absent), and `trailing` (panel menu `⋯` plus at most 1–2 view-contributed actions). Only `tabs` changes width with tab count. Draw `trailing` at a fixed x and reserve its width even while it is hidden.
- Reveal trailing actions with Grafana's rule: opacity only, triggered by hover **or** keyboard/focus-graph focus within the panel. Allow a per-panel "always show" for touch and big-screen.
- Make right-click on any header pixel open the same panel menu as `⋯`. Fold the per-view settings into that menu as a section headed by the active view's name, not as a second menu.
- Use a per-panel presentation enum: `strip | dropdown | none` (cf. JetBrains Group Tabs, VS Code showTabs). In `none`, the `⋯` and identity still need a home (see C).
- Keep maximize and zoom state addressable (Kibana puts it in the share link). A maximized panel should be a layout state the app can restore and navigate to, not a transient visual flag.

---

## B. Tab looks as a theme choice

### Findings

**Chrome's tab shape (Refresh 2023), in `chrome/browser/ui/tabs/tab_style.cc`:**
- Top corner radius 10 DIP. Bottom corner radius 12 DIP, which is also the width of the bottom "extension", the concave flare where the selected tab merges into the toolbar.
- Tab overlap 18 DIP (= 2 × 12 − separator width − margins).
- Separator 2 × 16 DIP with 2 DIP left/right margins.
- Standard width 256 DIP (232 + 2 × 12). Minimum inactive width 32 DIP.

The style is an abstract `TabStyle` with `GetTopCornerRadius()` / `GetBottomCornerRadius()` and several path types (fill, border, highlight, clip). Fill paths extend halfway into the border "so there are no gaps". `TabStyle::Get()` chose between `ChromeRefresh2023TabStyle` and `GM2TabStyle` by feature flag. In short, the shape is a parameterised path generator selected at runtime, which is exactly a theme seam. Inactive tabs draw no shape at all, only separators; hover draws a filled shape.
https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/ui/tabs/tab_style.cc · https://chromium.googlesource.com/chromium/src/+/21c0bd9/chrome/browser/ui/tabs/tab_style.h

**Kitty** has the richest declarative set.
- `tab_bar_edge`: `top` / `bottom` (default) / `left` / `right`.
- `tab_bar_style`: `fade` (default) / `slant` / `separator` / `powerline` / `custom` / `hidden`.
- Style-specific parameters: `tab_fade` (list of alphas, default `0.25 0.5 0.75 1`, the per-cell fade into the background); `tab_separator` (default `" ┇"`); `tab_powerline_style` (`angled` / `slanted` / `round`).
- `tab_bar_align`: `start` / `center` / `end`. `tab_bar_min_tabs` defaults to 2, which is the "hide when single" threshold.
- `tab_bar_margin_width` / `tab_bar_margin_height` (two values: window edge to bar, then bar to content).
- `tab_title_template` / `active_tab_title_template` are format strings with fields such as `{bell_symbol}{activity_symbol}{title}{tab.last_focused_progress_percent}`.
- Active and inactive colours plus `*_font_style`; `tab_bar_background` and `tab_bar_margin_color`.
- `custom` loads a Python `draw_tab()` from `tab_bar.py`. The built-in styles are themselves `draw_tab_with_*` functions in `kitty/tab_bar.py`, so every built-in style is just a stock instance of the custom hook.

https://sw.kovidgoyal.net/kitty/conf/#tab-bar

**WezTerm.**
- Two renderers: `use_fancy_tab_bar` (native-looking, proportional font from `window_frame.font` / `font_size`, `active_titlebar_bg` / `inactive_titlebar_bg`) and retro (cell grid, `tab_max_width`, `colors.tab_bar.background`).
- Each state (`active_tab`, `inactive_tab`, `inactive_tab_hover`, `new_tab`, `new_tab_hover`) takes `bg_color`, `fg_color`, `intensity` (Half/Normal/Bold), `underline` (None/Single/Double), `italic` and `strikethrough`. `inactive_tab_edge` sets the fancy-mode divider colour.
- `hide_tab_bar_if_only_one_tab` and `tab_bar_at_bottom` control visibility and position.
- The `format-tab-title` event receives `(tab, tabs, panes, config, hover, max_width)` and returns a string or a list of `FormatItem`s. It is called twice per layout pass (first with `hover=false` and `max_width=tab_max_width`), must be synchronous, and falls back to the default on error.

https://wezterm.org/config/appearance.html · https://wezterm.org/config/lua/window-events/format-tab-title.html

**Ghostty.**
- `window-show-tab-bar`: `always` / `auto` (≥ 2 tabs, default) / `never` (tabs reachable only via the tab overview or keybinds). This is currently GTK only.
- On macOS, `macos-titlebar-style` (`native` / `transparent` / `tabs` / `hidden`) chooses whether tabs merge into the titlebar. `hidden` keeps native borders and rounded corners. With `tabs` or `transparent`, the window theme follows the terminal background's luminosity.

https://ghostty.org/docs/config/reference

**Hyprland groupbar.** This is a tab strip drawn by a compositor, and its parameter list is an unusually complete inventory of the knobs:
- size and position: `height` 14, `indicator_height` 3, `indicator_gap`, `stacked` (vertical list instead of a row), `render_titles` (false gives indicator-only tabs);
- type: `font_size` 8, `font_weight_active/inactive`, `text_offset`, `text_padding`;
- shape: `rounding` 1, `rounding_power` 2.0 (1.0 = triangular … 10.0 = squircle), `round_only_edges` (round only the outer ends of the joined run);
- fills: `gradients`, `gradient_rounding`, `gaps_in` / `gaps_out`, `keep_upper_gap`, `blur`;
- colours for active / inactive / locked_active / locked_inactive;
- behaviour: `scrolling` (wheel changes the active window).

https://wiki.hypr.land/0.54.0/Configuring/Variables/

**i3.**
- "The title bar is always visible in stacking and tabbed layouts, and this cannot be changed".
- `default_border normal|pixel|none` removes titles in *split* layouts.
- `hide_edge_borders smart|smart_no_gaps` hides borders only when a workspace has one window.
- `title_align` takes `left` / `center` / `right`.

https://i3wm.org/docs/userguide.html

**Safari** offers two tab layouts, `Separate` and `Compact`. Compact merges the address field into the active tab. It was introduced in macOS 12, removed in Tahoe 26.0, and restored in 26.4 under Settings > Tabs > Tabs Layout.
https://support.apple.com/guide/safari/ibrw1012/mac · https://9to5mac.com/2026/02/16/macos-tahoe-26-4-and-ipados-26-4-add-compact-tab-bar-in-safari/ (secondary)

**Vertical and side tabs.**
- Firefox 136 put vertical tabs in the sidebar. Firefox 140 added a draggable divider to resize the pinned-tabs section. Auto-collapse was removed because it "proved cumbersome"; expand-on-hover was planned.
- Edge vertical tabs offer "Hide title bar while in vertical tabs" (Edge 93+).
- Arc keeps tabs in the sidebar, and a Split View becomes its own sidebar entry: a saved layout is a first-class tab.
- VS Code's Activity Bar position can be `Default` / `Top` / `Bottom` / `Hidden`, with `workbench.activityBar.compact`.

https://www.mozilla.org/firefox/136.0/releasenotes · https://connect.mozilla.org/t5/discussions/sidebar-and-vertical-tabs-launch-in-release-136/m-p/93213 · https://www.ghacks.net/2021/08/06/microsoft-edge-93-hide-the-titlebar-in-vertical-tab-mode/ (secondary) · https://resources.arc.net/hc/en-us/articles/19335393146775-Split-View-View-Multiple-Tabs-at-Once · https://code.visualstudio.com/docs/configure/custom-layout

**Dockview themes.**
- Theming mostly uses CSS variables (for example `--dv-tabs-and-actions-container-height`, 35px in the docs, often overridden to 24px).
- Some properties live only on the theme object, for example `gap` (spacing between groups). "Spaced" variants such as `themeAbyssSpaced` exist next to `themeAbyss` and `themeDracula`, so gap and spacing are part of the theme, not of layout.

https://dockview.dev/docs/core/theming · https://dockview.dev/typedocs/interfaces/dockview-core.DockviewTheme.html

### Common parameter set across tools
- **Placement:** edge (top/bottom/left/right), alignment (start/center/end), or merged into the title bar (Ghostty `tabs`, Safari Compact).
- **Visibility threshold:** min tabs (kitty `tab_bar_min_tabs`, WezTerm hide-if-one, Ghostty `auto`).
- **Shape:** top radius, bottom/inverse radius plus extension width (Chrome), rounding power (Hyprland), overlap, separator glyph or size, powerline/slant edge.
- **Fill per state:** active / inactive / hover / new-tab / locked × bg, fg, weight, italic, underline; fade ramp (kitty).
- **Indicator-only mode:** Hyprland `render_titles=false` plus `indicator_height`, the "dots" look.
- **Escape hatch:** a draw callback with the tab model plus `hover` and `max_width` (kitty `draw_tab`, WezTerm `format-tab-title`), with built-ins implemented as stock callbacks.

### Ideas for Wheelhouse
- Model tab look as a `TabStyle` value with a path generator: `top_radius`, `bottom_radius` (negative or "extension" for Chrome-style concave flare into content), `overlap`, `separator` (none/line/glyph), `edge` (flat/slant/powerline/round), `rounding_power`. Chrome's own code shows this works as a runtime-swappable strategy, with fill/border/clip paths generated from one parameter set.
- Treat "connected to content" as a style property. Chrome/Safari-style selected tabs share the content background and flare into it; segmented/compact tabs float as pills. The same tab model draws both.
- Use per-state style records (`active`, `inactive`, `hover`, `attention/bell`, `locked/pinned`), as WezTerm and Hyprland do, and a title *template* (kitty) over semantic fields: title, activity, progress, bell, view kind icon.
- Make visibility a threshold in the theme (`min_tabs`: 1 = always, 2 = hide-when-single, ∞ = never) plus an indicator-only density (Hyprland) for narrow panels.
- Keep edge placement (top/bottom/left/right, or merged into window title bar) theme-level, not layout-level, so vertical/side tabs are a style of the same component, not a different one.

---

## C. Clean multi-panel looks without one-entry tab strips

### Findings

**Grafana.**
- `hoverHeader`: a panel with no title gets a header of zero height, revealed on hover/focus. Errors float top-left. Transparent background makes the panel take the dashboard background. The description shows as a tooltip icon or "As subtitle".
- Repeating panels: repeat by a multi-value variable, horizontal (with "Max per row") or vertical. Generated copies are not editable.
- Dashboard-wide "Graph tooltip": Default / Shared crosshair / Shared tooltip (`DashboardCursorSync` OFF / CROSSHAIR / TOOLTIP). Hover on one graph puts a crosshair on all the others.
- Grafana 12 dynamic dashboards (GA April 2026) add:
  - nestable tabs and rows as layout containers;
  - "auto grid" (min column width, row height, max columns per row);
  - conditional rendering that shows/hides panels, rows or tabs by variable value or "has data";
  - a v2 schema whose layout is typed: `TabsLayout`, `RowsLayout`, `GridLayout`, `AutoGridLayout`.

https://grafana.com/docs/grafana/latest/panels-visualizations/configure-panel-options/ · https://grafana.com/docs/grafana/latest/visualizations/dashboards/build-dashboards/modify-dashboard-settings/ · https://grafana.com/blog/2025/05/07/dynamic-dashboards-grafana-12/ · https://grafana.com/whats-new/2026-04-08-dynamic-dashboards-is-now-generally-available/

**Kibana.** Per-panel "Show title" off; menu and drag handle on hover; collapsible sections that defer loading; maximize persisted in the share link.
https://www.elastic.co/docs/explore-analyze/dashboards/arrange-panels

**Rerun blueprints.**
- Layout is a typed tree of `rrb.Horizontal` / `Vertical` (`row_shares` / `column_shares`) / `Grid` / `Tabs(active_tab=…)` over views. It is sent from code with `rr.send_blueprint(bp, make_active, make_default)` and saved as `.rbl`.
- "Reset" returns to the default blueprint, so a layout preset and the user's edits are separate.
- Side panels have states: `BlueprintPanel` / `SelectionPanel` / `TimePanel(state="expanded"|"collapsed")`, and `collapse_panels=True` collapses all three.
- "Hovering and selection are shared by all views", linked by entity path. "All views show the same time cursor". Per-view `VisibleTimeRange` can be cursor-relative.
- The maximize button makes one view fill the viewport (one at a time).
- Underneath is egui_tiles, whose `SimplificationOptions` include:
  - `prune_single_child_tabs`, which drops a Tabs container with one child, so no one-entry strip;
  - `all_panes_must_have_tabs`, the opposite policy, which takes precedence;
  - `prune_empty_*`, `prune_single_child_containers`, `join_nested_linear_containers` and `flatten_tabs_in_tabs`.

  This states "no one-entry tab strips" as a *tree normalisation rule* rather than a drawing rule.

https://rerun.com/docs/concepts/blueprint · https://rerun.io/docs/reference/viewer/viewport · https://docs.rs/egui_tiles/latest/egui_tiles/struct.SimplificationOptions.html

**AeroSpace accordion.** `h_accordion` / `v_accordion` stand in for i3 tabbed/stacked, but with *no title bars*. Siblings are hinted by `accordion-padding` (default 30 px): slivers of the neighbouring windows peek out on the sides (or top/bottom), so other members are visible without any strip. Navigation is plain directional `focus left/right`. Normalisation flattens single-child containers.
https://nikitabobko.github.io/AeroSpace/guide

**Hyprland groups.**
- Indicator-only groupbar (`render_titles=false`, `indicator_height=3`), or a `stacked` vertical list.
- Locked groups get distinct colours.
- Members are added by drag onto the groupbar (`drag_into_group=2` means only onto the bar), and wheel over the bar switches.

https://wiki.hypr.land/0.54.0/Configuring/Variables/

**i3** is the counter-example: tabbed/stacked title bars cannot be hidden. With `hide_edge_borders smart`, chrome appears only when there is more than one window.
https://i3wm.org/docs/userguide.html

**Vega-Lite selections** are the best-specified linked-selection model.
- Selections are named `params` with `select: point | interval`.
- `on` / `clear` set the trigger events (clear defaults to `dblclick`). `fields` / `encodings` set the projection.
- `bind` can attach to scales (pan/zoom), legends or inputs.
- `resolve: global | union | intersect` handles repeated/faceted views.

The same named selection then drives conditional encodings, filters or scale domains in *other* views: linked brushing through a shared name, not direct wiring.
https://vega.github.io/vega-lite/docs/selection.html

**Perspective workspace.** Built on Lumino split/tab panels. Viewers can be marked as global-filter sources, and selecting a row in one filters the others. Layout saves and restores as JSON **(unverified; the docs site was unreachable at fetch time)**.
https://perspective.finos.org/

**Observable Framework / Streamlit.**
- Observable: `grid grid-cols-N` with `card` blocks whose title is just an `h2` inside the card; grids collapse to fewer columns at narrow widths **(from memory; fetch was rate-limited)**.
- Streamlit: columns, containers (optional border), expander, popover, tabs and a responsive grid as layout primitives. The panel identity is ordinary content, not chrome.

https://observablehq.com/framework/markdown#grids · https://docs.streamlit.io/develop/api-reference/layout

**Canvases (Figma/Freeform).** Frame names render *outside* the frame, above its top-left corner, at canvas level, and scale with zoom. Identity costs no space inside the content **(from product knowledge)**.
https://help.figma.com/hc/en-us/articles/360041539473-Frames-in-Figma-Design

### Patterns that give identity plus reveal-on-demand
1. **Zero-height header, reveal on hover/focus** (Grafana `hoverHeader`, Kibana hidden title). Status still floats in a corner so errors remain visible.
2. **Normalise the tree, not the pixels** (egui_tiles `prune_single_child_tabs`): a single-view panel *has* no tab container.
3. **Peek slivers instead of tabs** (AeroSpace `accordion-padding`): siblings shown by geometry.
4. **Indicator-only strips** (Hyprland 3 px indicators without titles): presence and count without labels.
5. **Labels outside content** (Figma frame names): identity in the gutter or gap.
6. **Shared cursors and selections by key** (Rerun entity path, Grafana cursor sync, Vega-Lite named params). Linked views need no visual grouping chrome to read as related.

### Ideas for Wheelhouse
- Adopt a tree-normalisation policy like egui_tiles: a panel holding one View has no strip. Its identity goes to a zero-height, hover/focus-revealed header (Grafana) whose `⋯` stays in the reserved trailing slot. Status (bell, error, agent-waiting) always floats in a corner badge.
- For a multi-view panel with "mainly one shows", offer `indicator` density (Hyprland dots/bars) and `peek` (AeroSpace slivers) as alternatives to labelled tabs. They are cheap in pixels and still convey "there are N here".
- Put panel identity in the gap between panels (Figma-style labels in the divider or gutter) as an option. Wheelhouse already owns the dividers and seams, so the label can live in chrome space rather than content space.
- Add a workspace-level linking bus keyed by semantic identity: a time cursor, a selected entity (host, PR, session id) and a selected range. Views opt in, as with Rerun entity paths and Vega-Lite named selections with `resolve`. Hovering a log line could then highlight the same timestamp in a chart and in a terminal recording.
- Separate layout presets from user edits (Rerun `make_default` versus active, with "reset to default"). Consider Grafana-style conditional panels that appear only when their source has data, and repeat-by-variable for "one terminal per host".

---

## D. Big-screen, small-screen, controller, touch and voice: what to avoid precluding

### Findings

**Apple focus model (HIG).**
- Focus "helps people visually confirm the object that their interaction targets".
- On tvOS, every element must be focusable, and focus moves directionally by geometry. Full-screen content takes gestures, not focus moves. HIG says to avoid a pointer: "People expect to navigate a fixed number of items by changing focus, not by trying to drag a tiny pointer around a huge screen".
- Five visual states: unfocused, focused, highlighted, selected and unavailable.
- On iPadOS, **focus groups**: Tab moves between groups (sidebar, grid, …), and arrow keys move directionally *within* a group. "When a group receives focus, its primary item automatically receives focus too" (`UIFocusGroupPriority`). A vertical stack can be marked as one group to fix reading order.
- "Don't change focus without user interaction". The exception is when the focused item disappears under discrete navigation: then move to a nearby item.

https://developer.apple.com/design/human-interface-guidelines/focus-and-selection (data: https://developer.apple.com/tutorials/data/design/human-interface-guidelines/focus-and-selection.json)

**visionOS ornaments.**
- They float "in a plane that's parallel to its associated window and slightly in front of it", can sit on any edge, and move with the window. Scrolling the content does not move them.
- Keep them no wider than the window. "In general, keep an ornament visible"; hide them when people dive into content such as video or photos.
- Toolbars and tab bars *automatically become ornaments* in visionOS. The same declared toolbar renders in a different place per platform.

https://developer.apple.com/design/human-interface-guidelines/ornaments

**iPadOS 26 windowing.** Freely resizable windows with familiar window controls; tiling by flick; Exposé; a menu bar revealed by swiping down or moving the pointer to the top, with *search across commands*; windows reopen at their previous size and position.
https://www.apple.com/newsroom/2025/06/ipados-26-introduces-powerful-new-features-that-push-ipad-even-further/

**Steam Input.** Games declare named *actions* (digital, or analog with axes) grouped into *action sets* (menu, driving, walking). Only one set is active per device, and *action set layers* stack on top. The game never learns which button fired: it "simply gets a "Jump" event". It can query *origins* to draw correct glyphs. Radial and touch menus are input-source modes that emit those same actions.
https://partner.steamgames.com/doc/features/steam_controller/concepts

**Steam Deck.** Two system buttons: Steam (main menu) and "…" (Quick Access Menu, a right-side overlay). On other controllers they are Guide and Guide+A (secondary). The pattern is one global "everything" menu plus one contextual quick menu, both reachable from any state. The Xbox guide button works the same way as a system overlay.
https://www.howtogeek.com/882130/steam-deck-shortcuts-the-ultimate-guide/ (secondary)

**Stream Deck SDK.** Plugins declare actions in a manifest with `States` (images per state) and a property inspector per action. At runtime the plugin pushes `setTitle` / `setImage` / `setState` to a specific key instance. The app exposes named actions with live state, and the hardware renders them.
https://docs.elgato.com/streamdeck/sdk/guides/actions · https://docs.elgato.com/sdk/plugins/manifest

**Talon.**
- `.talon` files have a context header (`app:`, `title:` regex, `tag:`, `mode:`, `os:`). `tag(): user.tabs` turns on a generic command set.
- talonhub/community defines generic tags such as `user.tabs` and `user.splits`, implemented by per-app actions (`app.tab_open`, `app.tab_next`, `user.tab_jump(n)` …). An app that exposes tab/split semantics and a stable window title gets the whole voice vocabulary for free **(community action names from memory)**.

https://talon.wiki/Customization/talon-files · https://github.com/talonhub/community

**Quick switchers.**
- VS Code Quick Open uses prefixes (`?` help; `edt ` editors; `term ` terminals; `>` commands; `@` symbols; `:` line), and repeated presses cycle recent files.
- Harpoon keeps a tiny per-project ordered list of marks, jumped to by index (`select(1)` on `<C-h>`), with an editable quick menu, and lists keyed by cwd.
- Raycast exposes every command as a `raycast://extensions/<owner>/<ext>/<command>` deeplink, assignable to hotkeys and aliases. Its window commands are parametric ("Reasonable Size" = 60%).
- Arc's command bar creates splits by name ("Add Right Split").

https://code.visualstudio.com/docs/getstarted/tips-and-tricks · https://github.com/ThePrimeagen/harpoon/tree/harpoon2 · https://manual.raycast.com/deeplinks · https://manual.raycast.com/window-management · https://resources.arc.net/hc/en-us/articles/19335393146775-Split-View-View-Multiple-Tabs-at-Once

**Grafana hover-scoped shortcuts.** While a panel is hovered, `v` views it full screen and `e` edits it. The pointer acts as a focus target for keyboard verbs **(from memory)**.
https://grafana.com/docs/grafana/latest/dashboards/use-dashboards/

### Architectural properties that keep these modes open
1. **An explicit focus graph with groups** (iPadOS focus groups, tvOS directional focus). Panels are focus groups with a primary item, so Tab moves between panels and arrows move within. Directional moves come from geometry. Focus never jumps without input.
2. **Named commands/intents, decoupled from bindings** (Steam actions and sets, Talon tags, Stream Deck actions, Raycast deeplinks). The UI asks for a verb plus an object, and keys, buttons, voice and pedals map onto verbs. Active command sets depend on context (Steam action sets ≈ Talon tags).
3. **Declared, not placed, chrome** (visionOS toolbars become ornaments). Panels declare actions and identity, and the shell decides where they render: header, ornament, quick-access overlay, Stream Deck key or radial menu.
4. **Layout presets as data** (Rerun blueprints, Grafana v2 schema, Arc split-as-tab). These allow big-screen and phone layouts of the same workspace, plus one-gesture switching.
5. **Semantic view metadata.** View kind, title, status (bell / running / waiting-for-input / error), progress and linkable entities. These feed Talon tags, Stream Deck key images, quick-switcher rows and glyph-style badges.
6. **Two system menus reachable from anywhere** (Steam + QAM, Xbox guide): a global switcher/launcher and a context menu for the focused panel.

### Ideas for Wheelhouse
- Make the panel `⋯` menu and the command palette the *same* command registry, filtered by focus context. Every chrome button is a rendered command, so a controller quick menu, a Stream Deck key or a Talon phrase can invoke it without the chrome being visible.
- Represent focus explicitly: workspace → panel (focus group with a primary View) → View-internal items. Implement directional moves by panel geometry. This also makes hover-reveal (A) and focus-reveal one mechanism.
- Have panels and views *declare* their actions, identity and status with placement hints (`primary`, `secondary`, `overflow`) instead of drawing them. A later "big picture" or touch shell can then render them as ornaments, radial menus or a QAM overlay.
- Keep Harpoon-style ordinal marks and typed quick-switch prefixes over semantic metadata (kind: terminal / web / agent / log; status: waiting). Expose each as a stable URI so that external launchers (Raycast deeplinks, Stream Deck, Talon) can target "agent chat waiting for input #2".
- Store layouts as named presets, separate from user edits, with "reset to preset". This leaves room for a 10-foot preset (one maximized view plus a strip) and a phone preset (single view plus a switcher) without designing them now.

---

## Notes from the first review (2026-12-06)

- A panel that hides its strip still needs a quick way to change view: a hotkey to cycle or pick its views, with a brief HUD. It must be a Cmd/Ctrl chord, since terminals and agents take the bare keys. (Prototype: ⌥] / ⌥[ / ⌥1–9.)
- Side tabs: both a side list and rotated text (JetBrains-style stripes) are valid options. Keep both as tab styles.
- Beyond hiding the strip, the panel title itself could be left out when the context makes it obvious, e.g. a chart whose axis or legend already names it. The first version could use simple rules. Later, a small decision model (e.g. Jev) could decide, through a service located via Tender. Several other presentation decisions will likely go the same way. Needs thought; no rush.
