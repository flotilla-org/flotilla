// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The parts a page a person reads or fills in is built from
// (docs/design/page-parts.md). Debugger-like views keep ui_button and
// ui_line_edit.

////////////////////////////////
//~ The look

internal Vec4F32
uishell_look_theme_color(String8 tag, String8 name)
{
  String8 extras[] = {tag, name};
  String8Array extras_array = {extras, ArrayCount(extras)};
  Vec4F32 color = ui_color_from_tags_key_extras(ui_top_tags_key(), extras_array);
  color.w = 1.f;
  return color;
}

// Relative luminance, as WCAG measures it: the theme's colours are linear.
internal F32
uishell_look_luminance(Vec4F32 c)
{
  return 0.2126f*c.x + 0.7152f*c.y + 0.0722f*c.z;
}

internal F32
uishell_look_contrast(Vec4F32 a, Vec4F32 b)
{
  F32 la = uishell_look_luminance(a), lb = uishell_look_luminance(b);
  return (Max(la, lb) + 0.05f)/(Min(la, lb) + 0.05f);
}

// `t` of the way from `a` to `b` as the eye sees it: the theme's colours
// are linear, where a share of black barely moves a light colour.
internal Vec4F32
uishell_look_mix_seen(Vec4F32 a, Vec4F32 b, F32 t)
{
  return linear_from_srgba(mix_4f32(srgba_from_linear(a), srgba_from_linear(b), t));
}

// How opaque a scrim of `background` is to take what is drawn on that
// background `fade` of the way to it, as the eye sees it. A scrim blends linear
// light, where a light one covers dark text far more than a dark one covers
// light, so one opacity can't serve both. Measured on `text`, or where that
// isn't meant for this background (a dark terminal in a light theme), on a grey
// that would be.
internal F32
uishell_look_fade_alpha(Vec4F32 background, Vec4F32 text, F32 fade)
{
  background.w = text.w = 1.f;
  if(uishell_look_contrast(background, text) < 3.f)
  {
    F32 grey = uishell_look_luminance(background) < 0.2f ? 0.9f : 0.2f;
    text = linear_from_srgba(v4f32(grey, grey, grey, 1.f));
  }
  F32 from = uishell_look_luminance(text), to = uishell_look_luminance(background);
  F32 seen = uishell_look_luminance(uishell_look_mix_seen(text, background, fade));
  return Clamp(0.f, (from - seen)/(from - to), 1.f);
}

// The window's look adds these, a share of the text's size as the shell's
// own rows are measured.
internal F32
uishell_look_row_pad(F32 size)
{
  return floor_f32(size*Clamp(0.f, rd_setting_f32_from_name(str8_lit("row_padding")), 1.f));
}

internal F32
uishell_look_section_pad(F32 size)
{
  return floor_f32(size*Clamp(0.f, rd_setting_f32_from_name(str8_lit("section_padding")), 2.f));
}

// A corner of `share` of the text's em, in the theme's corners: `share` is for
// the default theme's panels, and a theme with square ones has square rows.
internal F32
uishell_corner(F32 size, F32 share)
{
  F32 theme = Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_corner_radius")), 2.f);
  return floor_f32(floor_f32(size)*(96.f/72.f)*share*(theme/0.7f));
}

// A row's, a button's and a badge's corners, and those of a box around rows.
internal F32
uishell_corner_small(void)
{
  return uishell_corner(ui_top_font_size(), 0.3f);
}

internal F32
uishell_corner_group(void)
{
  return uishell_corner(ui_top_font_size(), 0.6f);
}

// The fill of what is selected: the theme's selection colour, brought toward
// its text's, over the background. `strong` where it is the thing itself, not
// a row that holds it.
internal Vec4F32
uishell_sidebar_selection_fill(B32 strong)
{
  Vec4F32 tint = mix_4f32(ui_color_from_name(str8_lit("selection")), ui_color_from_name(str8_lit("text")), 0.65f);
  Vec4F32 color = mix_4f32(ui_color_from_name(str8_lit("background")), tint, strong ? 0.30f : 0.14f);
  color.w = 1.f;
  return color;
}

// How light the eye finds `c`, 0 (black) to 100 (white): CIE L*.
internal F32
uishell_look_lightness(Vec4F32 c)
{
  F32 y = uishell_look_luminance(c);
  return y > 0.008856f ? 116.f*pow_f32(y, 1.f/3.f) - 16.f : 903.3f*y;
}

// The fill of what is selected on `ground`: a stronger shade of what is there,
// toward `accent` where that is a color of its own (its alpha above zero). It is
// as many steps of lightness from the ground whichever theme it is in. `strong`
// where it is the thing itself, not a row that holds it.
internal Vec4F32
uishell_selected_fill(Vec4F32 ground, Vec4F32 accent, B32 strong)
{
  ground.w = 1.f;
  B32 light = uishell_look_luminance(ground) > 0.2f;
  // A light ground deepens into more of its own hue: its text's would grey it.
  Vec4F32 toward = ui_color_from_name(str8_lit("text"));
  if(light) { toward = v4f32(0.3f*ground.x*ground.x, 0.3f*ground.y*ground.y, 0.3f*ground.z*ground.z, 1.f); }
  toward.w = 1.f;
  F32 from = uishell_look_lightness(ground), want = light ? (strong ? 16.f : 9.f) : (strong ? 28.f : 18.f);
  Vec4F32 fill = ground;
  if(accent.w > 0)
  {
    accent.w = 1.f;
    for(F32 t = 0.04f; t <= 0.6f && abs_f32(uishell_look_lightness(fill) - from) < want; t += 0.04f) { fill = uishell_look_mix_seen(ground, accent, t); }
  }
  // An accent about as light as the ground doesn't show on it alone.
  Vec4F32 base = fill;
  for(F32 t = 0.04f; t <= 1.f && abs_f32(uishell_look_lightness(fill) - from) < want; t += 0.04f) { fill = uishell_look_mix_seen(base, toward, t); }
  return fill;
}

// The same on the theme's own background, with what shows through it.
internal Vec4F32
uishell_selected_fill_plain(B32 strong)
{
  return uishell_selected_fill(uishell_fill_seen(ui_state->fill, ui_color_from_name(str8_lit("background"))), v4f32(0, 0, 0, 0), strong);
}

// The theme's text on a selected `fill`: no fainter than it is on `ground`.
internal Vec4F32
uishell_selected_text(Vec4F32 ground, Vec4F32 fill)
{
  Vec4F32 text = ui_color_from_name(str8_lit("text")), ink = text;
  F32 want = Min(4.5f, uishell_look_contrast(text, ground)), end = uishell_look_luminance(fill) > 0.2f ? 0.f : 1.f;
  for(F32 t = 0.1f; t <= 1.f && uishell_look_contrast(ink, fill) < want; t += 0.1f) { ink = uishell_look_mix_seen(text, v4f32(end, end, end, 1.f), t); }
  return ink;
}

// Text of what is over.
internal Vec4F32
uishell_quiet_color(void)
{
  return mix_4f32(ui_color_from_name(str8_lit("background")), ui_color_from_name(str8_lit("text")), 0.55f);
}

// Text that says how something is, in the theme's colour for `meaning`:
// good, bad or neutral.
internal Vec4F32
uishell_meaning_color(String8 meaning)
{
  Vec4F32 text = ui_color_from_name(str8_lit("text")), color = text;
  UI_TagF("%S", meaning) { color = mix_4f32(ui_color_from_name(str8_lit("text")), text, 0.2f); }
  return color;
}

// How far a small control beside something steps back: not at all while
// what it belongs to is `pointed` at or has the keys.
internal F32
uishell_control_transparency(B32 pointed)
{
  F32 back = pointed ? 0.f : 1.f - Clamp(0.f, rd_setting_f32_from_name(str8_lit("small_controls")), 1.f);
  // Dark on light loses more by the same step than light on dark does.
  B32 light = uishell_look_luminance(ui_color_from_name(str8_lit("background"))) > uishell_look_luminance(ui_color_from_name(str8_lit("text")));
  return light ? back*back : back;
}

internal UIShell_Look
uishell_look_from_font(FNT_Tag font, F32 size)
{
  UIShell_Look l = {0};
  l.font = font;
  l.font_strong = rd_font_from_slot(RD_FontSlot_MainSemibold);
  l.size = size;
  // As fnt_metrics_from_tag_size scales the glyphs it lays out.
  l.px = floor_f32(size)*(96.f/72.f);
  l.line = floor_f32(l.px*1.2f);
  l.space_xs = floor_f32(l.px*0.25f);
  l.space_s = floor_f32(l.px*0.5f);
  l.space_m = floor_f32(l.px*0.75f);
  l.space_l = floor_f32(l.px*1.25f);
  l.paragraph_gap = floor_f32(l.px*0.65f);
  l.icon_gap = floor_f32(l.px*0.4f);
  l.item_gap = floor_f32(l.px*0.2f);
  l.run_gap = l.space_m;
  l.speaker_gap = floor_f32(l.px*1.5f);
  l.radius_small = uishell_corner(size, 0.3f);
  l.radius_card = uishell_corner(size, 0.9f);
  l.radius_pill = 1e6f;
  l.radius_panel = floor_f32(l.px*Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_corner_radius")), 2.f)*Clamp(0.f, rd_setting_f32_from_name(str8_lit("rounded_corner_amount")), 1.f));
  l.section_pad = uishell_look_section_pad(size);
  l.control_h = floor_f32(l.px*1.6f);
  l.row_h = floor_f32(l.px*1.45f) + uishell_look_row_pad(size);
  l.background = ui_color_from_name(str8_lit("background"));
  l.on_ground = rd_panels_on_ground();
  l.ground = l.on_ground ? uishell_look_theme_color(str8_lit("ground"), str8_lit("background")) : l.background;
  l.text = ui_color_from_name(str8_lit("text"));
  l.surface = mix_4f32(l.background, l.text, 0.07f);
  // One grey on every surface, so opaque (the theme's weak text is near
  // black in its light theme): the least step from the page toward the
  // text that still reads on a card.
  for(F32 share = 0.6f; share <= 0.9f; share += 0.05f)
  {
    l.muted = uishell_look_mix_seen(l.background, l.text, share);
    if(uishell_look_contrast(l.muted, l.surface) >= 4.5f) { break; }
  }
  l.waiting = uishell_look_mix_seen(l.surface, l.muted, 0.55f);
  l.surface_faint = mix_4f32(l.background, l.text, 0.035f);
  // The eye needs a longer step to see a line on a dark fill.
  l.edge = uishell_look_mix_seen(l.surface, l.text, uishell_look_luminance(l.background) < 0.2f ? 0.14f : 0.1f);
  // The theme's selected tab is its surface raised over the tab bar. A dark
  // theme's is near a card's fill, so it is lifted past it.
  l.raised = uishell_look_theme_color(str8_lit("tab"), str8_lit("background"));
  if(uishell_look_luminance(l.background) < 0.2f)
  {
    // On a ground the panel is itself a step up from the window: one more
    // small step reads, between the page and a card's fill.
    l.raised = l.on_ground ? uishell_look_mix_seen(l.background, l.text, 0.06f) : mix_4f32(l.raised, l.text, 0.15f);
  }
  l.hover = mix_4f32(l.background, l.text, 0.12f);
  l.selection = ui_color_from_name(str8_lit("selection"));
  l.selection.w = Max(l.selection.w*0.5f, 0.3f);
  l.rule = ui_color_from_name(str8_lit("border"));
  l.raised_rule = uishell_look_mix_seen(l.raised, l.text, 0.3f);
  l.accent = rd_accent_color();
  // The primary button: a light label on the accent, deepened until the
  // label reads.
  l.on_primary = uishell_look_luminance(l.text) > uishell_look_luminance(l.background) ? l.text : l.background;
  l.primary = l.accent;
  for(U32 i = 0; i < 10 && uishell_look_contrast(l.on_primary, l.primary) < 4.5f; i += 1) { l.primary = mix_4f32(l.primary, v4f32(0, 0, 0, 1), 0.15f); }
  // The same button for what destroys something, on the theme's red.
  l.destructive = uishell_look_theme_color(str8_lit("bad"), str8_lit("text"));
  for(U32 i = 0; i < 10 && uishell_look_contrast(l.on_primary, l.destructive) < 4.5f; i += 1) { l.destructive = mix_4f32(l.destructive, v4f32(0, 0, 0, 1), 0.15f); }
  // The theme's own red may be too dark or too light to read as text here.
  l.refusal = l.bad = uishell_look_theme_color(str8_lit("bad"), str8_lit("text"));
  for(U32 i = 0; i < 10 && uishell_look_contrast(l.refusal, l.surface) < 4.5f; i += 1) { l.refusal = uishell_look_mix_seen(l.refusal, l.text, 0.15f); }
  l.focus = l.text;
  return l;
}

internal UIShell_Look
uishell_look(void)
{
  return uishell_look_from_font(ui_top_font(), ui_top_font_size());
}

////////////////////////////////
//~ Page

internal UIShell_Page
uishell_page(UIShell_Look *l, Rng2F32 rect, F32 dock_h)
{
  F32 margin = l->space_l + l->section_pad;
  F32 w = dim_2f32(rect).x;
  F32 column_w = floor_f32(Clamp(l->px*8, w - 2*margin, l->px*48));
  F32 x0 = rect.x0 + floor_f32(Max(margin, (w - column_w)/2));
  UIShell_Page page = {0};
  page.dock = r2f32p(x0, rect.y1 - dock_h, x0 + column_w, rect.y1);
  page.column = r2f32p(x0, rect.y0 + margin, x0 + column_w, Max(rect.y0 + margin, page.dock.y0 - (dock_h > 0 ? 0 : margin)));
  return page;
}

// A ring around `box` while Tab or the arrow keys have it.
internal void
uishell_focus_ring(UIShell_Look *l, UI_Box *box)
{
  if((box->flags & UI_BoxFlag_FocusHot) && !(box->flags & UI_BoxFlag_FocusHotDisabled))
  {
    box->flags |= UI_BoxFlag_DrawBorder;
    box->border_color = l->focus;
    // A border, unlike a fill, is not drawn at a radius past half its height.
    for EachIndex(c, Corner_COUNT) { box->corner_radii[c] = ui_corner_radius_fit(r2f32p(0, 0, box->fixed_size.x, box->fixed_size.y), box->corner_radii[c]); }
  }
}

// Which way `evt` steps between a page's boxes: Tab as a key, or as the
// command it is bound to; 0 for any other event.
internal S32
uishell_tab_step(UI_Event *evt)
{
  if(evt->kind == UI_EventKind_Press && evt->key == WM_Key_Tab) { return evt->modifiers & WM_Modifier_Shift ? -1 : 1; }
  if(evt->kind == UI_EventKind_Navigate && evt->flags == UI_EventFlag_Secondary && evt->delta_unit == UI_EventDeltaUnit_Char) { return evt->delta_2s32.y; }
  return 0;
}

// A box at `rect` of `parent` that scrolls down what is taller than it, with
// a scroll bar at its right edge while it is. The bar lies over the edge, so
// nothing moves when it comes. Build what it holds in it, then
// uishell_scroll_box_end.
internal UI_Box *
uishell_scroll_box(UI_Box *parent, Rng2F32 rect, UI_BoxFlags flags, String8 id)
{
  UI_Key key = ui_key_zero();
  UI_Parent(parent) { key = ui_key_from_string(ui_active_seed_key(), id); }
  // By what it held in the last frame.
  UI_Box *was = ui_box_from_key(key);
  F32 length = was->view_bounds.y, view = dim_2f32(rect).y;
  UI_ScrollRegionParams params = ui_scroll_region_params(rect, UI_ScrollAxisPolicy_Off, UI_ScrollAxisPolicy_Auto);
  params.content_dim_px.y = length;
  params.content_under_gutters = 1;
  params.overlay_reserve = 0;
  UI_ScrollRegion region = ui_scroll_region_layout(params);
  // A thin bar stays up too: at rest it says there is more below.
  region.params.overlay_reserve = 1;
  F32 range = Max(1.f, length - view), off = Clamp(0.f, was->view_off.y, range);
  UI_ScrollRegionThumbAxis axes[Axis2_COUNT] = {0};
  axes[Axis2_Y] = (UI_ScrollRegionThumbAxis){{off/range, length > view + 0.5f ? view/length : 1}, off, &off, sizeof(off)};
  UI_ScrollRegionThumbSignal sig = {0};
  UI_Parent(parent)
  {
    // The bar is the pointer's: Tab doesn't stop at it.
    ui_push_flags(ui_top_flags()|UI_BoxFlag_FocusNavSkip);
    sig = ui_scroll_region_build_thumbs(parent, key, &region, axes,
                                        flags|UI_BoxFlag_Scroll|UI_BoxFlag_ViewScrollY|UI_BoxFlag_ViewClampY|UI_BoxFlag_AllowOverflowY);
    ui_pop_flags();
  }
  UI_Box *box = sig.content_box;
  box->flags &= ~UI_BoxFlag_FocusNavSkip;
  box->child_layout_axis = Axis2_Y;
  UI_ScrollBarSignal bar = sig.bar[Axis2_Y];
  B32 dragged = bar.kind == UI_ScrollBarActionKind_Drag && bar.drag_moved;
  if(dragged || bar.step)
  {
    F32 to = dragged ? *(F32 *)bar.drag_origin + bar.drag_pct*range
                     : box->view_off_target.y + bar.step*(bar.page ? view : floor_f32(ui_top_font_size()*3));
    box->view_off.y = box->view_off_target.y = floor_f32(Clamp(0.f, to, range));
  }
  return box;
}

// Ends what a scrolling box holds, `height` tall.
internal void
uishell_scroll_box_end(UI_Box *box, F32 height)
{
  UI_Parent(box) UI_PrefWidth(ui_px(1, 1)) UI_PrefHeight(ui_px(height, 1)) { ui_spacer(ui_px(height, 1)); }
  // Its bar is by the last frame's height, so a new height takes another.
  B32 fresh = box->first_touched_build_index == ui_state->build_index;
  F32 before = ui_scroll_region_previous(ui_key_from_string(box->key, str8_lit("height")), height, 0);
  if(fresh || abs_f32(before - height) > 0.5f) { rd_request_frame(); }
  ui_signal_from_box(box);
}

// The page itself, filling a pane of `dim`: it scrolls when what is on it is
// taller, and Tab and the arrow keys go through its boxes. Build its parts
// in it, then uishell_page_end.
internal UI_Box *
uishell_page_begin(UIShell_Look *l, Vec2F32 dim, String8 id)
{
  UI_Box *root = &ui_nil_box;
  UI_BackgroundColor(l->background) UI_Focus(UI_FocusKind_On)
  {
    Temp scratch = scratch_begin(0, 0);
    // The scroll box is placed by rect; this takes its room in the parent's
    // layout, which a menu sizes itself by.
    UI_Box *room = &ui_nil_box;
    UI_FixedWidth(dim.x) UI_FixedHeight(dim.y) { room = ui_build_box_from_stringf(0, "###%S_room", id); }
    root = uishell_scroll_box(room, r2f32p(0, 0, dim.x, dim.y),
                              UI_BoxFlag_DrawBackground|UI_BoxFlag_DefaultFocusNav|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder,
                              push_str8f(scratch.arena, "###%S_page", id));
    scratch_end(scratch);
  }
  // Each box shows whether it has the page's focus, not the page's own.
  ui_push_focus_hot(UI_FocusKind_Null);
  ui_push_focus_active(UI_FocusKind_Null);
  return root;
}

internal B32
uishell_page_box_is_field(UI_Box *box)
{
  return (box->flags & UI_BoxFlag_Clickable) == UI_BoxFlag_MouseClickable;
}

// The box after or before `from` that the keyboard can reach, or `from`.
internal UI_Box *
uishell_page_step(UI_Box *root, UI_Key from, S32 step)
{
  UI_Box *found = &ui_nil_box, *last = &ui_nil_box;
  B32 passed = 0;
  for(UI_Box *b = root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, root).next)
  {
    if(b == root || !(b->flags & UI_BoxFlag_Clickable) || (b->flags & UI_BoxFlag_FocusNavSkip)) { continue; }
    if(ui_key_match(b->key, from))
    {
      if(step < 0) { found = last; break; }
      passed = 1;
    }
    else if(passed) { found = b; break; }
    last = b;
  }
  return ui_box_is_nil(found) ? ui_box_from_key(from) : found;
}

// Gives the keys to the box with `key`, as Tab reaching it would.
internal void
uishell_page_focus(UIShell_PageFocus *focus, UI_Key key)
{
  focus->next = key;
  rd_request_frame();
}

// Ends a page `height` tall: a text box the keyboard reaches takes the keys,
// and what it reaches scrolls into sight.
internal void
uishell_page_end(UIShell_Look *l, UI_Box *root, UIShell_PageFocus *focus, F32 height)
{
  ui_pop_focus_active();
  ui_pop_focus_hot();
  if(focus->step)
  {
    uishell_page_focus(focus, uishell_page_step(root, focus->left, focus->step)->key);
    focus->step = 0;
  }
  if(!ui_box_is_nil(ui_box_from_key(focus->next)))
  {
    root->default_nav_focus_next_hot_key = focus->next;
    root->default_nav_focus_next_active_key = ui_key_zero();
    MemoryZeroStruct(&focus->hot);
    MemoryZeroStruct(&focus->next);
  }
  UI_Key active = root->default_nav_focus_next_active_key;
  if(!ui_key_match(active, ui_key_zero())) { root->default_nav_focus_next_hot_key = active; }
  UI_Key hot = root->default_nav_focus_next_hot_key;
  UI_Box *box = ui_box_from_key(hot);
  B32 reached = !ui_key_match(hot, focus->hot), accept = 0;
  UI_Focus(UI_FocusKind_On)
  {
    accept = !ui_box_is_nil(box) && uishell_page_box_is_field(box) && ui_key_match(active, ui_key_zero()) &&
             (reached || (ui_is_focus_active() && ui_slot_press(UI_EventActionSlot_Accept)));
  }
  if(accept)
  {
    root->default_nav_focus_next_active_key = hot;
    rd_request_frame();
  }
  if(reached && !ui_box_is_nil(box) && box->fixed_size.y > 0 && (root->flags & UI_BoxFlag_ViewScrollY))
  {
    F32 y0 = 0;
    for(UI_Box *b = box; b != root && !ui_box_is_nil(b); b = b->parent)
    {
      // In a menu that scrolls, that brings it into sight first.
      if(b != box && (b->flags & UI_BoxFlag_ViewScrollY))
      {
        b->view_off_target.y = Clamp(y0 + box->fixed_size.y + l->space_xs - b->fixed_size.y, b->view_off_target.y, Max(y0 - l->space_xs, 0));
        y0 -= b->view_off_target.y;
      }
      y0 += b->fixed_position.y;
    }
    F32 y1 = y0 + box->fixed_size.y + l->space_m, view = root->fixed_size.y;
    y0 -= l->space_m;
    if(y0 < root->view_off_target.y) { root->view_off_target.y = Max(y0, 0); }
    else if(y1 > root->view_off_target.y + view) { root->view_off_target.y = y1 - view; }
    rd_request_frame();
  }
  focus->hot = hot;
  uishell_scroll_box_end(root, height);
}

////////////////////////////////
//~ Card

internal UI_Key
uishell_card_key(UI_Box *parent, String8 id)
{
  UI_Key key = ui_key_zero();
  UI_Parent(parent)
  {
    Temp scratch = scratch_begin(0, 0);
    key = ui_key_from_string(ui_active_seed_key(), push_str8f(scratch.arena, "###%S_card", id));
    scratch_end(scratch);
  }
  return key;
}

// Filled, rounded, thinly edged, and no focus ring around it; `focus` makes
// it the box a text box in it takes its focus through.
internal UI_Box *
uishell_card_of(UIShell_Look *l, U32 part, UI_Box *parent, Rng2F32 rect, Vec4F32 color, String8 id, B32 focus)
{
  UI_Box *card = &ui_nil_box;
  UI_FillScope(uishell_part_fill(l, part, color, (Rng2F32){0})) UI_Parent(parent) UI_Rect(rect) UI_Focus(focus ? UI_FocusKind_On : UI_FocusKind_Null) UI_CornerRadius(l->radius_card) UI_BackgroundColor(color)
  {
    ui_set_next_border_color(l->edge);
    card = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|(focus ? UI_BoxFlag_DefaultFocusNav : 0)|
                                     UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "###%S_card", id);
  }
  return card;
}

internal UI_Box *
uishell_card(UIShell_Look *l, UI_Box *parent, Rng2F32 rect, Vec4F32 color, String8 id, B32 focus)
{
  return uishell_card_of(l, WHEELHOUSE_PART_CARD, parent, rect, color, id, focus);
}

// A card drawn where no box is, as a custom draw lays one out.
internal void
uishell_card_draw(UIShell_Look *l, UI_Fill *fill, Rng2F32 rect, Vec4F32 color)
{
  F32 r = ui_corner_radius_fit(rect, l->radius_card), radii[Corner_COUNT] = {r, r, r, r};
  uishell_fill_draw(fill, rect, color, 0, radii, 0, 1.f);
}

////////////////////////////////
//~ Text box

// The text as the lines it shows: wrapped at `width` and at its newlines,
// each a byte range of the text without its newline.
internal UIShell_TextLines
uishell_text_lines(Arena *arena, String8 text, FNT_Tag font, F32 size, F32 width)
{
  // Each line but the last takes at least a byte, so there are at most
  // one more than the text has.
  UIShell_TextLines lines = {push_array(arena, Rng1U64, text.size + 1), 0};
  for(U64 start = 0; start <= text.size;)
  {
    U64 newline = str8_find_needle(text, start, str8_lit("\n"), 0);
    U64 line_start = start, at = start;
    F32 x = 0;
    while(at < newline)
    {
      // A word and the spaces after it stay on this line if the word fits.
      U64 word_end = at;
      while(word_end < newline && text.str[word_end] != ' ') { word_end += 1; }
      U64 end = word_end;
      while(end < newline && text.str[end] == ' ') { end += 1; }
      F32 word_w = fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(at, word_end))).x;
      if(x > 0 && x + word_w > width)
      {
        lines.v[lines.count++] = r1u64(line_start, at);
        line_start = at;
        x = 0;
        continue;
      }
      if(word_w > width)
      {
        // A word wider than the line breaks where it stops fitting.
        U64 cut = at + utf8_decode(text.str + at, text.size - at).inc;
        while(cut < word_end)
        {
          U64 next = cut + utf8_decode(text.str + cut, text.size - cut).inc;
          if(fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(at, next))).x > width) { break; }
          cut = next;
        }
        if(cut < word_end)
        {
          lines.v[lines.count++] = r1u64(line_start, cut);
          line_start = at = cut;
          continue;
        }
      }
      x += fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(at, end))).x;
      at = end;
    }
    lines.v[lines.count++] = r1u64(line_start, newline);
    start = newline + 1;
  }
  return lines;
}

// The line a byte shows on: where a wrapped line ends, the next one.
internal U64
uishell_text_line_of(UIShell_TextLines *lines, U64 byte)
{
  U64 i = 0;
  while(i + 1 < lines->count && lines->v[i + 1].min <= byte) { i += 1; }
  return i;
}

// The last place a cursor can be on a line: before the space a wrapped
// line ends with, since after it is the next line's start.
internal U64
uishell_text_line_end(String8 text, Rng1U64 line)
{
  if(line.max == line.min || line.max >= text.size || text.str[line.max] == '\n') { return line.max; }
  U64 end = line.max - 1;
  while(end > line.min && (text.str[end] & 0xc0) == 0x80) { end -= 1; }
  return end;
}

internal F32
uishell_text_x(String8 text, Rng1U64 line, U64 byte, FNT_Tag font, F32 size)
{
  return fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(line.min, Clamp(line.min, byte, line.max)))).x;
}

// The place on a line nearest `x`.
internal U64
uishell_text_byte_at(String8 text, Rng1U64 line, F32 x, FNT_Tag font, F32 size)
{
  F32 left = 0;
  U64 end = uishell_text_line_end(text, line);
  for(U64 at = line.min; at < end;)
  {
    U64 next = at + utf8_decode(text.str + at, text.size - at).inc;
    F32 right = fnt_dim_from_tag_size_string(font, size, 0, 0, str8_substr(text, r1u64(line.min, next))).x;
    if(x < (left + right)/2) { return at; }
    left = right;
    at = next;
  }
  return end;
}

// The field's selection and cursor, in its box's coordinates.
typedef struct UIShell_TextBoxDraw UIShell_TextBoxDraw;
struct UIShell_TextBoxDraw
{
  Rng2F32 *selection;
  U64 selection_count;
  Rng2F32 cursor;
  Vec4F32 cursor_color;
};

internal UI_BOX_CUSTOM_DRAW(uishell_text_box_draw)
{
  UIShell_TextBoxDraw *d = (UIShell_TextBoxDraw *)user_data;
  Vec4F32 select_color = ui_color_from_tags_key_name(box->tags_key, str8_lit("selection"));
  for(U64 i = 0; i < d->selection_count; i += 1)
  {
    dr_rect(shift_2f32(d->selection[i], box->rect.p0), select_color, 2.f, 0, 1.f);
  }
  if(d->cursor_color.w > 0)
  {
    dr_rect(shift_2f32(d->cursor, box->rect.p0), d->cursor_color, 0, 0, 0);
  }
}

internal String8
uishell_text_box_text(UIShell_TextBox *t)
{
  return str8(t->text, t->size);
}

// Bytes [start, end) become `text`, cut to the room left, and the cursor
// goes after it.
internal void
uishell_text_box_replace(UIShell_TextBox *t, U64 start, U64 end, String8 text)
{
  end = Min(end, t->size);
  start = Min(start, end);
  U64 tail = t->size - end;
  U64 size = Min(text.size, sizeof(t->text) - start - tail);
  MemoryCopy(t->text + start + size, t->text + end, tail);
  MemoryCopy(t->text + start, text.str, size);
  t->size = start + size + tail;
  t->cursor = t->mark = txt_pt(1, 1 + start + size);
}

internal void
uishell_text_box_set(UIShell_TextBox *t, String8 text)
{
  t->size = Min(text.size, sizeof(t->text));
  MemoryCopy(t->text, text.str, t->size);
  t->cursor = t->mark = txt_pt(1, 1 + t->size);
  t->first_line = 0;
}

internal void
uishell_text_box_clear(UIShell_TextBox *t)
{
  uishell_text_box_set(t, str8_zero());
}

// The key of its field, to give it the keys.
internal UI_Key
uishell_text_box_key(String8 id)
{
  Temp scratch = scratch_begin(0, 0);
  UI_Key key = ui_key_from_string(ui_active_seed_key(), push_str8f(scratch.arena, "###%S_text", id));
  scratch_end(scratch);
  return key;
}

// Takes its keys while it has them, and says how tall it is at
// `p->width`: a line for each it shows, up to `p->max_lines`.
internal UIShell_TextBoxFrame
uishell_text_box_keys(UIShell_Look *l, UIShell_TextBox *t, UIShell_TextBoxParams *p, Arena *scratch)
{
  UIShell_TextBoxFrame f = {0};
  f.p = *p;
  U64 now = now_time_us();
  FNT_Tag font = l->font;
  F32 size = l->size;
  UI_Key key = uishell_text_box_key(p->id);
  // The box holding its focus isn't built yet: ask last frame's.
  UI_Box *holder = ui_box_from_key(p->focus);
  if(t->blur && !ui_box_is_nil(holder)) { holder->default_nav_focus_next_active_key = ui_key_zero(); }
  t->blur = 0;
  B32 active = (holder->flags & UI_BoxFlag_FocusActive) && ui_key_match(holder->default_nav_focus_active_key, key) &&
               !ui_key_match(holder->default_nav_focus_next_active_key, ui_key_zero()) && !p->inactive;
  UIShell_TextLines lines = uishell_text_lines(scratch, uishell_text_box_text(t), font, size, p->width);
  if(active)
  {
    // A command's events (Paste, Undo) are for this box alone.
    ui_state->edit_consumer_key = key;
    for(UI_Event *evt = 0; ui_next_event(&evt);)
    {
      String8 text = uishell_text_box_text(t);
      U64 cursor = (U64)(t->cursor.column - 1);
      B32 taken = 1, vertical = 0, edited = 0;
      B32 newline = evt->kind == UI_EventKind_Press &&
                    ((evt->key == WM_Key_Return && (evt->modifiers & WM_Modifier_Shift)) ||
                     (evt->key == WM_Key_J && evt->modifiers == WM_Modifier_Ctrl));
      if(p->take_key && p->take_key(p->user, t, evt, &edited))
      {
      }
      else if(p->page && uishell_tab_step(evt))
      {
        p->page->left = key;
        p->page->step = uishell_tab_step(evt);
      }
      else if(newline)
      {
        UI_Event insert = {.kind = UI_EventKind_Text, .string = str8_lit("\n")};
        UI_TxtOp op = ui_single_line_txt_op_from_event(scratch, &insert, text, t->cursor, t->mark);
        ui_apply_text_edit_op(scratch, op, t->text, sizeof(t->text), &t->size, &t->cursor, &t->mark);
        edited = 1;
      }
      else if(evt->kind == UI_EventKind_Press && (evt->slot == UI_EventActionSlot_Accept || evt->key == WM_Key_Return))
      {
        f.enter = 1;
        f.alt = (evt->modifiers & WM_Modifier_Alt) != 0;
      }
      else if(evt->kind == UI_EventKind_Press && (evt->slot == UI_EventActionSlot_Cancel || evt->key == WM_Key_Esc))
      {
        f.escape = 1;
        if(!p->escape_keeps && !ui_box_is_nil(holder)) { holder->default_nav_focus_next_active_key = ui_key_zero(); }
      }
      else if(evt->kind == UI_EventKind_Navigate && evt->delta_2s32.y != 0)
      {
        vertical = 1;
        if(evt->delta_2s32.y < 0 && t->size == 0 && p->recall.size)
        {
          uishell_text_box_set(t, p->recall);
          edited = 1;
        }
        else
        {
          // Up and Down keep to the column they started from.
          U64 at = uishell_text_line_of(&lines, cursor);
          if(t->goal_x < 0) { t->goal_x = uishell_text_x(text, lines.v[at], cursor, font, size); }
          U64 target = 0;
          if(evt->delta_2s32.y < 0) { target = at == 0 ? 0 : uishell_text_byte_at(text, lines.v[at - 1], t->goal_x, font, size); }
          else { target = at + 1 == lines.count ? text.size : uishell_text_byte_at(text, lines.v[at + 1], t->goal_x, font, size); }
          t->cursor = txt_pt(1, 1 + target);
          if(!(evt->flags & UI_EventFlag_KeepMark)) { t->mark = t->cursor; }
        }
      }
      else if(evt->kind == UI_EventKind_Navigate && evt->delta_unit == UI_EventDeltaUnit_Line)
      {
        // Home and End go to the ends of the line the cursor shows on.
        Rng1U64 line = lines.v[uishell_text_line_of(&lines, cursor)];
        U64 target = evt->delta_2s32.x > 0 ? uishell_text_line_end(text, line) : line.min;
        t->cursor = txt_pt(1, 1 + target);
        if(!(evt->flags & UI_EventFlag_KeepMark)) { t->mark = t->cursor; }
      }
      else if((evt->kind == UI_EventKind_Edit || evt->kind == UI_EventKind_Navigate || evt->kind == UI_EventKind_Text) && evt->delta_2s32.y == 0)
      {
        // The rest is as a line edit has it, over the whole text.
        UI_TxtOp op = ui_single_line_txt_op_from_event(scratch, evt, text, t->cursor, t->mark);
        ui_apply_text_edit_op(scratch, op, t->text, sizeof(t->text), &t->size, &t->cursor, &t->mark);
        edited = 1;
      }
      else
      {
        taken = 0;
      }
      if(taken)
      {
        ui_eat_event(evt);
        t->moved_us = now;
        if(!vertical) { t->goal_x = -1; }
      }
      if(edited)
      {
        if(p->edited) { p->edited(p->user, t); }
        lines = uishell_text_lines(scratch, uishell_text_box_text(t), font, size, p->width);
      }
    }
    ui_state->edit_consumer_key = ui_key_zero();
    ui_register_text_edit_owner(key, t->cursor, t->mark);
  }
  f.key = key;
  f.lines = lines;
  f.shown = Clamp(1, lines.count, Max(p->max_lines, 1));
  f.height = f.shown*l->line;
  f.active = active;
  // Past its most lines it scrolls, keeping the cursor's line in sight.
  U64 cursor_line = uishell_text_line_of(&lines, (U64)(t->cursor.column - 1));
  if(cursor_line < t->first_line) { t->first_line = cursor_line; }
  if(cursor_line >= t->first_line + f.shown) { t->first_line = cursor_line + 1 - f.shown; }
  t->first_line = Min(t->first_line, lines.count - f.shown);
  return f;
}

// The text box at `rect` (in its parent's coordinates), from the frame
// its keys gave. A single click puts the cursor there and gives it the keys.
internal void
uishell_text_box_build(UIShell_Look *l, UIShell_TextBox *t, UIShell_TextBoxFrame *f, Rng2F32 rect)
{
  UIShell_TextBoxParams *p = &f->p;
  U64 now = now_time_us();
  FNT_Tag font = l->font;
  F32 size = l->size, line_h = l->line, text_w = p->width;
  UI_Key key = f->key;
  UIShell_TextLines lines = f->lines;
  String8 text = uishell_text_box_text(t);
  U64 cursor = (U64)(t->cursor.column - 1), mark = (U64)(t->mark.column - 1);
  U64 cursor_line = uishell_text_line_of(&lines, cursor);
  UI_Box *field = &ui_nil_box;
  UI_Rect(rect) UI_Focus(UI_FocusKind_Null)
  {
    ui_set_next_hover_cursor(WM_Cursor_IBar);
    // The cursor shows it has the keys; no focus ring besides. It clips to
    // its own rect, as a plain clip leaves out a pixel each side, and with
    // it the cursor at the start of a line.
    field = ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_Clip|UI_BoxFlag_ClipToRect|UI_BoxFlag_MouseClickable|
                                  UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, key);
  }
  if(p->page && !f->active) { uishell_focus_ring(l, field); }
  F32 scroll = t->first_line*line_h;
  UIShell_TextBoxDraw *d = push_array(ui_build_arena(), UIShell_TextBoxDraw, 1);
  d->selection = push_array(ui_build_arena(), Rng2F32, lines.count);
  U64 lo = Min(cursor, mark), hi = Max(cursor, mark);
  UI_Parent(field) UI_Focus(UI_FocusKind_Null) UI_TextPadding(0) UI_PrefHeight(ui_px(line_h, 1))
  {
    if(text.size == 0 && (!f->active || p->page))
    {
      UI_Rect(r2f32p(0, 0, text_w, line_h)) UI_TextColor(l->waiting)
      {
        UI_Box *placeholder = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_text_placeholder", p->id);
        ui_box_equip_display_string(placeholder, p->placeholder);
      }
    }
    for(U64 i = t->first_line; i < t->first_line + f->shown; i += 1)
    {
      Rng1U64 line = lines.v[i];
      F32 y = i*line_h - scroll;
      UI_Rect(r2f32p(0, y, text_w, y + line_h))
      {
        UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###%S_text_line_%llu",
                                                p->id, (unsigned long long)i);
        ui_box_equip_display_string(box, str8_substr(text, line));
      }
      // The selection over this line, with a sliver for a newline in it.
      if(lo != hi && lo <= line.max && hi >= line.min && !(hi == line.min && i > 0 && lines.v[i - 1].max == line.min))
      {
        F32 x0 = uishell_text_x(text, line, lo, font, size);
        F32 x1 = uishell_text_x(text, line, hi, font, size);
        if(hi > line.max && line.max < text.size && text.str[line.max] == '\n') { x1 += floor_f32(size*0.4f); }
        if(x1 > x0) { d->selection[d->selection_count++] = r2f32p(x0, y + line_h*0.1f, x1, y + line_h*0.9f); }
      }
    }
    if(p->has_hint && p->hint_at <= text.size)
    {
      U64 at = uishell_text_line_of(&lines, p->hint_at);
      if(at >= t->first_line && at < t->first_line + f->shown)
      {
        F32 x = uishell_text_x(text, lines.v[at], p->hint_at, font, size);
        F32 y = at*line_h - scroll;
        UI_Rect(r2f32p(x, y, text_w, y + line_h)) UI_TextColor(l->muted)
        {
          UI_Box *hint = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_text_hint", p->id);
          ui_box_equip_display_string(hint, p->hint);
        }
      }
    }
  }
  F32 cursor_x = uishell_text_x(text, lines.v[cursor_line], cursor, font, size);
  F32 cursor_y = cursor_line*line_h - scroll;
  d->cursor = r2f32p(cursor_x, cursor_y + line_h*0.15f, cursor_x + ClampBot(1.f, floor_f32(size/10.f)), cursor_y + line_h*0.85f);
  // Lit for half a second after it moves, then on and off each half second.
  if(f->active)
  {
    U64 since = now - t->moved_us;
    B32 lit = since < 500000 || ((since - 500000)/500000) % 2 == 1;
    if(lit) { d->cursor_color = l->text; }
    rd_request_frame_at(now + 500000 - (since % 500000));
  }
  ui_box_equip_custom_draw(field, uishell_text_box_draw, d);

  // A press puts the cursor under the mouse, and a drag selects.
  UI_Signal sig = ui_signal_from_box(field);
  if(ui_pressed(sig) || (f->active && ui_dragging(sig)))
  {
    Vec2F32 at = sub_2f32(ui_mouse(), field->rect.p0);
    U64 i = (U64)Clamp(0, (S64)floor_f32((at.y + scroll)/line_h), (S64)lines.count - 1);
    U64 byte = uishell_text_byte_at(text, lines.v[i], at.x, font, size);
    t->cursor = txt_pt(1, 1 + byte);
    if(ui_pressed(sig))
    {
      f->pressed = 1;
      t->mark = t->cursor;
      t->goal_x = -1;
      t->moved_us = now;
      uishell_cmd("focus_panel");
      if(!f->active)
      {
        ui_set_auto_focus_active_key(key);
        ui_kill_action();
        f->active = 1;
      }
    }
  }
  // As the shell's own fields do: keys bound to text (Space is "accept")
  // type while it is active.
  if(f->active) { ui_take_text_field_focus(); rd_state->text_edit_mode = 1; }
}

////////////////////////////////
//~ Buttons and chips

internal F32
uishell_button_width(UIShell_Look *l, String8 label)
{
  return label.size == 0 ? l->control_h : floor_f32(fnt_dim_from_tag_size_string(l->font, l->size, 0, 0, label).x + l->px*1.8f);
}

// A pill of `fill` with `label`. Muted, it shows and does nothing.
internal B32
uishell_button_filled(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id, Vec4F32 fill, B32 muted)
{
  UI_BoxFlags flags = UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|
                      UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder;
  UI_Box *button = &ui_nil_box;
  flags |= UI_BoxFlag_Floating;
  UI_Rect(rect) UI_CornerRadius(l->radius_pill) UI_TextAlignment(UI_TextAlign_Center)
    UI_BackgroundColor(muted ? l->hover : fill) UI_TextColor(muted ? l->muted : l->on_primary)
  {
    button = ui_build_box_from_stringf(flags, "%S###%S_button", label, id);
  }
  uishell_focus_ring(l, button);
  return ui_clicked(ui_signal_from_box(button)) && !muted;
}

internal B32
uishell_button_primary(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id, B32 muted)
{
  return uishell_button_filled(l, rect, label, id, l->primary, muted);
}

// The primary button of what destroys something.
internal B32
uishell_button_destructive(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id, B32 muted)
{
  return uishell_button_filled(l, rect, label, id, l->destructive, muted);
}

// A quiet button: text, with a wash only under the pointer.
internal B32
uishell_button_quiet(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id)
{
  UI_Box *button = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(l->radius_small) UI_TextAlignment(UI_TextAlign_Center) UI_TextColor(l->muted)
  {
    button = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                       UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "%S###%S_button", label, id);
  }
  uishell_focus_ring(l, button);
  return ui_clicked(ui_signal_from_box(button));
}

// A plain button: a pill in the pointer's wash, for what stands beside the
// primary one; chosen, it is ringed. Muted, it shows and does nothing.
internal B32
uishell_button_plain(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id, B32 chosen, B32 muted)
{
  UI_Box *button = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(ui_corner_radius_fit(rect, l->radius_pill)) UI_TextAlignment(UI_TextAlign_Center)
    UI_BackgroundColor(chosen ? l->selection : l->hover) UI_TextColor(muted ? l->muted : l->text)
  {
    ui_set_next_border_color(l->accent);
    button = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|
                                       UI_BoxFlag_DrawActiveEffects|(chosen ? UI_BoxFlag_DrawBorder : 0)|UI_BoxFlag_DisableFocusOverlay|
                                       UI_BoxFlag_DisableFocusBorder, "%S###%S_button", label, id);
  }
  uishell_focus_ring(l, button);
  return ui_clicked(ui_signal_from_box(button)) && !muted;
}

// One of a row of tabs over what they narrow: the one on is washed.
internal B32
uishell_tab(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id, B32 on)
{
  UI_Box *tab = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(ui_corner_radius_fit(rect, l->radius_pill)) UI_TextAlignment(UI_TextAlign_Center)
    UI_BackgroundColor(on ? l->hover : v4f32(0, 0, 0, 0)) UI_TextColor(on ? l->text : l->muted)
  {
    tab = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|
                                    UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "%S###%S_tab", label, id);
  }
  uishell_focus_ring(l, tab);
  return ui_clicked(ui_signal_from_box(tab));
}

// What an icon button shows: its icon (none: only the text), and after it a
// short text, such as the key that does the same.
internal DR_FStrList
uishell_button_icon_fstrs(Arena *arena, UIShell_Look *l, RD_IconKind icon, String8 text)
{
  DR_FStrList fstrs = {0};
  DR_FStrParams params = {l->font, ui_top_text_raster_flags(), l->text, l->size};
  if(icon != RD_IconKind_Null)
  {
    dr_fstrs_push_new(arena, &fstrs, &params, rd_icon_kind_text_table[icon], .font = rd_font_from_slot(RD_FontSlot_Icons),
                      .raster_flags = rd_raster_flags_from_slot(RD_FontSlot_Icons));
    if(text.size) { dr_fstrs_push_new(arena, &fstrs, &params, str8_lit(" ")); }
  }
  if(text.size) { dr_fstrs_push_new(arena, &fstrs, &params, text, .color = icon != RD_IconKind_Null ? l->muted : l->text); }
  return fstrs;
}

internal F32
uishell_button_icon_width(UIShell_Look *l, RD_IconKind icon, String8 text)
{
  if(icon == RD_IconKind_Null || !text.size) { return l->control_h; }
  Temp scratch = scratch_begin(0, 0);
  DR_FStrList fstrs = uishell_button_icon_fstrs(scratch.arena, l, icon, text);
  F32 width = Max(l->control_h, ceil_f32(dr_dim_from_fstrs(0, &fstrs).x + l->space_s*2));
  scratch_end(scratch);
  return width;
}

// An icon button: an icon, or a sign the text font has (icon Null), with a
// wash under the pointer or while `on`. `about` is its tooltip.
internal UI_Signal
uishell_button_icon(UIShell_Look *l, Rng2F32 rect, RD_IconKind icon, String8 text, String8 about, B32 on, UI_Key key)
{
  UI_Box *button = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(l->radius_small) UI_TextAlignment(UI_TextAlign_Center) UI_TextPadding(0) UI_BackgroundColor(l->hover)
  {
    button = ui_build_box_from_key(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                   UI_BoxFlag_DisableTextTrunc|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder|
                                   (on ? UI_BoxFlag_DrawBackground : 0), key);
    DR_FStrList fstrs = uishell_button_icon_fstrs(ui_build_arena(), l, icon, text);
    ui_box_equip_display_fstrs(button, &fstrs);
  }
  uishell_focus_ring(l, button);
  UI_Signal sig = ui_signal_from_box(button);
  if(ui_pointed_at(button) && about.size) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = button->key;
    ui_label(about);
  }
  return sig;
}

// A handle: a grip, and after it the name of what it drags, cut short where
// it has no room.
internal UI_Signal
uishell_handle(UIShell_Look *l, Rng2F32 rect, String8 name, UI_Key key)
{
  UI_Box *handle = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(l->radius_small) UI_TextAlignment(name.size ? UI_TextAlign_Left : UI_TextAlign_Center)
    UI_TextPadding(name.size ? l->space_s : 0) UI_HoverCursor(WM_Cursor_HandPoint)
  {
    handle = ui_build_box_from_key(UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                   (name.size ? 0 : UI_BoxFlag_DisableTextTrunc)|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, key);
    DR_FStrList fstrs = {0};
    DR_FStrParams params = {l->font, ui_top_text_raster_flags(), l->text, l->size};
    dr_fstrs_push_new(ui_build_arena(), &fstrs, &params, str8_lit("⋮⋮"), .color = l->muted);
    if(name.size)
    {
      dr_fstrs_push_new(ui_build_arena(), &fstrs, &params, str8_lit("  "));
      dr_fstrs_push_new(ui_build_arena(), &fstrs, &params, push_str8_copy(ui_build_arena(), name));
    }
    ui_box_equip_display_fstrs(handle, &fstrs);
  }
  uishell_focus_ring(l, handle);
  return ui_signal_from_box(handle);
}

// Wrapped text at `at`, `w` wide; returns its height, and where its last
// line ends, for a link to follow it.
internal F32
uishell_text(UIShell_Look *l, UI_Box *parent, Vec2F32 at, F32 w, String8 text, Vec4F32 color, String8 id, Vec2F32 *end_out)
{
  Temp scratch = scratch_begin(0, 0);
  UIShell_TextLines lines = uishell_text_lines(scratch.arena, text, l->font, l->size, w);
  UI_Parent(parent) UI_TextColor(color) UI_TextPadding(0)
  {
    for(U64 i = 0; i < lines.count; i += 1)
    {
      String8 line = str8_substr(text, lines.v[i]);
      UI_Rect(r2f32p(at.x, at.y + i*l->line, at.x + w, at.y + (i + 1)*l->line))
      {
        UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###%S_line_%llu", id, (unsigned long long)i);
        ui_box_equip_display_string(box, line);
      }
      if(end_out) { *end_out = v2f32(at.x + fnt_dim_from_tag_size_string(l->font, l->size, 0, 0, line).x, at.y + i*l->line); }
    }
  }
  F32 height = lines.count*l->line;
  scratch_end(scratch);
  return height;
}

// A link: text that acts, after a line of text that ends at `end` when it
// fits before `x1`, else under it from `x0`. Returns whether it was clicked,
// moves `y`, that text's foot, past it, and `end` to its own end, for another.
internal B32
uishell_link(UIShell_Look *l, UI_Box *parent, Vec2F32 *end, F32 x0, F32 x1, F32 *y, String8 label, String8 id)
{
  F32 w = floor_f32(fnt_dim_from_tag_size_string(l->font, l->size, 0, 0, label).x + 2*l->space_xs), x = end->x + l->space_xs;
  if(x + w > x1) { x = x0 - l->space_xs; end->y = *y; }
  *y = Max(*y, end->y + l->line);
  end->x = x + w;
  UI_Box *link = &ui_nil_box;
  UI_Parent(parent) UI_Rect(r2f32p(x, end->y, x + w, end->y + l->line)) UI_CornerRadius(l->radius_small) UI_TextAlignment(UI_TextAlign_Center)
    UI_TextColor(l->text) UI_TextPadding(0)
  {
    ui_set_next_border_color(l->muted);
    link = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawSideBottom|UI_BoxFlag_DrawHotEffects|
                                     UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "%S###%S_link", label, id);
  }
  uishell_focus_ring(l, link);
  return ui_clicked(ui_signal_from_box(link));
}

// The whole pixels `text` needs as it is drawn. A display scale past 1 gives
// text a fraction of a pixel, which layout drops from a box.
internal F32
uishell_text_width(UIShell_Look *l, FNT_Tag font, String8 text)
{
  Temp scratch = scratch_begin(0, 0);
  DR_FStrList fstrs = {0};
  DR_FStrParams params = {font, ui_top_text_raster_flags(), l->text, l->size};
  dr_fstrs_push_new(scratch.arena, &fstrs, &params, text);
  F32 width = ceil_f32(dr_dim_from_fstrs(0, &fstrs).x);
  scratch_end(scratch);
  return width;
}

internal F32
uishell_link_width(UIShell_Look *l, String8 label)
{
  return uishell_text_width(l, l->font, label) + 2*l->space_xs;
}

////////////////////////////////
//~ Notices

// How many problems there are: in words, or `brief`, the number alone.
internal String8
uishell_count_text(Arena *arena, U64 count, B32 brief)
{
  return push_str8f(arena, brief ? "%I64u" : count == 1 ? "%I64u problem" : "%I64u problems", count);
}

internal F32
uishell_count_dot(UIShell_Look *l)
{
  return floor_f32(l->px*0.6f);
}

internal F32
uishell_count_width(UIShell_Look *l, U64 count, B32 brief)
{
  Temp scratch = scratch_begin(0, 0);
  F32 w = uishell_text_width(l, l->font, uishell_count_text(scratch.arena, count, brief)) + uishell_count_dot(l) + l->icon_gap + 2*l->space_m;
  scratch_end(scratch);
  return w;
}

// The count: a pill with a red dot, ringed while its list is open.
internal UI_Signal
uishell_count(UIShell_Look *l, Rng2F32 rect, U64 count, B32 brief, B32 open, UI_Key key)
{
  UI_Box *pill = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(ui_corner_radius_fit(rect, l->radius_pill)) UI_BackgroundColor(l->surface)
  {
    ui_set_next_border_color(open ? l->bad : l->edge);
    pill = ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawHotEffects|
                                 UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, key);
  }
  Vec2F32 dim = dim_2f32(rect);
  F32 dot = uishell_count_dot(l), y = floor_f32((dim.y - dot)/2), x = l->space_m + dot + l->icon_gap;
  UI_Parent(pill)
  {
    UI_Rect(r2f32p(l->space_m, y, l->space_m + dot, y + dot)) UI_CornerRadius(dot/2) UI_BackgroundColor(l->bad)
    { ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, ui_key_zero()); }
    UI_Rect(r2f32p(x, 0, dim.x - l->space_xs, dim.y)) UI_TextPadding(0) UI_TextColor(l->refusal)
    {
      UI_Box *text = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, "###count_text");
      ui_box_equip_display_string(text, uishell_count_text(ui_build_arena(), count, brief));
    }
  }
  uishell_focus_ring(l, pill);
  return ui_signal_from_box(pill);
}

// Lays a notice out `w` wide at `at` in `parent`, or only measures it where
// that is 0. Returns its height, and which link was clicked, or their count.
internal F32
uishell_notice(UIShell_Look *l, UI_Box *parent, Vec2F32 at, F32 w, UIShell_NoticeRow *row, String8 id, U64 *clicked)
{
  Temp scratch = scratch_begin(0, 0);
  if(clicked) { *clicked = row->link_count; }
  F32 y = at.y, x = at.x;
  if(row->lasts)
  {
    F32 mark = floor_f32(l->px*1.2f);
    if(parent) UI_Parent(parent) UI_Rect(r2f32p(x, y, x + mark, y + l->line)) UI_TextPadding(0) UI_TextColor(l->bad) UI_Font(rd_font_from_slot(RD_FontSlot_Icons))
    { ui_box_equip_display_string(ui_build_box_from_key(UI_BoxFlag_Floating|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, ui_key_zero()), rd_icon_kind_text_table[RD_IconKind_WarningBig]); }
    x += mark + l->icon_gap;
    w -= mark + l->icon_gap;
  }
  if(parent) { y += uishell_text(l, parent, v2f32(x, y), w, row->text, l->text, push_str8f(scratch.arena, "%S_text", id), 0); }
  else { y += uishell_text_lines(scratch.arena, row->text, l->font, l->size, w).count*l->line; }
  y += l->space_xs;
  Vec2F32 end = v2f32(x, y);
  // With nothing before them, the links start the line.
  if(row->from.size == 0) { end.x -= l->space_s + 2*l->space_xs; y += l->line; }
  else if(parent) { y += uishell_text(l, parent, v2f32(x, y), w, row->from, l->muted, push_str8f(scratch.arena, "%S_from", id), &end); }
  else
  {
    UIShell_TextLines lines = uishell_text_lines(scratch.arena, row->from, l->font, l->size, w);
    y += lines.count*l->line;
    end = v2f32(x + fnt_dim_from_tag_size_string(l->font, l->size, 0, 0, str8_substr(row->from, lines.v[lines.count-1])).x, y - l->line);
  }
  for(U64 i = 0; i < row->link_count; i += 1)
  {
    end.x += l->space_s;
    if(parent)
    {
      if(uishell_link(l, parent, &end, x, x + w, &y, row->links[i], push_str8f(scratch.arena, "%S_%I64u", id, i)) && clicked) { *clicked = i; }
      continue;
    }
    // As uishell_link places it.
    F32 link_w = uishell_link_width(l, row->links[i]);
    if(end.x + l->space_xs + link_w > x + w) { end = v2f32(x - l->space_xs, y); y += l->line; }
    end.x += l->space_xs + link_w;
  }
  scratch_end(scratch);
  return y - at.y;
}

internal F32
uishell_chip_value_width(UIShell_Look *l, UIShell_Chip *chip)
{
  return uishell_text_width(l, chip->picked ? l->font_strong : l->font, chip->label) + ceil_f32(l->px*2.2f);
}

internal F32
uishell_chip_width(UIShell_Look *l, String8 label)
{
  return uishell_chip_value_width(l, &(UIShell_Chip){.label = label});
}

// It shows its wash under the pointer and while its menu is open.
internal UI_Signal
uishell_chip_value(UIShell_Look *l, Rng2F32 rect, UIShell_Chip *value, String8 id)
{
  UI_Box *chip = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(l->radius_pill) UI_BackgroundColor(value->open ? l->hover : v4f32(0, 0, 0, 0)) UI_ChildLayoutAxis(Axis2_X)
  {
    chip = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                     UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "###%S_chip", id);
  }
  UI_Parent(chip) UI_PrefHeight(ui_pct(1, 0)) UI_TextPadding(0)
  {
    FNT_Tag font = value->picked ? l->font_strong : l->font;
    F32 label_w = uishell_text_width(l, font, value->label), over = uishell_chip_value_width(l, value) - dim_2f32(rect).x;
    ui_spacer(ui_px(l->px*0.7f, 1));
    if(value->picked || value->waiting) { ui_set_next_text_color(value->picked ? l->text : l->waiting); }
    UI_PrefWidth(ui_px(label_w - Max(over, 0), 1)) UI_Font(font) { ui_label(value->label); }
    UI_PrefWidth(ui_px(l->px*1.2f, 1)) RD_Font(RD_FontSlot_Icons) UI_FontSize(l->size*0.8f) UI_TextAlignment(UI_TextAlign_Center) UI_TextColor(l->muted)
    {
      ui_build_box_from_stringf(UI_BoxFlag_DrawText, "%S###%S_chip_arrow", rd_icon_kind_text_table[RD_IconKind_DownCaret], id);
    }
  }
  uishell_focus_ring(l, chip);
  return ui_signal_from_box(chip);
}

internal B32
uishell_chip(UIShell_Look *l, Rng2F32 rect, String8 label, String8 id, B32 open)
{
  return ui_clicked(uishell_chip_value(l, rect, &(UIShell_Chip){.label = label, .open = open}, id));
}

////////////////////////////////
//~ Tile

internal F32
uishell_tile_height(UIShell_Look *l)
{
  return 2*l->line + 2*l->space_m;
}

// As wide as a tile needs to be to show both in full.
internal F32
uishell_tile_width(UIShell_Look *l, String8 title, String8 line)
{
  F32 title_w = fnt_dim_from_tag_size_string(l->font, l->size, 0, 0, title).x, line_w = fnt_dim_from_tag_size_string(l->font, l->size, 0, 0, line).x;
  return ceil_f32(Max(title_w, line_w) + 2*l->space_m);
}

// A larger button: a title and one line under it. Selected, it is ringed.
internal B32
uishell_tile(UIShell_Look *l, Rng2F32 rect, String8 title, String8 line, String8 id, B32 selected)
{
  UI_Box *tile = &ui_nil_box;
  UI_FillScope(uishell_part_fill(l, WHEELHOUSE_PART_CARD, l->surface, (Rng2F32){0}))
  UI_Rect(rect) UI_CornerRadius(l->radius_card) UI_BackgroundColor(selected ? l->hover : l->surface) UI_ChildLayoutAxis(Axis2_Y)
  {
    ui_set_next_border_color(selected ? l->accent : l->edge);
    tile = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                     UI_BoxFlag_DrawBorder|UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder,
                                     "###%S_tile", id);
  }
  UI_Parent(tile) UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_px(l->line, 1)) UI_TextPadding(l->space_m)
  {
    ui_spacer(ui_px(l->space_m, 1));
    ui_label(title);
    UI_TextColor(l->muted) { ui_label(line); }
  }
  uishell_focus_ring(l, tile);
  return ui_clicked(ui_signal_from_box(tile));
}

////////////////////////////////
//~ Menu

internal F32
uishell_menu_height(UIShell_Look *l, U64 rows, U64 rules)
{
  return rows*l->row_h + 2*l->space_xs + rules*2*l->space_xs;
}

// Where a menu `w` by `h` goes for the box or chip at `anchor`: under it,
// or over it with `above`, a small gap away and level with its start.
internal Rng2F32
uishell_menu_rect(UIShell_Look *l, Rng2F32 anchor, F32 w, F32 h, B32 above)
{
  F32 y0 = above ? anchor.y0 - l->space_s - h : anchor.y1 + l->space_s;
  return r2f32p(anchor.x0, y0, anchor.x0 + w, y0 + h);
}

// The menu's card at `rect` in `parent`, raised over what is under it.
internal UI_Box *
uishell_menu(UIShell_Look *l, UI_Box *parent, Rng2F32 rect, String8 id)
{
  UI_Box *menu = &ui_nil_box;
  UI_Parent(parent) UI_Rect(rect) UI_CornerRadius(l->radius_card) UI_TagF("floating") UI_BackgroundColor(l->raised) UI_ChildLayoutAxis(Axis2_Y)
  {
    ui_set_next_border_color(l->raised_rule);
    menu = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder|
                                     UI_BoxFlag_DrawDropShadow|UI_BoxFlag_Clip|UI_BoxFlag_FocusNavSkip, "###%S_menu", id);
  }
  return menu;
}

// A thin rule across the menu at `*y`, which it moves past.
internal void
uishell_menu_rule(UIShell_Look *l, UI_Box *menu, F32 *y, String8 id)
{
  F32 w = menu->fixed_size.x;
  F32 divider = ClampBot(1.f, floor_f32(l->px/18.f));
  UI_Parent(menu) UI_Rect(r2f32p(l->space_xs, *y + l->space_xs - divider/2, w - l->space_xs, *y + l->space_xs - divider/2 + divider))
    UI_BackgroundColor(l->rule)
  {
    ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, "###%S_menu_rule", id);
  }
  *y += 2*l->space_xs;
}

// A flat row at `*y`, which it moves past: returns whether it was clicked.
internal B32
uishell_menu_row(UIShell_Look *l, UI_Box *menu, F32 *y, UIShell_MenuRow *row, String8 id)
{
  F32 w = menu->fixed_size.x;
  UI_Box *item = &ui_nil_box;
  UI_Parent(menu) UI_Rect(r2f32p(l->space_xs, *y, w - l->space_xs, *y + l->row_h)) UI_CornerRadius(l->radius_small) UI_ChildLayoutAxis(Axis2_X)
    UI_BackgroundColor(row->selected ? l->selection : v4f32(0, 0, 0, 0)) UI_TextPadding(floor_f32(l->px*0.3f))
  {
    item = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawHotEffects, "###%S_row", id);
  }
  UI_Parent(item) UI_PrefHeight(ui_px(l->row_h, 1)) UI_TextPadding(floor_f32(l->px*0.3f))
  {
    ui_spacer(ui_px(l->space_xs, 1));
    if(row->icon)
    {
      UI_PrefWidth(ui_px(l->px*1.35f, 1)) RD_Font(RD_FontSlot_Icons) UI_TextAlignment(UI_TextAlign_Center) UI_TextColor(l->muted)
      {
        ui_build_box_from_stringf(UI_BoxFlag_DrawText, "%S###%S_row_icon", rd_icon_kind_text_table[row->icon], id);
      }
    }
    // Secondary text is no stronger than the label; on the selection's
    // wash it is the label's colour.
    Vec4F32 label = row->dimmed ? l->muted : l->text, secondary = row->selected ? label : l->muted;
    UI_PrefWidth(ui_text_dim(1, 1)) UI_TextColor(label) ui_label(row->label);
    UI_PrefWidth(ui_pct(1, 0)) UI_TextColor(secondary) ui_label(row->detail);
    if(row->aside.size) { UI_PrefWidth(ui_text_dim(1, 1)) UI_TextColor(secondary) ui_label(row->aside); }
    ui_spacer(ui_px(l->space_xs, 1));
  }
  *y += l->row_h;
  uishell_focus_ring(l, item);
  return ui_clicked(ui_signal_from_box(item));
}

////////////////////////////////
//~ Settings: a list of values a person can change, on a card

// Where a setting's parts go in a list `w` wide: the source is under the
// value when there is no room beside it, and the Undo at the source's end,
// which is short for a value that has one. The source has its place whether it
// shows or not, so a row is as tall whatever it says.
typedef struct UIShell_SettingColumns UIShell_SettingColumns;
struct UIShell_SettingColumns
{
  F32 value_x;
  F32 value_x1;
  F32 source_x;
  F32 undo_x;
  B32 stacked;
};

internal UIShell_SettingColumns
uishell_setting_columns(UIShell_Look *l, F32 w)
{
  UIShell_SettingColumns c = {0};
  c.stacked = w < l->px*32;
  c.undo_x = w - l->space_xs - uishell_link_width(l, str8_lit("Undo"));
  c.value_x = floor_f32(l->px*(c.stacked ? 8.f : 11.f));
  c.source_x = c.stacked ? l->space_s : floor_f32(c.value_x + (w - c.value_x)*0.41f);
  c.value_x1 = c.stacked ? w - l->space_s : c.source_x - l->space_s;
  return c;
}

// Returns the box its value is in.
internal UI_Box *
uishell_setting_texts(UIShell_Look *l, UI_Box *row, F32 w, UIShell_Setting *setting, F32 value_h, String8 id)
{
  UIShell_SettingColumns c = uishell_setting_columns(l, w);
  F32 y = l->space_xs;
  UI_Box *value = &ui_nil_box;
  UI_Parent(row) UI_TextPadding(0)
  {
    UI_Rect(r2f32p(l->space_s, y, c.value_x - l->space_xs, y + l->line)) UI_TextColor(l->muted)
    { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_setting_label", id), setting->label); }
    if(setting->value.size)
    {
      FNT_Tag font = setting->own ? l->font_strong : l->font;
      F32 arrow = floor_f32(l->px*1.2f), x1 = c.value_x + Min(uishell_text_width(l, font, setting->value), c.value_x1 - arrow - c.value_x);
      UI_Rect(r2f32p(c.value_x, y, x1, y + l->line)) UI_Font(font) UI_TextColor(setting->own ? l->text : setting->waiting ? l->waiting : l->muted)
      {
        value = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_setting_value", id);
        ui_box_equip_display_string(value, setting->value);
      }
      UI_Rect(r2f32p(x1, y, x1 + arrow, y + l->line)) RD_Font(RD_FontSlot_Icons) UI_FontSize(l->size*0.8f) UI_TextAlignment(UI_TextAlign_Center) UI_TextColor(l->muted)
      { ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "%S###%S_setting_arrow", rd_icon_kind_text_table[RD_IconKind_DownCaret], id); }
    }
    if(c.stacked) { y += value_h; }
    if(setting->source.size)
    {
      UI_Rect(r2f32p(c.source_x, y, (setting->own ? c.undo_x : w) - l->space_s, y + l->line)) UI_TextColor(setting->waiting && !setting->own ? l->waiting : l->muted)
      { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_setting_source", id), setting->source); }
    }
  }
  return value;
}

// Undoes the person's choice, beside the row rather than in it.
internal B32
uishell_setting_undo(UIShell_Look *l, UI_Box *list, F32 y, F32 w, F32 value_h, UIShell_Setting *setting, String8 id)
{
  if(!setting->own) { return 0; }
  UIShell_SettingColumns c = uishell_setting_columns(l, w);
  Vec2F32 end = v2f32(c.undo_x, y + l->space_xs + (c.stacked ? value_h : 0));
  F32 foot = 0;
  return uishell_link(l, list, &end, 0, list->fixed_size.x, &foot, str8_lit("Undo"), push_str8f(ui_build_arena(), "%S_undo", id));
}

// How tall a setting is with a value `value_h` tall.
internal F32
uishell_setting_height(UIShell_Look *l, F32 w, F32 value_h)
{
  return 2*l->space_xs + value_h + (uishell_setting_columns(l, w).stacked ? l->line : 0);
}

// A setting at `*y`, which it moves past; its values are in a menu.
internal UIShell_SettingSignal
uishell_setting(UIShell_Look *l, UI_Box *list, F32 *y, UIShell_Setting *setting, String8 id, B32 open)
{
  UIShell_SettingSignal sig = {0};
  F32 w = list->fixed_size.x - 2*l->space_xs, h = uishell_setting_height(l, w, l->line);
  sig.undone = uishell_setting_undo(l, list, *y, w, l->line, setting, id);
  UI_Box *row = &ui_nil_box;
  UI_Parent(list) UI_Rect(r2f32p(l->space_xs, *y, l->space_xs + w, *y + h)) UI_CornerRadius(l->radius_small)
    UI_BackgroundColor(open ? l->hover : v4f32(0, 0, 0, 0))
  {
    row = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                    UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "###%S_setting", id);
  }
  sig.control = row->key;
  sig.at = uishell_setting_texts(l, row, w, setting, l->line, id)->key;
  *y += h;
  uishell_focus_ring(l, row);
  sig.clicked = ui_clicked(ui_signal_from_box(row));
  return sig;
}

// A setting typed in place at `*y`, which it moves past: `field` is its text
// box's frame, taken at uishell_setting_text_width.
internal F32
uishell_setting_text_width(UIShell_Look *l, F32 list_w)
{
  UIShell_SettingColumns c = uishell_setting_columns(l, list_w - 2*l->space_xs);
  return c.value_x1 - c.value_x - 2*l->space_xs;
}

// Returns whether it was undone.
internal B32
uishell_setting_text(UIShell_Look *l, UI_Box *list, F32 *y, UIShell_Setting *setting, UIShell_TextBox *text, UIShell_TextBoxFrame *field, String8 id)
{
  F32 w = list->fixed_size.x - 2*l->space_xs, box_h = field->height + l->space_xs, h = uishell_setting_height(l, w, box_h);
  UIShell_SettingColumns c = uishell_setting_columns(l, w);
  B32 undone = uishell_setting_undo(l, list, *y, w, box_h, setting, id);
  UI_Box *row = &ui_nil_box, *box = &ui_nil_box;
  UI_Parent(list) UI_Rect(r2f32p(l->space_xs, *y, l->space_xs + w, *y + h))
  { row = ui_build_box_from_stringf(UI_BoxFlag_Floating, "###%S_setting", id); }
  F32 x = c.value_x - l->space_xs;
  UI_Parent(row) UI_Rect(r2f32p(x, l->space_xs/2, x + field->p.width + 2*l->space_xs, l->space_xs/2 + box_h + l->space_xs)) UI_CornerRadius(l->radius_small)
    UI_BackgroundColor(l->hover)
  { box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, "###%S_setting_box", id); }
  uishell_setting_texts(l, row, w, setting, box_h, id);
  UI_Parent(box) { uishell_text_box_build(l, text, field, r2f32p(l->space_xs, l->space_xs, l->space_xs + field->p.width, l->space_xs + field->height)); }
  *y += h;
  return undone;
}

////////////////////////////////
//~ A menu of choices, open from a chip, a button or a setting

// One of the menu's choices at `*y`, which it moves past: returns whether it
// was chosen. A note too long to sit beside its label wraps under it.
internal F32
uishell_choice_height(UIShell_Look *l, F32 menu_w, UIShell_Choice *choice, B32 *under_out)
{
  Temp scratch = scratch_begin(0, 0);
  F32 room = menu_w - 2*l->space_xs - 2*l->space_s;
  F32 label_w = uishell_text_width(l, l->font, choice->label), note_w = uishell_text_width(l, l->font, choice->note);
  B32 under = choice->note.size && label_w + l->space_l + note_w > room;
  U64 lines = under ? 1 + uishell_text_lines(scratch.arena, choice->note, l->font, l->size, room).count : 1;
  scratch_end(scratch);
  if(under_out) { *under_out = under; }
  return lines*l->line + 2*l->space_xs;
}

internal B32
uishell_choice(UIShell_Look *l, UI_Box *menu, F32 *y, UIShell_Choice *choice, String8 id)
{
  B32 under = 0;
  F32 w = menu->fixed_size.x, h = uishell_choice_height(l, w, choice, &under), room = w - 2*l->space_xs - 2*l->space_s;
  UI_Box *row = &ui_nil_box;
  UI_Parent(menu) UI_Rect(r2f32p(l->space_xs, *y, w - l->space_xs, *y + h)) UI_CornerRadius(l->radius_small)
    UI_BackgroundColor(choice->selected ? l->selection : v4f32(0, 0, 0, 0))
  {
    // One that can't be chosen is still reached, so its reason can be read.
    row = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|(choice->refused ? 0 : UI_BoxFlag_DrawHotEffects)|
                                    UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "###%S_choice", id);
  }
  UI_Parent(row) UI_TextPadding(0)
  {
    UI_Rect(r2f32p(l->space_s, l->space_xs, l->space_s + room, l->space_xs + l->line)) UI_TextColor(choice->dimmed ? l->muted : l->text)
    { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_choice_label", id), choice->label); }
    if(choice->note.size && !under)
    {
      UI_Rect(r2f32p(l->space_s, l->space_xs, l->space_s + room, l->space_xs + l->line)) UI_TextColor(l->muted) UI_TextAlignment(UI_TextAlign_Right)
      { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###%S_choice_note", id), choice->note); }
    }
  }
  if(under) { uishell_text(l, row, v2f32(l->space_s, l->space_xs + l->line), room, choice->note, l->muted, id, 0); }
  *y += h;
  uishell_focus_ring(l, row);
  return ui_clicked(ui_signal_from_box(row)) && !choice->refused;
}

// Opens a menu from `control`, a box in `root`, by the part of it at `at`.
internal void
uishell_menu_from(UIShell_MenuFrom *from, UI_Box *root, UI_Key control, UI_Key at)
{
  from->control = control;
  from->at = at;
  from->enter = ui_key_match(root->default_nav_focus_next_hot_key, control);
  // A text box gives up the keys, or it would take the menu's Escape.
  from->typing = root->default_nav_focus_next_active_key;
  root->default_nav_focus_next_active_key = ui_key_zero();
  if(!from->enter) { root->default_nav_focus_next_hot_key = ui_key_zero(); }
  rd_request_frame();
}

// Closing: the keyboard goes back to what opened it, or to the text box a
// press took it from.
internal void
uishell_menu_leave(UIShell_MenuFrom *from, UI_Box *root, UIShell_PageFocus *focus, String8 id)
{
  UI_Box *menu = ui_box_from_key(ui_key_from_string(root->key, push_str8f(ui_build_arena(), "###%S_menu", id)));
  UI_Box *reached = ui_box_from_key(root->default_nav_focus_next_hot_key);
  if(!ui_key_match(from->typing, ui_key_zero())) { uishell_page_focus(focus, from->typing); }
  else if(!ui_box_is_nil(menu) && reached->parent == menu) { uishell_page_focus(focus, from->control); }
}

// Whether Escape or a press elsewhere closes the menu `id` in this build,
// asked before the page is built. The press still does what it does there.
internal B32
uishell_menu_dismissed(UIShell_MenuFrom *from, UI_Box *root, UIShell_PageFocus *focus, String8 id)
{
  UI_Box *menu = ui_box_from_key(ui_key_from_string(root->key, push_str8f(ui_build_arena(), "###%S_menu", id)));
  UI_Box *control = ui_box_from_key(from->control);
  if(ui_box_is_nil(menu)) { return 0; }
  B32 escaped = 0, dismissed = ui_box_is_nil(control);
  UI_Focus(UI_FocusKind_On) { escaped = ui_is_focus_active() && ui_slot_press(UI_EventActionSlot_Cancel); }
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(evt->kind == UI_EventKind_Press && evt->key == WM_Key_LeftMouseButton && !contains_2f32(menu->rect, evt->pos) && !contains_2f32(control->rect, evt->pos)) { dismissed = 1; }
  }
  if(escaped) { uishell_menu_leave(from, root, focus, id); }
  return escaped || dismissed;
}

// The menu `id` of `choices` in `root`, between `x0` and `x1`, over all that is
// built after it: under what it is open from, or over it when there is more
// room there; past that room it scrolls. The keyboard goes around in it.
// Returns the one chosen, or `count`; `<id>_<i>_choice` are its rows.
internal U64
uishell_menu_choices(UIShell_Look *l, UI_Box *root, UIShell_MenuFrom *from, UIShell_PageFocus *focus, F32 x0, F32 x1, UIShell_Choice *choices, U64 count, String8 id)
{
  UI_Box *at = ui_box_from_key(from->at);
  U64 chosen = count, selected = 0;
  if(ui_box_is_nil(at) || count == 0) { return chosen; }
  Rng2F32 anchor = {0};
  for(UI_Box *b = at; b != root && !ui_box_is_nil(b); b = b->parent)
  {
    anchor.p0 = add_2f32(anchor.p0, b->fixed_position);
    // A part of the page that scrolls by itself.
    if(b != at && b->flags & UI_BoxFlag_ViewScroll) { anchor.p0 = sub_2f32(anchor.p0, b->view_off); }
  }
  anchor.p1 = add_2f32(anchor.p0, at->fixed_size);
  F32 w = floor_f32(l->px*12), h = 2*l->space_xs;
  for(U64 i = 0; i < count; i += 1)
  {
    F32 note = choices[i].note.size ? l->space_l + uishell_text_width(l, l->font, choices[i].note) : 0;
    w = Max(w, uishell_text_width(l, l->font, choices[i].label) + note + 2*l->space_s + 2*l->space_xs);
    if(choices[i].selected) { selected = i; }
  }
  w = Min(w, floor_f32(Min(l->px*28, x1 - x0)));
  for(U64 i = 0; i < count; i += 1) { h += uishell_choice_height(l, w, &choices[i], 0); }
  F32 seen = root->view_off.y, gap = l->space_s + l->space_m;
  F32 below = seen + root->fixed_size.y - anchor.y1 - gap, above = anchor.y0 - seen - gap;
  B32 over = h > below && above > below;
  F32 shown = Min(h, Max(over ? above : below, 3*l->line));
  Rng2F32 rect = uishell_menu_rect(l, anchor, w, shown, over);
  if(rect.x1 > x1) { rect = shift_2f32(rect, v2f32(x1 - rect.x1, 0)); }
  UI_Box *menu = uishell_menu(l, root, rect, id);
  if(shown < h) { menu->flags |= UI_BoxFlag_Scroll|UI_BoxFlag_ViewScrollY|UI_BoxFlag_ViewClampY|UI_BoxFlag_AllowOverflowY; }
  UI_Key first = {0}, last = {0}, into = {0};
  F32 y = l->space_xs;
  for(U64 i = 0; i < count; i += 1)
  {
    String8 row = push_str8f(ui_build_arena(), "%S_%llu", id, (unsigned long long)i);
    if(uishell_choice(l, menu, &y, &choices[i], row)) { chosen = i; }
    last = ui_key_from_string(menu->key, push_str8f(ui_build_arena(), "###%S_choice", row));
    if(i == 0) { first = last; }
    if(i == selected) { into = last; }
  }
  UI_Parent(menu) UI_PrefWidth(ui_px(1, 1)) UI_PrefHeight(ui_px(h, 1)) { ui_spacer(ui_px(h, 1)); }
  UI_Key reached = root->default_nav_focus_next_hot_key;
  if(chosen < count) { uishell_menu_leave(from, root, focus, id); }
  else if(from->enter) { uishell_page_focus(focus, into); }
  else if(!ui_key_match(reached, focus->hot) && ui_box_from_key(reached)->parent != menu)
  { uishell_page_focus(focus, ui_key_match(focus->hot, last) ? first : ui_key_match(focus->hot, first) ? last : into); }
  from->enter = 0;
  // What is under it takes none of its presses.
  ui_signal_from_box(menu);
  return chosen;
}

////////////////////////////////
//~ List rows

internal void
uishell_list_row_text(DR_FStrList *texts, FNT_Tag font, RD_FontSlot slot, F32 size, String8 tag, String8 text)
{
  UI_Tag(tag)
  {
    DR_FStrParams params = {font, rd_raster_flags_from_slot(slot), ui_color_from_name(str8_lit("text")), size};
    dr_fstrs_push_new(ui_build_arena(), texts, &params, text);
  }
}

internal void
uishell_list_row_mark(UI_Box *box, DR_FStrList *texts, String8 query)
{
  ui_box_equip_display_fstrs(box, texts);
  if(query.size == 0) { return; }
  // The ranges drawn don't count a leading icon.
  FNT_Tag icons = rd_font_from_slot(RD_FontSlot_Icons);
  String8List parts = {0};
  for EachNode(n, DR_FStrNode, texts->first)
  { if(!fnt_tag_match(n->v.params.font, icons)) { str8_list_push(ui_build_arena(), &parts, n->v.string); } }
  String8 text = str8_list_join(ui_build_arena(), &parts, 0);
  FuzzyMatchRangeList found = rd_match_ranges_from_string(ui_build_arena(), query, text);
  ui_box_equip_fuzzy_match_ranges(box, &found);
}

// A small button beside the row's value, `tip` saying what it does.
internal B32
uishell_list_row_button(RD_IconKind icon, String8 id, String8 tip)
{
  B32 pressed = 0;
  UI_TagF(".") UI_TagF("weak") UI_TagF("implicit") UI_PrefWidth(ui_em(2.f, 1.f))
    UI_Column UI_Padding(ui_pct(1, 0)) UI_PrefHeight(ui_em(2.f, 1.f)) UI_CornerRadius(ui_top_font_size()*0.5f)
    RD_Font(RD_FontSlot_Icons) UI_TextAlignment(UI_TextAlign_Center)
  {
    UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|
                                            UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder|UI_BoxFlag_Clickable,
                                            "%S##%S", rd_icon_kind_text_table[icon], id);
    UI_Signal sig = ui_signal_from_box(box);
    pressed = ui_pressed(sig);
    if(tip.size != 0 && ui_hovering(sig)) UI_Tooltip RD_Font(RD_FontSlot_Main)
    {
      ui_state->tooltip_anchor_key = box->key;
      ui_label(tip);
    }
  }
  return pressed;
}

// Where the row's value comes from, and on a row in use, the button that
// changes that: below it where the row is tall enough. A device that differs
// always has the way back.
internal B32
uishell_list_row_offers_here(UIShell_ListRow *row)
{ return row->here == UIShell_ListHere_Differs || (row->here == UIShell_ListHere_CanDiffer && row->selected); }

internal B32
uishell_list_row_from(UIShell_ListRow *row, B32 tall)
{
  B32 pressed = 0;
  F32 size = ui_top_font_size();
  String8 from = push_str8f(ui_build_arena(), "%S###from", row->from);
  UI_TagF("weak") UI_FontSize(size*0.85f) UI_TextAlignment(UI_TextAlign_Center)
  {
    if(!uishell_list_row_offers_here(row)) UI_PrefWidth(ui_text_dim(size*0.75f, 1.f)) { ui_build_box_from_string(UI_BoxFlag_DrawText, from); }
    else
    {
      if(!tall) UI_PrefWidth(ui_text_dim(size*0.75f, 1.f)) { ui_build_box_from_string(UI_BoxFlag_DrawText, from); }
      UI_PrefWidth(ui_children_sum(1.f)) UI_Column UI_Padding(ui_pct(1, 0)) UI_PrefWidth(ui_text_dim(size*0.75f, 1.f))
      {
        if(tall) UI_PrefHeight(ui_px(floor_f32(size*1.25f), 1.f)) { ui_build_box_from_string(UI_BoxFlag_DrawText, from); }
        UI_PrefHeight(ui_px(floor_f32(size*1.6f), 1.f)) UI_CornerRadius(size*0.5f)
        { pressed = ui_clicked(ui_button(row->here == UIShell_ListHere_Differs ? str8_lit("Same as everywhere###here") : str8_lit("Only on this device###here"))); }
      }
    }
  }
  return pressed;
}

// The round handle of a switch or a slider.
internal void
uishell_list_row_handle(F32 height)
{
  F32 pad = floor_f32(ui_top_font_size()*0.35f), size = ceil_f32(height - pad*2.f) - 1.f;
  UI_BackgroundColor(ui_color_from_name(str8_lit("text"))) UI_PrefWidth(ui_px(height, 1.f))
    UI_Column UI_Padding(ui_px(pad, 1.f)) UI_Row UI_Padding(ui_px(pad, 1.f))
    UI_PrefWidth(ui_px(size, 1.f)) UI_PrefHeight(ui_px(size, 1.f)) UI_CornerRadius(floor_f32(size/2.f - 1.f))
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawDropShadow, ui_key_zero()); }
}

// Returns whether it was turned: by a press, or by a drag that began on
// another row's switch passing over it, once.
internal B32
uishell_list_row_switch(UI_Key row, B32 on, F32 height)
{
  B32 turned = 0;
  F32 on_t = ui_anim(ui_key_from_stringf(row, "toggled"), (F32)on, .initial = (F32)on, .rate = rd_state->menu_animation_rate);
  UI_PrefWidth(ui_em(3.5f, 1.f)) UI_TagF(on ? "good_pop" : "") UI_GroupKey(ui_key_from_stringf(ui_key_zero(), "toggle_switch_group_key"))
  {
    UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_Clickable, "toggle_switch");
    UI_Parent(box)
    {
      RD_Font(RD_FontSlot_Icons) UI_PrefWidth(ui_pct(on_t, 0)) UI_Transparency(1.f - on_t)
      {
        ui_build_box_from_stringf(UI_BoxFlag_DisableTextTrunc | (on_t > 0.001f ? UI_BoxFlag_DrawText : 0), "%S", rd_icon_kind_text_table[RD_IconKind_Check]);
      }
      uishell_list_row_handle(height);
      ui_spacer(ui_pct(1.f - on_t, 0));
    }
    UI_Signal sig = ui_signal_from_box(box);
    if(ui_pressed(sig)) { turned = 1; }
    if(ui_dragging(sig))
    {
      if(turned) { ui_store_drag_struct(&box->key); }
      Temp scratch = scratch_begin(0, 0);
      String8 touched = ui_get_drag_data(sizeof(UI_Key));
      U64 count = touched.size/sizeof(UI_Key);
      B32 seen = 0;
      for EachIndex(i, count) { seen = seen || ui_key_match(((UI_Key *)touched.str)[i], box->key); }
      if(!seen)
      {
        turned = !turned;
        UI_Key *keys = push_array(scratch.arena, UI_Key, count + 1);
        MemoryCopy(keys, touched.str, sizeof(UI_Key)*count);
        keys[count] = box->key;
        ui_store_drag_data(str8((U8 *)keys, sizeof(UI_Key)*(count + 1)));
      }
      scratch_end(scratch);
    }
  }
  return turned;
}

// How a press or a drag of the mouse changes a setting: all that one press
// does is one change, which one Undo takes back.
internal U32
uishell_change_along(void)
{
  local_persist U64 last = 0;
  U64 press = ui_state->press_timestamp_history_us[UI_MouseButtonKind_Left][0];
  B32 more = press == last;
  last = press;
  return more ? WHEELHOUSE_CHANGE_ALONG : WHEELHOUSE_CHANGE_TO;
}

// Returns where a drag has the handle, else `along`.
internal F32
uishell_list_row_slider(F32 along, F32 height)
{
  F32 pad = floor_f32(ui_top_font_size()*0.35f), handle = ceil_f32(height - pad*2.f) - 1.f, result = along;
  ui_set_next_hover_cursor(WM_Cursor_LeftRight);
  UI_Box *box = ui_build_box_from_stringf(UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawBorder|UI_BoxFlag_DrawBackground|UI_BoxFlag_Clickable, "slider");
  UI_Parent(box) UI_TagF("pop")
  {
    UI_Signal sig = ui_signal_from_box(box);
    if(ui_dragging(sig))
    {
      if(ui_pressed(sig)) { ui_store_drag_struct(&along); }
      F32 run = dim_2f32(box->rect).x - (pad*2 + handle);
      if(run > 0) { result = Clamp(0, *ui_get_drag_struct(F32) + ui_drag_delta().x/run, 1); }
    }
    UI_Box *fill = &ui_nil_box;
    UI_PrefWidth(ui_children_sum(0)) UI_MinWidth(handle + pad*2)
    { fill = ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawBorder, ui_key_zero()); }
    UI_Parent(fill)
    {
      ui_spacer(ui_pct(Clamp(0, result, 1), 0.f));
      uishell_list_row_handle(height);
    }
    ui_spacer(ui_pct(1 - Clamp(0, result, 1), 0.f));
  }
  return result;
}

// One row of a list, as wide and as tall as the sizes set for it.
internal UIShell_ListRowSignal
uishell_list_row(UIShell_ListRow *row, String8 id)
{
  UIShell_ListRowSignal result = {.along = row->along};
  Arena *arena = ui_build_arena();
  F32 size = ui_top_font_size(), height = ui_top_px_height();
  B32 editing = row->field.buffer != 0, tall = height > size*3.f;
  B32 sets = row->control == UIShell_ListControl_Text || row->control == UIShell_ListControl_Switch || row->control == UIShell_ListControl_Slider;
  FNT_Tag font = rd_font_from_slot(RD_FontSlot_Main), icons = rd_font_from_slot(RD_FontSlot_Icons);

  if(row->shaded) { ui_set_next_tag(str8_lit("alt")); }
  ui_set_next_focus_hot(row->selected ? UI_FocusKind_On : UI_FocusKind_Off);
  UI_Box *outer = ui_build_box_from_stringf(UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_Clickable|(!!row->shaded*UI_BoxFlag_DrawBackground)|
                                            (!!row->last*UI_BoxFlag_DrawSideBottom), "%S", id);
  UI_Parent(outer) UI_FocusHot(row->selected ? UI_FocusKind_On : UI_FocusKind_Off) UI_FocusActive(editing ? UI_FocusKind_On : UI_FocusKind_Off)
    UI_TagF(row->bad ? "bad" : row->depth ? "weak" : "") UI_TextAlignment(UI_TextAlign_Left)
  {
    if(editing) { ui_set_next_hover_cursor(WM_Cursor_IBar); }
    UI_Box *box = &ui_nil_box;
    UI_WidthFill UI_PrefHeight(ui_px(height, 1.f))
    {
      // A background is what the wash under the pointer is drawn on.
      ui_set_next_background_color(v4f32(0, 0, 0, 0));
      box = ui_build_box_from_stringf(UI_BoxFlag_MouseClickable|UI_BoxFlag_KeyboardClickable|UI_BoxFlag_ClickToFocus|UI_BoxFlag_DrawSideLeft|
                                      UI_BoxFlag_DisableFocusBorder|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawBackground|(!!editing*UI_BoxFlag_Clip), "###row");
    }
    UI_Parent(box)
    {
      for EachIndex(i, row->depth)
      {
        ui_set_next_flags(UI_BoxFlag_DrawSideLeft);
        ui_spacer(ui_em(1.f, 1.f));
      }
      F32 opener = floor_f32(size*2.f);
      if(row->opens) UI_PrefWidth(ui_px(opener, 1.f)) UI_Flags(UI_BoxFlag_DrawSideLeft) UI_Focus(UI_FocusKind_Off)
      { result.opens = ui_pressed(ui_expanderf(row->open, "expander")); }
      else if(row->depth != 0) UI_Focus(UI_FocusKind_Off) { ui_set_next_flags(UI_BoxFlag_DrawSideLeft); ui_spacer(ui_px(opener, 1.f)); }
      else { ui_spacer(ui_em(1.f, 1.f)); }

      //- What it is.
      if(row->control == UIShell_ListControl_Action)
      {
        UI_Flags(row->refused ? UI_BoxFlag_Disabled : 0) UI_FocusHot(UI_FocusKind_Off)
        { result.runs = ui_clicked(ui_buttonf("%S###action", row->action)); }
      }
      else
      {
        UI_Box *texts = &ui_nil_box;
        UI_WidthFill UI_ChildLayoutAxis(Axis2_Y) { texts = ui_build_box_from_stringf(0, "texts"); }
        UI_Parent(texts) UI_Padding(ui_em(3.f, 0.f)) UI_WidthFill UI_HeightFill
        {
          DR_FStrList label = {0};
          if(row->icon != 0)
          {
            uishell_list_row_text(&label, icons, RD_FontSlot_Icons, size, str8_lit("weak"), rd_icon_kind_text_table[row->icon]);
            uishell_list_row_text(&label, font, RD_FontSlot_Main, size, str8_zero(), str8_lit("  "));
          }
          uishell_list_row_text(&label, font, RD_FontSlot_Main, size, str8_zero(), row->label);
          if(row->detail.size != 0)
          {
            uishell_list_row_text(&label, font, RD_FontSlot_Main, size, str8_zero(), str8_lit("  "));
            uishell_list_row_text(&label, font, RD_FontSlot_Main, size*0.9f, str8_lit("weak"), row->detail);
          }
          UI_Row { uishell_list_row_mark(ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero()), &label, row->query); }
          if(row->about.size != 0 && height > size*3.5f) UI_Row
          {
            DR_FStrList about = {0};
            uishell_list_row_text(&about, font, RD_FontSlot_Main, size*0.85f, str8_lit("weak"), row->about);
            UI_FontSize(size*0.85f) { uishell_list_row_mark(ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero()), &about, row->query); }
          }
        }
      }

      //- Its value, or the field it is typed in.
      if(editing)
      {
        RD_CellParams field = {0};
        field.flags = RD_CellFlag_Border|RD_CellFlag_InRow|(!!row->code*RD_CellFlag_CodeContents);
        field.cursor = row->field.cursor;
        field.mark = row->field.mark;
        field.edit_buffer = row->field.buffer;
        field.edit_buffer_size = row->field.capacity;
        field.edit_string_size_out = row->field.size;
        UI_PrefWidth(ui_px(floor_f32(dim_2f32(outer->rect).x*0.5f), 1.f)) RD_Font(row->code ? RD_FontSlot_Code : RD_FontSlot_Main)
        {
          if(tall) UI_Column UI_Padding(ui_em(1, 0)) UI_PrefHeight(ui_em(3.f, 1.f)) UI_CornerRadius(size*0.5f) { result.field = rd_cell(&field, str8_lit("###field")).box->key; }
          else { result.field = rd_cell(&field, str8_lit("###field")).box->key; }
        }
        ui_spacer(ui_em(1.f, 1.f));
      }
      else if(sets) UI_FocusHot(UI_FocusKind_Off)
      {
        if(row->from.size != 0) { result.here = uishell_list_row_from(row, height > size*3.5f); }
        if(row->value.size != 0)
        {
          DR_FStrList value = {0};
          if(row->code) RD_Font(RD_FontSlot_Code) { value = rd_fstrs_from_code_string(arena, 1, 0, ui_color_from_name(str8_lit("text")), row->value); }
          else { uishell_list_row_text(&value, font, RD_FontSlot_Main, size, str8_lit("weak"), row->value); }
          ui_spacer(ui_em(0.5f, 1.f));
          ui_set_next_pref_width(ui_text_dim(size*0.5f, 1.f));
          uishell_list_row_mark(ui_build_box_from_key(UI_BoxFlag_DrawText, ui_key_zero()), &value, row->query);
        }
        else if(row->control == UIShell_ListControl_Text)
        { result.edits = uishell_list_row_button(RD_IconKind_Pencil, str8_lit("edit"), str8_zero()); }
        if(row->reverts && uishell_list_row_button(RD_IconKind_Undo, str8_lit("revert"), str8_lit("Revert To Default"))) { result.reverts = 1; }
        if(row->writes_code_default && uishell_list_row_button(RD_IconKind_Save, str8_lit("write_code_default"), str8_lit("Write To Source As New Default")))
        { result.writes_code_default = 1; }
        ui_spacer(ui_em(1.f, 1.f));
        if(row->control == UIShell_ListControl_Switch || row->control == UIShell_ListControl_Slider)
        {
          F32 control = ceil_f32(size*1.75f), pad = ceil_f32((height - control)/2.f);
          UI_TagF("weak") UI_PrefWidth(ui_children_sum(1.f)) UI_HeightFill UI_Column UI_Padding(ui_px(pad, 1.f)) UI_Row
            UI_PrefHeight(ui_px(control, 1.f)) UI_CornerRadius(floor_f32(control/2.f - 1.f))
          {
            if(row->control == UIShell_ListControl_Switch)
            {
              result.moves = uishell_list_row_switch(box->key, row->along != 0, control);
              if(result.moves) { result.along = row->along == 0; }
            }
            else UI_PrefWidth(ui_px(floor_f32(dim_2f32(outer->rect).x*(uishell_list_row_offers_here(row) ? 0.2f : 0.3f)), 0.f))
            {
              result.along = uishell_list_row_slider(row->along, control);
              result.moves = result.along != row->along;
            }
          }
          ui_spacer(ui_em(1.f, 1.f));
        }
      }

      if(row->opens_apart) UI_FocusHot(UI_FocusKind_Off)
      {
        result.opens_apart = uishell_list_row_button(RD_IconKind_Window, str8_lit("open_apart"), str8_lit("Open in a New Workspace"));
        ui_spacer(ui_em(1.f, 1.f));
      }

      if(row->bindings.size != 0) UI_TagF("weak") RD_Font(RD_FontSlot_Main) UI_PermissionFlags(UI_PermissionFlag_Clicks)
        UI_PrefWidth(ui_children_sum(1)) UI_Column UI_Padding(ui_px(height*0.2f, 1.f)) UI_HeightFill
        UI_PrefWidth(ui_children_sum(1)) UI_Row UI_Padding(ui_em(1.f, 1.f))
      { rd_cmd_binding_buttons(row->bindings, row->query, 1); }
    }
    result.row = ui_signal_from_box(box);
  }
  return result;
}
