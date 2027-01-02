# Backgrounds, themes and drawing backends

## What is built

A theme names what is behind the window, what each part of the window is made
of, and its sidebar's style
([the lines](../../../rigging/crates/rigging-theme/README.md#what-is-behind-the-window)).
`uishell_background.c` draws them; `uishell_ambient.c` only receives a picture a
launcher sends, on a Mac.

* The background is drawn once a frame into a surface, and once more for each
  amount of blur in use and for each part's own. A surface whose drawing didn't
  change isn't drawn again, so a still background asks for no frames.
* A part's box has a **fill** (`UI_Box.fill`, `UI_FillScope`): the surface its
  piece comes from and how much of its color lies over it. What is built in the
  scope and has the part's own color draws that in place of the color, as one
  layer. `uishell_part_fill` gives a part's; 0 is solid.
* `rigging_theme::tint` raises a tint where text would fall below 4.5 to 1 over
  the darkest or the brightest of the background. Text already below that on the
  part's solid color loses nothing more. So a dark card with gray text shows a
  dim background and hides a bright one.
* A selected row is solid. Its color is worked out from what the sidebar comes to
  over the darkest of the background in light, or the brightest in dark
  (`uishell_fill_seen`), so it stands out wherever on the picture it is.
* Terminals, menus, the Settings page and previews of other workspaces are solid. So is every part with See-through off, or where the system reduces
  transparency or increases contrast. Nothing is blurred on a software renderer,
  or where the person's glass is a tint or off.
* A person's choice of background over a theme that has none shows in the gaps
  between panels and in empty panels: the theme says nothing of its other parts.
* A sidebar's style is where its boxes are, `uishell_sidebar_style`. The title
  bar is made of what the sidebar is, except with `cards` and `floating`, where
  it has the ground's tint.

`buck2 test //wheelhouse:backgrounds` checks each style and each moving
background in the app, and `//wheelhouse:home` that no label is cut in any style.

## Direction

Design direction. The [workspace theme boundary](../adr/0009-workspace-theme-presets-resolve-at-surface-boundaries.md)
already gives each workspace a resolved palette. Use that same boundary to
choose the look of a surface. Keep the surrounding shell on its own theme.

## What the user chooses

A theme supplies defaults for spacing, corner radii, typography, materials,
motion and background candidates. A global override can keep gaps small or
turn rounded corners off across themes. Distinguish inheritance from explicit
zero and Off. Apply accessibility and reduced-motion requirements even if a
theme requests animation. Keep the user's choice when a device can only
render a simpler variant.

Start with Welcome and empty panels. For a future New Workspace preview,
inherit the window theme until a preset is chosen. Preview that choice
locally. Reuse the rendered workspace for thumbnails. Cache keys must account
for the resolved appearance and invalidate when settings change.

## Who owns each decision

The UI toolkit owns measurement, layout, focus, hit testing, accessibility
and text shaping. Describe a rounded panel, clipping, text runs, transforms
and material intent without requiring a GPU handle. Keep the existing native
paths while testing whether a common drawing representation is worth it.

* A software rasterizer could update damaged tiles and supply headless images
  or CPU Jackstay frames. Test it with the same layout and text metrics.
* Conventional rendering can use the existing platform backends and Slang.
* A surface may opt into Prism drawing the UI itself. Panel geometry could
  receive scene lighting, refract the world or displace particles. A glass
  material needs a translucent and an opaque alternative. Preserve readable
  contrast, stacking order and the correspondence between input and pixels.
  Keep expensive materials off a terminal's text layer if only its frame needs them.

An independent renderer can also supply a background image through Jackstay.
Receiving that image requires no shared geometry or Prism dependency. A
theme reference cannot authorize launching code or attaching a publisher.

## Choosing a background

A candidate describes its provider, variants, supported palette roles,
motion, optional inputs and suitable placements. A placement supplies bounds
and quiet regions around foreground content. Budget all visible surfaces
together. Measure frame time, memory and power, reduce update frequency or
detail under sustained pressure, and allow a still or plain fill. Avoid
switching on every slow frame. Suspend hidden work and retire unused images.

Keep frames one-way by default. A separate opt-in input channel can carry
surface-local hover and unclaimed touches. Foreground controls take priority.
Cancel on hide, focus loss or replacement. Treat semantic hints separately.
Prefer coarse activity when enough. Task names, people and locations need
explicit permission per source and surface. Revoke access and discard
derived previews on workspace or permission changes.

## First comparisons

Exercise the same panel with a small built-in, an external scene and Off.
Switch light and dark themes, hide and restore the panel, lose a publisher
and replace it. Check text legibility, input and stale images. Later compare
the same controls across software, conventional and Prism drawing. None of
those future backends is a prerequisite for a background.
