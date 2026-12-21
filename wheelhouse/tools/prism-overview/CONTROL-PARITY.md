# One presentation, one place to change it

Review of [the fourth pass](../../docs/design/presentations-prototype.html) against the native trial at 133dc64. The findings describe that baseline. The [native trial](README.md#fourth-pass-presentation-catalogue) now has a single overlay.

## First implementation

- The chooser switches between documents or parks a draft to use standalone workspace rows or grid. Resume restores the parked draft. Switching to a different named presentation still discards edits.
- The strip uses the resolved arrangement for its layout label. The catalogue supplies the choices in the strip and the inspector. A switch to Globe edits the document, and Revert restores the old layout. A fitted group can present its member layout independently.
- The inspector floats over the existing camera. It can obscure content. Automatic reveal, field provenance, scope, search, pinning and spatial rendering at arbitrary nesting depths remain work for later passes.
- Use verify-fourth.py for the current click targets. The commands below reproduce the **old** baseline only. The regression captures compare the unobscured scene, the sheet, and the two occurrences of a changing multi-host subject. No live provider or physical touch interaction is involved.

## What the controls did at 133dc64

| Control | Actual effect | Problem |
|---|---|---|
| Six names | Select a presentation document containing a subject filter, grouping levels and layout profiles. Selecting a name resets the spatial lens and backs out of a group. | Even with another display path active the name stays highlighted. The full-width bar consumes 42 points and pages when narrow. |
| Adjust | Edit that document, cycle fields and layouts, manage copies and local overrides. | A second presentation selector appears here. The panel takes 280 points from the scene and can change which subjects are readable. The button disappears below 720 × 555 available points. |
| Flat / Wall / Globe | Temporarily project the whole overview onto a surface. Flat lets the normal presentation render. | Can override a table or chart without changing the document. The inner Globe used when opening a Cost vs revenue group has yet another activation path. |
| Small Rows / Grid icons | Change the persisted workspace overview mode. Only Grid resolves the presentation document. | Rows bypasses its grouping. Grid is required even for a document whose outer layout is Rows. Adjust then says “Select Grid to edit levels”. |
| Fit / Back | Frame all content or leave the focused group. | Navigation looks like another layout choice. |

**Reproduced in the signed client.** Select Agents by host, press Rows, open Adjust. The name stays selected over a workspace list. Select Index in Grid, then Globe. The table vanishes and its name stays selected. Open Adjust on Overview at 1540 × 980 and several small cards collapse into counts. The issue starts with which state owns the scene, before styling.

## What to retain from the design

The HTML toolbar offers four pinned favourites, a readable current name, an edited marker and a menu with all presentations, pinning, save, revert and Adjust. Scope and search narrow the subjects. A floating sheet shows source, filters, grouping policies, sort, layout at each level and why fields resolved to their values. A contextual switch targets one group. Camera controls live at the bottom. The left debug readout is prototype instrumentation.

Use the existing native widgets and theme inside a single floating strip over the scene. Reserve stable widths and keep the selected name readable. For example, show **Agents by host ▾ · Adjust** together, then **All / Needs you / Working** and search. Keep favourites as shortcuts with accessible names. Collapse shortcuts and then scope into the menu on narrow screens. Keep Adjust reachable. Fit, zoom and the current path belong next to the scene edge. Protect hit testing, keyboard focus and touch targets. Never let dragging the strip turn the globe.

## Implementation order

1. **Resolve the active presentation once.** Keep the legacy workspace modes available as explicit alternatives in the chooser. On selecting a document, always enter its presentation path. Keep the legacy preference independently. A saved Rows layout must not require the person to select Grid. Selecting the same presentation from the strip and from the inspector must have identical effects.
2. **Make the layout target explicit.** Outer Wall and Globe are layout choices in the document. Allow a temporary surface preview only with a visible target and return action. Keep the original document intact. Show a path such as “Cost vs revenue › Wheelhouse › Members · Globe”. Back restores the chart and camera. Preserve all modes while migrating. A fallback should identify the unsupported level.
3. **Float controls over stable content.** Opening the inspector should preserve the current scale and level of detail. Pan only as needed to reveal the selected subject. Allow deliberate refitting. Use a scrollable sheet with direct choices, inherited values, overrides and reset per level. Provide a tap equivalent to the prototype's hover controls. Preserve arbitrary depth even though the prototype editor described two levels.
4. **Close content gaps.** Use Binnacle for scope, search, grouping and counts. Preserve distinct subjects versus placements. Compare title and status chips, group counts, colour boundaries and preview detail at equal usable width. Index needs sections and member rows beyond today's aggregate table. Nested layouts need their own placement and hit testing. The current flat placer gives several spatial arrangements grid geometry.
5. **Verify transitions.** Follow one subject from a profile to a focused group and back during an activity change. Repeat with a multi-host subject, a missing field, reduced motion, a narrow window, and both mouse and touch. Check draft retention, copy, revert, reload, focus and cancellation. Compare settled captures and intermediate frames.

## Evidence and reproduction

Use the [native build and trial instructions](README.md#fourth-pass-presentation-catalogue). The isolated 111-subject source is synthetic. The HTML includes its own workspace surface, while native includes the Wheelhouse sidebar. Compare control semantics at equal window size and measure content at equal scene width separately.

Run from wheelhouse with a fresh output path per case. Each click has a two-frame hold. Inspect phases 1 and 4.

```sh
WH_SPATIAL_INPUT='110 p 870 55 0;112 r 870 55 0;135 p 1490 94 0;137 r 1490 94 0;385 p 440 92 0;387 r 440 92 0' python3 tools/prism-overview/demo.py "$(mktemp -d)"
WH_SPATIAL_INPUT='108 p 1260 55 0;110 r 1260 55 0;380 p 1260 55 0;382 r 1260 55 0;402 p 1420 96 0;404 r 1420 96 0' python3 tools/prism-overview/demo.py "$(mktemp -d)"
```

Trace [overview mode and geometry](../../native/src/uishell/uishell_overview.c), [favourites and summary](../../native/src/uishell/uishell_presentation.c), [lens](../../native/src/uishell/uishell_spatial.c), [rebuild](../../crates/wheelhouse-core/src/overview/window.rs) and [placement](../../crates/wheelhouse-core/src/overview/document.rs). In the HTML compare syncPills, presAct, renderSheet, layoutGlobe and layoutWall.
