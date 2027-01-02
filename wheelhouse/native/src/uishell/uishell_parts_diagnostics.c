// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The page parts (uishell_parts.c), headless: a sample page that uses every
// part, driven by the UI events the window sends. With
// --page_parts_screenshots:DIR it writes the page as PPMs, light and dark,
// at a narrow and a wide pane.

global String8 uishell_parts_diag_screenshots_dir;

typedef struct UIShell_PartsSample UIShell_PartsSample;
struct UIShell_PartsSample
{
  UIShell_TextBox brief;
  U64 tile;
  B32 menu_open;
  U64 reach;
  U64 menu_clicks;
};

#define UISHELL_PARTS_SAMPLE_LINES 4

// Every part on one page, as a page a person fills in would use them.
internal void
uishell_parts_sample(UIShell_PartsSample *st, Rng2F32 rect, Arena *scratch)
{
  UIShell_Look look = uishell_look();
  Vec2F32 dim = dim_2f32(rect);
  UI_Box *root = &ui_nil_box;
  UI_FixedWidth(dim.x) UI_FixedHeight(dim.y) UI_BackgroundColor(look.background)
  {
    root = ui_build_box_from_string(UI_BoxFlag_Clip|UI_BoxFlag_DrawBackground, str8_lit("parts_sample"));
  }
  F32 dock_h = look.control_h + 2*look.space_s + look.space_s;
  UIShell_Page page = uishell_page(&look, r2f32p(0, 0, dim.x, dim.y), dock_h);
  F32 x0 = page.column.x0, w = dim_2f32(page.column).x, y = page.column.y0;

  UI_Parent(root) UI_Rect(r2f32p(x0, y, x0 + w, y + look.line*1.6f)) UI_FontSize(look.size*1.5f) UI_TextPadding(0)
  {
    ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "Chart a survey###parts_title");
  }
  y += look.line*1.6f + look.space_s;
  UI_Parent(root) UI_Rect(r2f32p(x0, y, x0 + w, y + look.line)) UI_TextColor(look.muted) UI_TextPadding(0)
  {
    ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "Choose what to sound.###parts_lede");
  }
  y += look.line + look.space_l;

  //- Tiles: two across when there is room for them.
  {
    String8 titles[] = {str8_lit("One reach"), str8_lit("The whole harbour"), str8_lit("Check a mark"), str8_lit("Last survey again")};
    String8 lines[] = {str8_lit("A single pass, soundings only"), str8_lit("Every berth, with a report"),
                       str8_lit("One buoy or wreck against the chart"), str8_lit("Repeat it, with today's tide")};
    U64 across = w >= look.px*24 ? 2 : 1;
    F32 tile_w = floor_f32((w - (across - 1)*look.space_s)/across), tile_h = uishell_tile_height(&look);
    for EachElement(i, titles)
    {
      F32 tx = x0 + (i % across)*(tile_w + look.space_s), ty = y + (i / across)*(tile_h + look.space_s);
      UI_Parent(root) if(uishell_tile(&look, r2f32p(tx, ty, tx + tile_w, ty + tile_h), titles[i], lines[i],
                                      push_str8f(scratch, "parts_tile_%llu", (unsigned long long)i), st->tile == i)) { st->tile = i; }
    }
    y += ((ArrayCount(titles) + across - 1)/across)*(tile_h + look.space_s) - look.space_s + look.space_l;
  }

  //- A card holding a text box, its chips and the primary button.
  UIShell_TextBoxParams params = {
    .id = str8_lit("parts_brief"),
    .focus = uishell_card_key(root, str8_lit("parts_brief")),
    .width = w - 2*look.space_m,
    .max_lines = UISHELL_PARTS_SAMPLE_LINES,
    .placeholder = str8_lit("What should the survey find?"),
  };
  UIShell_TextBoxFrame field = uishell_text_box_keys(&look, &st->brief, &params, scratch);
  F32 card_h = look.space_m + field.height + look.space_s + look.control_h + look.space_s;
  Rng2F32 card_rect = r2f32p(x0, y, x0 + w, y + card_h);
  String8 reaches[] = {str8_lit("East reach"), str8_lit("North reach"), str8_lit("Harbour mouth")};
  String8 counts[] = {str8_lit("12 soundings"), str8_lit("4 soundings"), str8_lit("Not charted yet")};
  F32 chip_x = look.space_s, chip_y = look.space_m + field.height + look.space_s;
  // The chip after it leaves room for the longest it can say.
  F32 reach_w = uishell_chip_width(&look, reaches[st->reach]), reach_most = 0;
  for EachElement(i, reaches) { reach_most = Max(reach_most, uishell_chip_width(&look, reaches[i])); }
  //- The chip's menu, built before the card so it draws over it.
  if(st->menu_open)
  {
    F32 menu_w = Min(w, look.px*20), menu_h = uishell_menu_height(&look, ArrayCount(reaches), 1);
    Rng2F32 chip_rect = r2f32p(x0 + chip_x, y + chip_y, x0 + chip_x + reach_w, y + chip_y + look.control_h);
    UI_Box *menu = uishell_menu(&look, root, uishell_menu_rect(&look, chip_rect, menu_w, menu_h, 0), str8_lit("parts_reach"));
    F32 row_y = look.space_xs;
    for EachElement(i, reaches)
    {
      if(i == 2) { uishell_menu_rule(&look, menu, &row_y, str8_lit("parts_reach")); }
      UIShell_MenuRow row = {.label = reaches[i], .aside = counts[i], .selected = st->reach == i, .dimmed = i == 2};
      if(uishell_menu_row(&look, menu, &row_y, &row, push_str8f(scratch, "parts_reach_%llu", (unsigned long long)i)))
      {
        st->reach = i;
        st->menu_open = 0;
        st->menu_clicks += 1;
      }
    }
  }
  UI_Box *card = uishell_card(&look, root, card_rect, look.surface, str8_lit("parts_brief"), 1);
  UI_Parent(card)
  {
    uishell_text_box_build(&look, &st->brief, &field, r2f32p(look.space_m, look.space_m, look.space_m + params.width, look.space_m + field.height));
    if(uishell_chip(&look, r2f32p(chip_x, chip_y, chip_x + reach_w, chip_y + look.control_h), reaches[st->reach], str8_lit("parts_reach"), st->menu_open))
    {
      st->menu_open = !st->menu_open;
    }
    F32 tide_x = chip_x + reach_most + look.space_xs;
    uishell_chip(&look, r2f32p(tide_x, chip_y, tide_x + uishell_chip_width(&look, str8_lit("Low tide")), chip_y + look.control_h),
                 str8_lit("Low tide"), str8_lit("parts_tide"), 0);
    String8 send = str8_lit("Send");
    F32 send_w = uishell_button_width(&look, send);
    uishell_button_primary(&look, r2f32p(w - look.space_s - send_w, chip_y, w - look.space_s, chip_y + look.control_h), send, str8_lit("parts_go"), st->brief.size == 0);
  }

  //- The dock: a card at the page's foot with a quiet and a primary button.
  {
    String8 start = str8_lit("Start survey"), cancel = str8_lit("Cancel");
    F32 start_w = uishell_button_width(&look, start), cancel_w = uishell_button_width(&look, cancel);
    Rng2F32 dock = r2f32p(page.dock.x0, page.dock.y0, page.dock.x1, page.dock.y1 - look.space_s);
    UI_Box *bar = uishell_card(&look, root, dock, look.surface, str8_lit("parts_dock"), 0);
    F32 dw = dim_2f32(dock).x, by = floor_f32((dim_2f32(dock).y - look.control_h)/2), bx = dw - look.space_s - start_w;
    UI_Parent(bar) UI_Rect(r2f32p(look.space_m, 0, dw/2, dim_2f32(dock).y)) UI_TextColor(look.muted) UI_TextPadding(0)
    {
      ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "Draft saved###parts_dock_note");
    }
    UI_Parent(bar) uishell_button_primary(&look, r2f32p(bx, by, bx + start_w, by + look.control_h), start, str8_lit("parts_start"), 0);
    bx -= look.space_xs + cancel_w;
    UI_Parent(bar) uishell_button_quiet(&look, r2f32p(bx, by, bx + cancel_w, by + look.control_h), cancel, str8_lit("parts_cancel"));
  }
}

typedef struct UIShell_PartsDiag UIShell_PartsDiag;
struct UIShell_PartsDiag
{
  RD_WindowState *ws;
  UI_Theme *theme;
  Rng2F32 rect;
  Vec2F32 mouse;
  UI_AnimationInfo animation;
  UIShell_PartsSample sample;
  Arena *arena;
  F32 font_size;
  // The display scale text is drawn at; 0 is the window's own.
  F32 scale;
};

internal void
uishell_parts_diag_frame(UIShell_PartsDiag *d, UI_EventList *events)
{
  UI_EventList none = {0};
  Temp scratch = scratch_begin(&d->arena, 1);
  ui_begin_build(d->ws->os, events ? events : &none, &d->ws->ui->icon_info, d->theme, &d->animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  if(d->scale > 0) { dr_set_raster_scale(d->scale); }
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(d->font_size)
  {
    uishell_parts_sample(&d->sample, d->rect, scratch.arena);
  }
  ui_end_build();
  scratch_end(scratch);
}

internal void
uishell_parts_diag_frames(UIShell_PartsDiag *d, U32 count)
{
  for(U32 i = 0; i < count; i += 1) { uishell_parts_diag_frame(d, 0); }
}

internal void
uishell_parts_diag_event(UIShell_PartsDiag *d, UI_Event event)
{
  UI_EventNode node = {.v = event};
  UI_EventList events = {&node, &node, 1};
  uishell_parts_diag_frame(d, &events);
}

internal void
uishell_parts_diag_click(UIShell_PartsDiag *d, Vec2F32 at)
{
  d->mouse = at;
  uishell_parts_diag_frame(d, 0);
  uishell_parts_diag_event(d, (UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = at});
  uishell_parts_diag_event(d, (UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = at});
  uishell_parts_diag_frames(d, 2);
}

internal UI_Box *
uishell_parts_diag_box(String8 id)
{
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(ui_key_match(b->key, ui_key_from_string(b->parent->key, id))) { return b; }
  }
  return &ui_nil_box;
}

internal UI_Box *
uishell_parts_diag_text(String8 text)
{
  for(UI_Box *b = ui_state->root; !ui_box_is_nil(b); b = ui_box_rec_df_pre(b, ui_state->root).next)
  {
    if(str8_match(ui_display_part_from_key_string(b->string), text, 0)) { return b; }
  }
  return &ui_nil_box;
}

internal B32
uishell_parts_diag_same_color(Vec4F32 a, Vec4F32 b)
{
  return abs_f32(a.x - b.x) + abs_f32(a.y - b.y) + abs_f32(a.z - b.z) + abs_f32(a.w - b.w) < 0.001f;
}

////////////////////////////////
//~ What any page is held to: its labels fit, and it holds still

#define PartsCheck(condition, label) do { if(!(condition)) { fprintf(stderr, "FAIL page parts: %s (line %d)\n", label, __LINE__); failures++; } \
                                          else { fprintf(stderr, "PASS page parts: %s\n", label); } } while(0)

// Sets this device's own `name`; an empty value takes it away.
internal void
uishell_look_diag_set(String8 name, String8 value)
{
  rd_device_setting_write(rd_user_cfg(), name, value);
}

typedef struct UIShell_LookDiagPanel UIShell_LookDiagPanel;
struct UIShell_LookDiagPanel
{
  Rng2F32 rect;
  // Read back from one picture, so they compare with each other: backends
  // differ in how they encode it.
  Vec4F32 corner;
  Vec4F32 middle;
  Vec4F32 outside;
};

// The workspace's panel area as the next frame draws it, with `panel`'s
// content all one colour out to its corners.
internal UIShell_LookDiagPanel
uishell_look_diag_panel(Temp scratch, RD_WindowState *ws, CFG_Node *owner, RD_PanelAddress panel, Vec4F32 content)
{
  UIShell_LookDiagPanel result = {0};
  Vec2S32 size = v2s32(1000, 480);
  uishell_tab_list_frames(scratch, ws, cfg_node_from_id(ws->cfg_id), owner, 2, v2f32(-100, -100), (UI_Event){0});
  UI_Box *box = ui_box_from_key(ui_key_from_stringf(rd_panel_ui_key(panel), "panel_box"));
  if(ui_box_is_nil(box)) { return result; }
  result.rect = box->rect;
  box->flags |= UI_BoxFlag_DrawBackground;
  box->background_color = content;
  DR_Bucket *bucket = dr_bucket_make();
  DR_BucketScope(bucket) { uishell_rt_diag_draw_boxes(ui_state->root); }
  R_Readback rb = r_pass_list_readback(scratch.arena, size, &bucket->passes);
  if(rb.data.size < (U64)size.x*size.y*4) { return result; }
  Vec2F32 at[] = {add_2f32(result.rect.p0, v2f32(2, 2)), center_2f32(result.rect),
    v2f32(Max(0, result.rect.x0 - 2), center_2f32(result.rect).y)};
  Vec4F32 *out[] = {&result.corner, &result.middle, &result.outside};
  for EachElement(i, at)
  {
    U8 *p = rb.data.str + ((U64)at[i].y*size.x + (U64)at[i].x)*4;
    *out[i] = v4f32(p[2]/255.f, p[1]/255.f, p[0]/255.f, 1);
  }
  return result;
}

// The window's shape, from a theme with cards and one with flush panels,
// switched between frames.
internal U32
uishell_look_diagnostics(RD_WindowState *ws)
{
  U32 failures = 0;
  Temp scratch = scratch_begin(0, 0);
  UI_State *saved_ui = ui_state, *test_ui = ui_state_alloc();
  ui_select_state(test_ui);
  // What is behind the window is drawn with the window, which this is not.
  UIShell_Behind *saved_behind = uishell_behind;
  uishell_behind = 0;
  String8 names[] = {str8_lit("theme"), str8_lit("panel_gap")};
  String8 saved[ArrayCount(names)];
  for EachElement(i, names)
  {
    saved[i] = push_str8_copy(scratch.arena, rd_device_setting(rd_user_cfg(), names[i]));
    uishell_look_diag_set(names[i], str8_zero());
  }
  uishell_theme_follow(str8_lit("Default (Dark)"));
  CFG_Node *owner = cfg_node_new(rd_state->cfg, cfg_node_from_id(ws->cfg_id), str8_lit("workspace"));
  RD_PanelAddress left = rd_fixture_leaf(rd_fixture_owner(owner));
  rd_fixture_view(left, str8_lit("text"), str8_zero(), 1);
  rd_panel_focus_mark(left);
  Vec4F32 content = v4f32(1, 0, 0, 1);
  UIShell_RegsScope(.window = ws->cfg_id)
  {
    UIShell_LookDiagPanel lone = uishell_look_diag_panel(scratch, ws, owner, left, content);
    Rng2F32 area = r2f32p(0, 0, 1000, 480);
    PartsCheck(MemoryMatchStruct(&lone.rect, &area) && uishell_parts_diag_same_color(lone.corner, content),
               "Cards: a panel alone fills its area to the corners");

    RD_PanelAddress right = rd_fixture_split(left, Dir2_Right);
    rd_fixture_view(right, str8_lit("text"), str8_zero(), 1);
    UIShell_LookDiagPanel a = uishell_look_diag_panel(scratch, ws, owner, left, content), b = uishell_look_diag_panel(scratch, ws, owner, right, content);
    PartsCheck(rd_panel_inset_px(12) > 0 && b.rect.x0 - a.rect.x1 == 2*rd_panel_inset_px(12), "Cards: panels stand the theme's gap apart");
    PartsCheck(length_3f32(sub_3f32(a.corner.xyz, a.outside.xyz)) < 0.02f && uishell_parts_diag_same_color(a.middle, content),
               "Cards: the ground shows through a panel's corner, over its content");

    uishell_look_diag_set(str8_lit("panel_gap"), str8_lit("0"));
    a = uishell_look_diag_panel(scratch, ws, owner, left, content); b = uishell_look_diag_panel(scratch, ws, owner, right, content);
    PartsCheck(a.rect.x1 == b.rect.x0 && !uishell_parts_diag_same_color(a.corner, content), "a person's own gap wins over the theme's, which keeps the rest");
    uishell_look_diag_set(str8_lit("panel_gap"), str8_zero());

    uishell_flush_theme_use();
    a = uishell_look_diag_panel(scratch, ws, owner, left, content); b = uishell_look_diag_panel(scratch, ws, owner, right, content);
    PartsCheck(a.rect.x1 == b.rect.x0 && uishell_parts_diag_same_color(a.corner, content), "Flush, from the next frame: panels meet, with square corners");
  }
  for EachElement(i, names) { uishell_look_diag_set(names[i], saved[i]); }
  uishell_behind = saved_behind;
  uishell_themes_read();
  uishell_theme_follow(rd_window_theme_name_from_settings());

  //- The ground, from the theme or made from its background.
  {
    RD_ThemeColor color = {str8_lit("ground background"), 0x00ff00ff};
    RD_ThemeColorArray own = {&color, 1};
    String8 themes[] = {str8_lit("Default (Dark)"), str8_lit("Default (Light)")};
    B32 made = 1, kept = 1;
    for EachElement(i, themes) for(U32 given = 0; given < 2; given += 1)
    {
      UI_Theme *theme = rd_theme_from_name_and_colors(themes[i], given ? own : (RD_ThemeColorArray){0}, 1);
      UI_IconInfo icons = ws->ui->icon_info;
      UI_AnimationInfo animation = {0};
      UI_EventList events = {0};
      UI_State *theme_ui = ui_state_alloc();
      ui_select_state(theme_ui);
      ui_begin_build(ws->os, &events, &icons, theme, &animation, 1.f/60, 1.f/60);
      Vec4F32 ground = uishell_look_theme_color(str8_lit("ground"), str8_lit("background")), background = ui_color_from_name(str8_lit("background")), title_bar = {0};
      UI_TagF("ground") UI_TagF("menu_bar") { title_bar = ui_color_from_name(str8_lit("background")); }
      ui_end_build();
      ui_select_state(test_ui);
      ui_state_release(theme_ui);
      if(given) { kept &= uishell_parts_diag_same_color(title_bar, ground) && uishell_parts_diag_same_color(ground, v4f32(0, 1, 0, 1)); }
      else { made &= uishell_parts_diag_same_color(title_bar, ground) && uishell_look_contrast(ground, background) >= 1.05f && uishell_look_contrast(ground, background) < 1.3f; }
    }
    PartsCheck(made, "a theme with no ground gets one a step from its background");
    PartsCheck(kept, "a theme's own ground is used, under the title bar too");
  }
  cfg_node_release(rd_state->cfg, owner);
  ui_select_state(saved_ui);
  ui_state_release(test_ui);
  scratch_end(scratch);
  return failures;
}

// A whole page of `lines` lines, which scrolls once they are taller.
internal void
uishell_parts_diag_page(UIShell_PartsDiag *d, U32 lines, UIShell_PageFocus *focus, UI_Event *event)
{
  Temp scratch = scratch_begin(&d->arena, 1);
  UI_EventNode node = {0};
  UI_EventList events = {0};
  if(event) { node.v = *event; events = (UI_EventList){&node, &node, 1}; }
  ui_begin_build(d->ws->os, &events, &d->ws->ui->icon_info, d->theme, &d->animation, 1.f/60, 1.f/60);
  ui_state->mouse = d->mouse;
  ui_state->root->fixed_size = dim_2f32(d->rect);
  UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(d->font_size)
  {
    UIShell_Look look = uishell_look();
    Vec2F32 dim = dim_2f32(d->rect);
    UI_Box *root = uishell_page_begin(&look, dim, str8_lit("long"));
    Rng2F32 column = uishell_page(&look, r2f32p(0, 0, dim.x, dim.y), 0).column;
    F32 y = column.y0;
    for(U32 i = 0; i < lines; i += 1)
    {
      y += uishell_text(&look, root, v2f32(column.x0, y), dim_2f32(column).x, push_str8f(scratch.arena, "Sounding %u, east reach", i), look.text,
                        push_str8f(scratch.arena, "long_%u", i), 0);
    }
    uishell_page_end(&look, root, focus, y + look.space_l);
  }
  ui_end_build();
  scratch_end(scratch);
}

// The page's scroll bar, if it was built this frame.
internal UI_Box *
uishell_parts_diag_bar(void)
{
  UI_Box *page = uishell_parts_diag_box(str8_lit("###long_page"));
  UI_Box *bar = ui_box_from_key(ui_key_from_stringf(page->key, "scroll_region_bar_%i", Axis2_Y));
  return ui_box_is_nil(bar) || bar->last_touched_build_index + 1 < ui_state->build_index ? &ui_nil_box : bar;
}

// A page taller than its pane has the scroll bar, which can be dragged, and
// its text is where it was without one.
internal U32
uishell_page_scroll_diagnostics(UIShell_PartsDiag *d)
{
  U32 failures = 0;
  Rng2F32 full = d->rect;
  UI_ScrollBarStyle style = ui_active_scroll_bar_style();
  UI_AnimationInfo animation = d->animation;
  d->animation.scroll_animation_rate = 1;
  UIShell_PageFocus focus = {0};
  d->rect = r2f32p(0, 0, 420, 400), d->scale = 1, d->font_size = 12, d->mouse = v2f32(-100, -100);
  struct { UI_ScrollBarStyle style; char *name; } styles[] = {{UI_ScrollBarStyle_Overlay, "thin"}, {UI_ScrollBarStyle_Classic, "classic"}};
  struct { char *theme; char *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
  for EachElement(s, styles)
  {
    Temp scratch = scratch_begin(&d->arena, 1);
    ui_set_active_scroll_bar_style(styles[s].style);
    d->theme = rd_theme_from_name_and_colors(str8_cstring(themes[0].theme), (RD_ThemeColorArray){0}, 1);
    for(U32 i = 0; i < 3; i += 1) { uishell_parts_diag_page(d, 4, &focus, 0); }
    B32 none = ui_box_is_nil(uishell_parts_diag_bar());
    Rng2F32 first = uishell_parts_diag_text(str8_lit("Sounding 0, east reach"))->rect;
    for(U32 i = 0; i < 3; i += 1) { uishell_parts_diag_page(d, 80, &focus, 0); }
    UI_Box *bar = uishell_parts_diag_bar(), *thumb = uishell_parts_diag_box(str8_lit("##_scroller_1"));
    PartsCheck(none && !ui_box_is_nil(bar) && !ui_box_is_nil(thumb) && bar->rect.x1 > d->rect.x1 - 3*d->font_size,
               push_str8f(scratch.arena, "%s bar: a page has one at its edge only when it is taller than its pane", styles[s].name).str);
    Rng2F32 with = uishell_parts_diag_text(str8_lit("Sounding 0, east reach"))->rect;
    PartsCheck(MemoryMatchStruct(&first, &with), push_str8f(scratch.arena, "%s bar: no text moves when it comes", styles[s].name).str);
    for EachElement(t, themes)
    {
      d->theme = rd_theme_from_name_and_colors(str8_cstring(themes[t].theme), (RD_ThemeColorArray){0}, 1);
      for(U32 i = 0; i < 30; i += 1) { uishell_parts_diag_page(d, 80, &focus, 0); }
      if(uishell_parts_diag_screenshots_dir.size)
      {
        String8 path = push_str8f(scratch.arena, "%S/scroll-%s-%s.ppm", uishell_parts_diag_screenshots_dir, styles[s].name, themes[t].name);
        PartsCheck(uishell_diag_screenshot(d->rect, ui_state->root, path), "the scrolled page reads back as a screenshot");
      }
    }
    thumb = uishell_parts_diag_box(str8_lit("##_scroller_1"));
    Vec2F32 from = center_2f32(thumb->rect), to = v2f32(from.x, d->rect.y1);
    F32 top = thumb->rect.y0;
    d->mouse = from;
    uishell_parts_diag_page(d, 80, &focus, 0);
    uishell_parts_diag_page(d, 80, &focus, &(UI_Event){.kind = UI_EventKind_Press, .key = WM_Key_LeftMouseButton, .pos = from});
    d->mouse = to;
    uishell_parts_diag_page(d, 80, &focus, 0);
    uishell_parts_diag_page(d, 80, &focus, &(UI_Event){.kind = UI_EventKind_Release, .key = WM_Key_LeftMouseButton, .pos = to});
    for(U32 i = 0; i < 3; i += 1) { uishell_parts_diag_page(d, 80, &focus, 0); }
    UI_Box *page = uishell_parts_diag_box(str8_lit("###long_page"));
    F32 end = page->view_bounds.y - page->fixed_size.y;
    PartsCheck(abs_f32(page->view_off.y - end) < 2 && uishell_parts_diag_box(str8_lit("##_scroller_1"))->rect.y0 > top,
               push_str8f(scratch.arena, "%s bar: dragged to the foot, the page is at its end", styles[s].name).str);
    for(U32 i = 0; i < 4; i += 1) { uishell_parts_diag_page(d, 4, &focus, 0); }
    PartsCheck(ui_box_is_nil(uishell_parts_diag_bar()), push_str8f(scratch.arena, "%s bar: and it goes with the length", styles[s].name).str);
    d->mouse = v2f32(-100, -100);
    scratch_end(scratch);
  }
  ui_set_active_scroll_bar_style(style);
  d->animation = animation;
  d->rect = full;
  return failures;
}

internal B32
uishell_page_parts_diagnostics(RD_WindowState *ws)
{
  U32 failures = uishell_look_diagnostics(ws);
  Arena *arena = arena_alloc();
  UI_State *saved_ui = ui_state, *saved_window_ui = ws->ui, *test_ui = ui_state_alloc();
  ws->ui = test_ui;
  ui_select_state(test_ui);
  UIShell_PartsDiag diag = {0}, *d = &diag;
  d->ws = ws;
  d->arena = arena;
  d->theme = ws->theme;
  d->rect = r2f32p(0, 0, 720, 640);
  d->font_size = 12;
  uishell_parts_diag_frames(d, 2);

  PartsCheck(ui_corner_radius_fit(r2f32p(0, 0, 80, 24), 1e6f) == 12 && ui_corner_radius_fit(r2f32p(0, 0, 80, 24), 5) == 5,
             "a radius past half a box's height draws a pill, and a smaller one is kept");

  UI_Box *placeholder = uishell_parts_diag_box(str8_lit("###parts_brief_text_placeholder"));
  PartsCheck(!ui_box_is_nil(placeholder), "an empty text box shows its placeholder");
  if(!ui_box_is_nil(placeholder))
  {
    Rng2F32 card = uishell_parts_diag_box(str8_lit("###parts_brief_card"))->rect;
    uishell_parts_diag_click(d, center_2f32(placeholder->rect));
    uishell_parts_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit("Sound")});
    PartsCheck(str8_match(uishell_text_box_text(&d->sample.brief), str8_lit("Sound"), 0), "a text box takes the keys on a single click");
    // As the Paste command sends it: addressed to the text that has the edits.
    uishell_parts_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .flags = UI_EventFlag_Paste, .string = str8_lit("ings"), .edit_owner_key = ui_state->edit_owner_key.u64[0]});
    PartsCheck(str8_match(uishell_text_box_text(&d->sample.brief), str8_lit("Soundings"), 0), "and what is pasted");
    uishell_parts_diag_event(d, (UI_Event){.kind = UI_EventKind_Text, .string = str8_lit(
      " the east reach at low water, then the north reach, and mark every place the bar has moved since the last survey, "
      "with its depth then and now, so the new chart can show both; then do the same for the harbour mouth and the berths, "
      "and say which buoys need to move before the notice goes out to the pilots and the harbour master.")});
    uishell_parts_diag_frames(d, 2);
    Rng2F32 grown = uishell_parts_diag_box(str8_lit("###parts_brief_card"))->rect;
    PartsCheck(dim_2f32(grown).y > dim_2f32(card).y && !ui_box_is_nil(uishell_parts_diag_box(str8_lit("###parts_brief_text_line_1"))),
               "a text box wraps, and grows as it does");
    UIShell_Look look = {0};
    UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) { look = uishell_look(); }
    PartsCheck(dim_2f32(grown).y - dim_2f32(card).y <= (UISHELL_PARTS_SAMPLE_LINES - 1)*look.line + 0.5f, "it grows no taller than its most lines");
  }

  //- A dimmed row is still chosen by a click.
  UI_Box *chip = uishell_parts_diag_box(str8_lit("###parts_reach_chip"));
  if(!ui_box_is_nil(chip)) { uishell_parts_diag_click(d, center_2f32(chip->rect)); }
  UI_Box *dimmed = uishell_parts_diag_box(str8_lit("###parts_reach_2_row"));
  PartsCheck(d->sample.menu_open && !ui_box_is_nil(dimmed), "a chip opens its menu");
  if(!ui_box_is_nil(dimmed)) { uishell_parts_diag_click(d, center_2f32(dimmed->rect)); }
  PartsCheck(d->sample.reach == 2 && d->sample.menu_clicks == 1, "a dimmed row can still be chosen");

  //- The checks any page is held to, as the sample is filled in.
  {
    Rng2F32 full = d->rect;
    UIShell_PartsSample filled = d->sample;
    F32 widths[] = {420, 960}, scales[] = {1, 1.25f, 2}, sizes[] = {11, 12, 16, 20};
    U64 cut = 0, moved = 0;
    for EachElement(wi, widths) for EachElement(si, scales) for EachElement(zi, sizes)
    {
      Temp scratch = scratch_begin(&arena, 1);
      d->rect = r2f32p(0, 0, widths[wi], 900), d->scale = scales[si], d->font_size = sizes[zi];
      MemoryZeroStruct(&d->sample);
      uishell_parts_diag_frames(d, 2);
      UI_Box *root = uishell_parts_diag_box(str8_lit("parts_sample"));
      UIShell_Look look = {0};
      UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(d->font_size) { look = uishell_look(); }
      UIShell_DiagPlaces still = uishell_diag_places(scratch.arena, root);
      String8 clicks[] = {str8_lit("###parts_reach_chip"), str8_lit("###parts_reach_2_row"), str8_lit("###parts_tile_1_tile")};
      char *after[] = {"with its menu open", "with a choice made", "with a tile chosen"};
      for EachElement(i, clicks)
      {
        uishell_parts_diag_click(d, center_2f32(uishell_parts_diag_box(clicks[i])->rect));
        cut += uishell_diag_labels_cut(&look, root, after[i]);
        moved += uishell_diag_places_moved(still, root, &ui_nil_box, after[i]);
      }
      scratch_end(scratch);
    }
    PartsCheck(cut == 0, "no label is cut off while its row has room for it");
    PartsCheck(moved == 0, "a menu, a choice and a tile leave every other box where it was");
    d->rect = full;
    d->sample = filled;
    d->scale = 1;
    d->font_size = 12;
  }

  failures += uishell_page_scroll_diagnostics(d);

  //- The page, light and dark, narrow and wide, with its menu open.
  {
    struct { char *theme; char *name; } themes[] = {{"Default (Dark)", "dark"}, {"Default (Light)", "light"}};
    F32 widths[] = {420, 960};
    for EachElement(t, themes) for EachElement(wi, widths)
    {
      Temp scratch = scratch_begin(&arena, 1);
      d->theme = rd_theme_from_name_and_colors(str8_cstring(themes[t].theme), (RD_ThemeColorArray){0}, 1);
      d->rect = r2f32p(0, 0, widths[wi], 720);
      d->sample.menu_open = 1;
      d->sample.reach = 0;
      d->sample.tile = 1;
      d->mouse = v2f32(-100, -100);
      uishell_parts_diag_frames(d, 3);
      if(wi == 0)
      {
        UIShell_Look look = {0};
        UI_Font(rd_font_from_slot(RD_FontSlot_Main)) UI_FontSize(12) { look = uishell_look(); }
        char *theme = themes[t].name;
        B32 one_grey = 1;
        String8 secondary[] = {str8_lit("Choose what to sound."), str8_lit("A single pass, soundings only"), str8_lit("Draft saved"), str8_lit("4 soundings")};
        for EachElement(i, secondary) { one_grey &= uishell_parts_diag_same_color(uishell_parts_diag_text(secondary[i])->text_color, look.muted); }
        Vec4F32 dimmed_label = uishell_parts_diag_text(str8_lit("Harbour mouth"))->text_color;
        Vec4F32 dimmed_aside = uishell_parts_diag_text(str8_lit("Not charted yet"))->text_color;
        PartsCheck(one_grey && uishell_parts_diag_same_color(dimmed_label, dimmed_aside) && uishell_look_contrast(look.muted, look.surface) >= 4.5f,
                   push_str8f(scratch.arena, "%s: secondary text is one grey that reads on a card, and a dimmed row's aside is its label's", theme).str);
        Vec4F32 chip_label = uishell_parts_diag_text(str8_lit("Low tide"))->text_color;
        PartsCheck(chip_label.w >= 0.99f && uishell_look_contrast(chip_label, look.surface) >= 4.5f, push_str8f(scratch.arena, "%s: a chip's label reads on a card", theme).str);
        // An inactive panel's scrim leaves text some way to its own background
        // whichever of the two is light, in a terminal whose colors aren't the
        // theme's too.
        Vec4F32 grounds[] = {look.background, rgba_from_u32(0x1e1e1eff), rgba_from_u32(0xffffffff)};
        Vec4F32 inks[] = {look.text, rgba_from_u32(0xe5e5e5ff), rgba_from_u32(0x222222ff)};
        for EachElement(i, grounds)
        {
          Vec4F32 ground = i == 0 ? grounds[i] : linear_from_srgba(grounds[i]), ink = i == 0 ? inks[i] : linear_from_srgba(inks[i]);
          F32 before = uishell_look_contrast(ink, ground);
          F32 after = uishell_look_contrast(mix_4f32(ink, ground, uishell_look_fade_alpha(ground, look.text, 0.3f)), ground);
          PartsCheck(after > 0.3f*before && after < 0.85f*before,
                     push_str8f(scratch.arena, "%s: inactive text on ground %u is fainter and reads (%.1f to %.1f)", theme, (U32)i, before, after).str);
        }
        // A project's color shows on its card in the sidebar, whether the theme
        // is dark or light, and text still reads on it.
        UIShell_SidebarNode project = {.entity = {.kind = {(U8 *)"project", 7}, .id = {(U8 *)"harbour", 7}}};
        Vec4F32 tinted = uishell_sidebar_card_fill(project), tint = srgba_from_linear(tinted), plain = srgba_from_linear(ui_color_from_name(str8_lit("background")));
        F32 tint_step = length_3f32(v3f32(tint.x - plain.x, tint.y - plain.y, tint.z - plain.z));
        PartsCheck(tint_step >= 0.035f && tint_step < 0.2f && uishell_look_contrast(look.text, tinted) >= 3.f,
                   push_str8f(scratch.arena, "%s: a project's card shows its color (%.3f)", theme, tint_step).str);
        // What is selected stands out as far on a project's card as on the
        // sidebar, in the card's own color, and its text reads no worse.
        Vec4F32 accent = uishell_sidebar_card_accent(project), none = {0}, page = ui_color_from_name(str8_lit("background"));
        Vec4F32 on_page = uishell_selected_fill(page, none, 0), on_card = uishell_selected_fill(tinted, accent, 0);
        F32 page_step = abs_f32(uishell_look_lightness(on_page) - uishell_look_lightness(page));
        F32 card_step = abs_f32(uishell_look_lightness(on_card) - uishell_look_lightness(tinted));
        F32 strong_step = abs_f32(uishell_look_lightness(uishell_selected_fill(page, none, 1)) - uishell_look_lightness(page));
        PartsCheck(page_step >= 9.f && card_step >= 9.f && strong_step > page_step + 4.f,
                   push_str8f(scratch.arena, "%s: a selected row stands out on the sidebar (%.0f) and on a project's card (%.0f)", theme, page_step, card_step).str);
        F32 card_reads = uishell_look_contrast(look.text, tinted), selected_reads = uishell_look_contrast(uishell_selected_text(tinted, on_card), on_card);
        PartsCheck(selected_reads >= Min(4.5f, card_reads) - 0.01f,
                   push_str8f(scratch.arena, "%s: a selected row's text reads (%.1f, %.1f unselected)", theme, selected_reads, card_reads).str);
        // Nor does a picture that is black and white behind it hide it.
        UIShell_Slot busy = {.darkest = 0, .brightest = 1};
        UI_Fill behind = {&busy, page, uishell_fill_tint(&look, &busy, page, 0.3f), {{{0}}}};
        Vec4F32 seen = uishell_fill_seen(&behind, page), on_seen = uishell_selected_fill(seen, none, 0);
        B32 light = uishell_look_luminance(page) > 0.2f;
        F32 seen_step = (uishell_look_lightness(on_seen) - uishell_look_lightness(seen))*(light ? -1.f : 1.f);
        F32 seen_reads = uishell_look_contrast(uishell_selected_text(seen, on_seen), on_seen);
        PartsCheck(behind.tint < 1 && !MemoryMatchStruct(&seen, &page) && seen_step >= 9.f && seen_reads >= 4.49f,
                   push_str8f(scratch.arena, "%s: a selected row stands out over a busy picture (%.0f) and reads (%.1f)", theme, seen_step, seen_reads).str);
        UI_Box *start = uishell_parts_diag_box(str8_lit("###parts_start_button"));
        Vec4F32 card = uishell_parts_diag_box(str8_lit("###parts_dock_card"))->background_color;
        Vec4F32 fill = srgba_from_linear(start->background_color), under = srgba_from_linear(card);
        PartsCheck(uishell_look_contrast(start->text_color, start->background_color) >= 4.5f &&
                   length_3f32(v3f32(fill.x - under.x, fill.y - under.y, fill.z - under.z)) >= 0.25f,
                   push_str8f(scratch.arena, "%s: the primary button stands out from its card, with a label that reads", theme).str);
        UI_Box *tile = uishell_parts_diag_box(str8_lit("###parts_tile_0_tile")), *chosen = uishell_parts_diag_box(str8_lit("###parts_tile_1_tile"));
        UI_Box *brief = uishell_parts_diag_box(str8_lit("###parts_brief_card")), *edged[] = {tile, brief};
        B32 subtle = (chosen->flags & UI_BoxFlag_DrawBorder) && uishell_parts_diag_same_color(chosen->border_color, look.accent);
        for EachElement(i, edged)
        {
          F32 step = uishell_look_contrast(edged[i]->border_color, edged[i]->background_color);
          subtle &= (edged[i]->flags & UI_BoxFlag_DrawBorder) && step > (t == 0 ? 1.35f : 1.05f) && step < 1.6f;
        }
        PartsCheck(subtle, push_str8f(scratch.arena, "%s: a card and a tile have an edge near their fill, and a selected tile the accent", theme).str);
        UI_Box *menu = uishell_parts_diag_box(str8_lit("###parts_reach_menu"));
        Rng2F32 chip = uishell_parts_diag_box(str8_lit("###parts_reach_chip"))->rect;
        Vec4F32 surface = uishell_parts_diag_box(str8_lit("###parts_brief_card"))->background_color;
        PartsCheck(menu->background_color.w >= 0.99f && uishell_look_contrast(menu->background_color, look.background) >= 1.05f &&
                   uishell_look_contrast(menu->background_color, surface) >= 1.1f && uishell_look_contrast(menu->border_color, menu->background_color) >= 1.5f &&
                   (menu->flags & UI_BoxFlag_DrawBorder) && menu->rect.y0 - chip.y1 >= look.space_xs,
                   push_str8f(scratch.arena, "%s: a menu is an opaque surface apart from the page and a card, edged, a gap from its chip", theme).str);
      }
      if(uishell_parts_diag_screenshots_dir.size)
      {
        String8 path = push_str8f(scratch.arena, "%S/page-parts-%s-%s.ppm", uishell_parts_diag_screenshots_dir, themes[t].name, wi == 0 ? "narrow" : "wide");
        PartsCheck(uishell_diag_screenshot(d->rect, ui_state->root, path), "the page reads back as a screenshot");
      }
      scratch_end(scratch);
    }
  }

  fprintf(stderr, "page parts diagnostics %s (%u failures)\n", failures == 0 ? "passed" : "failed", failures);
  ws->ui = saved_window_ui;
  ui_select_state(saved_ui);
  arena_release(arena);
  return failures == 0;
}
#undef PartsCheck
