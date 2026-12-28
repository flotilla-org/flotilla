// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The tool strip (docs/design/subject-workspaces.md, "Tool strip"): a column
// of icons at the Visible Workspace's left edge. Its sections, top to bottom:
// the workspace's subject, its Workspace Layouts, its Views (every slot,
// placed or not), the related workspaces and the linked items its subject
// kind's `strip` lists. Each section shows as many items as its user setting
// says and scrolls the rest; the linked items take what is left. Dragging a
// divider resizes the section above it; dragging a View puts it in a panel.

typedef enum UIShell_StripSection
{
  UIShell_StripSection_Subject,
  UIShell_StripSection_Layouts,
  UIShell_StripSection_Views,
  UIShell_StripSection_Related,
  UIShell_StripSection_Linked,
  UIShell_StripSection_COUNT
}
UIShell_StripSection;

// The settings sizing each section, in items; the last section has none.
read_only global String8 uishell_tool_strip_size_settings[UIShell_StripSection_COUNT-1] =
{
  str8_lit_comp("tool_strip_subject_size"),
  str8_lit_comp("tool_strip_layouts_size"),
  str8_lit_comp("tool_strip_views_size"),
  str8_lit_comp("tool_strip_related_size"),
};

internal F32
uishell_tool_strip_item_height(void)
{
  return floor_f32(ui_top_font_size()*2.6f);
}

internal F32
uishell_tool_strip_divider_height(void)
{
  return floor_f32(ui_top_font_size()*0.6f);
}

// The most items a section's setting may ask for (its @range in uishell_meta.h).
#define UISHELL_TOOL_STRIP_SECTION_MAX 64

// A View's icon, by its slot's role.
read_only global struct { String8 role; RD_IconKind kind; } uishell_tool_strip_view_icons[] =
{
  {str8_lit_comp("shell"), RD_IconKind_Machine}, {str8_lit_comp("tui"), RD_IconKind_Window},
  {str8_lit_comp("agent"), RD_IconKind_Person}, {str8_lit_comp("files"), RD_IconKind_FolderClosedOutline},
  {str8_lit_comp("overview"), RD_IconKind_Thumbnails}, {str8_lit_comp("review"), RD_IconKind_Glasses},
  {str8_lit_comp("code"), RD_IconKind_Module},
};

internal String8
uishell_tool_strip_view_icon(UIShell_StripView *view)
{
  for(U64 i = 0; i < ArrayCount(uishell_tool_strip_view_icons); i++)
  {
    if(str8_match(view->role, uishell_tool_strip_view_icons[i].role, 0))
    { return rd_icon_kind_text_table[uishell_tool_strip_view_icons[i].kind]; }
  }
  return rd_icon_kind_text_table[RD_IconKind_FileOutline];
}

// One item: a flat button at `rect` (relative to its section), with `text`
// in the icon font or, for a layout's glyph or a literal icon, the main
// font. It hovers as the title bar's buttons do. A `marked` item (the chosen
// layout, the focused View) has a faint wash, one hover step over the strip;
// a `weak` one (not shown, not open, not found) is dimmed. A `tone`, when
// given, colours its text.
internal UI_Signal
uishell_tool_strip_item(Rng2F32 rect, String8 text, B32 icon_font, B32 marked, B32 weak, Vec4F32 *tone, UI_Key key)
{
  UI_Signal sig = {0};
  if(tone) { ui_set_next_text_color(*tone); }
  if(marked)
  {
    Vec4F32 wash = ui_color_from_name(str8_lit("hover"));
    wash.w *= rd_hover_alpha(wash, ui_color_from_name(str8_lit("background")), RD_HoverBrightnessStep);
    ui_set_next_background_color(wash);
  }
  UI_Rect(rect) UI_TextAlignment(UI_TextAlign_Center) UI_CornerRadius(ui_top_font_size()*0.25f)
    RD_Font(icon_font ? RD_FontSlot_Icons : RD_FontSlot_Main) UI_TagF("implicit") UI_TagF(weak ? "weak" : "")
  {
    UI_Box *box = ui_build_box_from_key(UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|
                                        UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                        UI_BoxFlag_DisableTextTrunc, key);
    ui_box_equip_display_string(box, text);
    sig = ui_signal_from_box(box);
  }
  return sig;
}

internal void
uishell_tool_strip_tooltip(UI_Signal sig, String8 text)
{
  if(ui_pointed_at(sig.box) && !ui_any_ctx_menu_is_open()) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_label(text);
  }
}

// How an entry's item looks: as a chip of its entity draws it, by what the
// core says that chip presents and its workspace's `state`, so the same for
// an entity the sidebar has no node for: the chip's glyph
// (uishell_sidebar_chip_glyph: its icon, or a workspace's mark while it is
// ended or opening) in the chip's text colour. A workspace not open (latent,
// or not in the catalog) is weak, as its row is, and its colour dimmed; a
// subject's chip isn't a workspace's, and isn't.
typedef struct UIShell_StripLook UIShell_StripLook;
struct UIShell_StripLook
{
  String8 glyph;
  B32 icon_font;
  B32 weak;
  Vec4F32 tone;
};

internal UIShell_StripLook
uishell_tool_strip_look(UIShell_StripEntry entry, uint32_t state)
{
  UIShell_StripLook look = {0};
  String8 kind = uishell_sidebar_string(entry.entity.kind);
  String8 icon = uishell_sidebar_icon(entry.icon, kind, &look.icon_font);
  look.glyph = uishell_sidebar_chip_glyph(icon, &look.icon_font, kind, entry.status, state);
  look.weak = state == WHEELHOUSE_LATENT && !uishell_sidebar_kind_is_subject(kind);
  UI_TagF(look.weak ? "weak" : "") { look.tone = uishell_sidebar_chip_text_color(kind, entry.status); }
  return look;
}

// The subject's own item, drawn as its chip by what its card presents. Its
// workspace is the one the strip is in, so live. A subject not in the catalog
// has no card: it takes its kind's icon, in the text colour.
internal UIShell_StripLook
uishell_tool_strip_subject_look(UIShell_SidebarState *state, WheelhouseEntity subject)
{
  UIShell_SidebarNode node = {0};
  uishell_sidebar_card_find(state, subject, &node);
  UIShell_StripEntry entry = {.entity = subject, .icon = uishell_sidebar_string(node.icon), .status = uishell_sidebar_string(node.status)};
  return uishell_tool_strip_look(entry, WHEELHOUSE_LIVE);
}

// An entity's item: its hover card opens beside the strip, and a click runs
// its primary action (opening its URL, or opening or showing its workspace).
internal void
uishell_tool_strip_entity(UIShell_SidebarState *state, Rng2F32 rect, UIShell_StripEntry entry, UI_Key key)
{
  WheelhouseEntity entity = entry.entity;
  UIShell_SidebarNode node = {0};
  U64 index = uishell_sidebar_card_find(state, entity, &node);
  B32 found = index != WHEELHOUSE_NONE;
  UIShell_StripLook look = uishell_tool_strip_look(entry, found ? node.state : WHEELHOUSE_LATENT);
  UI_Signal sig = uishell_tool_strip_item(rect, look.glyph, look.icon_font, 0, look.weak, &look.tone, key);
  if(!found)
  {
    uishell_tool_strip_tooltip(sig, uishell_sidebar_string(entity.id));
    return;
  }
  uishell_sidebar_card_source(state, node, sig, str8_zero(), 0);
  if(ui_clicked(sig)) { uishell_sidebar_card_queue_action(state, node, 0); }
}

// A View not shown, dragged from the strip, shows where it is dropped: in
// the panel, or beside it. The drop lands as the panels build, so it is
// shown as the strip next builds, before them.
internal void
uishell_tool_strip_drop(RD_PanelAddress destination, Dir2 direction, RD_ViewAddress previous_tab)
{
  RD_WindowState *ws = rd_window_state_from_cfg__existing(cfg_node_from_id(rd_state->drag_drop_regs->window));
  if(ws == &rd_nil_window_state || !ws->sidebar) { return; }
  ws->sidebar->strip_drop = 1;
  ws->sidebar->strip_drop_panel = destination;
  ws->sidebar->strip_drop_direction = direction;
  rd_request_frame();
}

internal void
uishell_tool_strip_drop_apply(RD_WindowState *ws, UIShell_SidebarState *state)
{
  if(!state->strip_drop) { return; }
  state->strip_drop = 0;
  CFG_Node *owner = cfg_node_from_id(state->strip_drag_owner);
  String8 key = str8(state->strip_drag_key, state->strip_drag_key_size);
  uishell_store_show_slot(owner, state->strip_drop_panel.id, key);
  if(state->strip_drop_direction == Dir2_Invalid) { return; }
  Temp scratch = scratch_begin(0, 0);
  UIShell_StripViews views = uishell_store_strip_views(scratch.arena, owner);
  for(U64 i = 0; i < views.count; i++)
  {
    if(!str8_match(views.v[i].key, key, 0) || views.v[i].view == &cfg_nil_node) { continue; }
    RD_ViewAddress shown = rd_view_address_from_cfg(views.v[i].view);
    uishell_cmd("split_panel", .window = ws->cfg_id, .dst_panel = state->strip_drop_panel, .panel = rd_panel_from_view(shown), .view = shown,
                .dir2 = state->strip_drop_direction);
  }
  scratch_end(scratch);
}

// A View's item drags as its tab does; one not shown drags as a View to create.
internal void
uishell_tool_strip_view_drag(RD_WindowState *ws, UI_Signal sig, CFG_Node *owner, UIShell_StripView *view)
{
  if(!ui_dragging(sig) || rd_drag_is_active() || length_2f32(ui_drag_delta()) <= UIShell_DragThresholdPT) { return; }
  if(view->view != &cfg_nil_node)
  {
    RD_ViewAddress address = rd_view_address_from_cfg(view->view);
    UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_view(address), .view = address, .tab = address)
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    return;
  }
  UIShell_SidebarState *state = ws->sidebar;
  if(!state || view->key.size > sizeof(state->strip_drag_key)) { return; }
  MemoryCopy(state->strip_drag_key, view->key.str, view->key.size);
  state->strip_drag_key_size = view->key.size;
  state->strip_drag_owner = owner->id;
  UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_nil_panel_address, .view = rd_nil_view_address, .tab = rd_nil_view_address)
  { rd_drag_begin(UIShell_ContextRegSlot_View); }
  rd_state->drag_drop_creation_name = str8_lit("tool_strip_slot");
  rd_state->drag_drop_commit = uishell_tool_strip_drop;
}

internal void
uishell_tool_strip_set_size(String8 name, F32 size)
{
  CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
  CFG_Node *node = cfg_node_child_from_string_or_alloc(rd_state->cfg, user, name);
  cfg_node_new_replacef(rd_state->cfg, node, "%.2f", size);
}

// A section's size, in items (fractions too, so it follows the pointer, and
// scales with the font), after dragging its divider `delta` pixels from
// where a section of `start` items ended; within the setting's range.
internal F32
uishell_tool_strip_size_from_drag(F32 start, F32 delta, F32 item_h)
{
  return Clamp(0.f, start + delta/item_h, (F32)UISHELL_TOOL_STRIP_SECTION_MAX);
}

// A section's fade: the strip's background colour (`user_data`), clear at
// the top and solid at the bottom, over items its edge cuts off or that wait
// below it.
internal UI_BOX_CUSTOM_DRAW(uishell_tool_strip_fade_draw)
{
  Vec4F32 solid = *(Vec4F32 *)user_data, clear = solid;
  clear.w = 0;
  R_Rect2DInst *inst = dr_rect(box->rect, solid, 0, 0, 0);
  inst->colors[Corner_00] = clear;
  inst->colors[Corner_10] = clear;
  inst->colors[Corner_01] = solid;
  inst->colors[Corner_11] = solid;
}

internal UI_Key
uishell_tool_strip_divider_key(UIShell_StripSection section)
{
  return ui_key_from_stringf(ui_key_zero(), "tool_strip_divider_%i", section);
}

// The divider below section `section`: dragging it resizes the section from
// the `shown` items it shows (fewer than its setting asks for when the
// window is short); a double click restores its default.
internal void
uishell_tool_strip_divider(Rng2F32 rect, UIShell_StripSection section, F32 size, F32 shown)
{
  UI_Rect(r2f32p(rect.x0+4, floor_f32((rect.y0+rect.y1)/2), rect.x1-4, floor_f32((rect.y0+rect.y1)/2)+1))
    UI_BackgroundColor(ui_color_from_name(str8_lit("border")))
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
  UI_Rect(rect)
  {
    ui_set_next_hover_cursor(WM_Cursor_UpDown);
    UI_Box *box = ui_build_box_from_key(UI_BoxFlag_Clickable, uishell_tool_strip_divider_key(section));
    UI_Signal sig = ui_signal_from_box(box);
    String8 name = uishell_tool_strip_size_settings[section];
    if(ui_double_clicked(sig))
    {
      ui_kill_action();
      CFG_Node *user = cfg_node_child_from_string(cfg_node_root(), str8_lit("user"));
      cfg_node_release(rd_state->cfg, cfg_node_child_from_string(user, name));
    }
    else if(ui_pressed(sig))
    {
      F32 start = Min(size, shown);
      ui_store_drag_struct(&start);
    }
  }
}

internal void
uishell_tool_strip_ui(RD_WindowState *ws, Rng2F32 rect, UIShell_ControlledSplit *split)
{
  UIShell_SidebarState *state = uishell_sidebar_init(ws);
  uishell_tool_strip_drop_apply(ws, state);
  state->strip_rect = rect;
  if(dim_2f32(rect).x <= 0 || dim_2f32(rect).y <= 0) { return; }
  Temp scratch = scratch_begin(0, 0);
  UIShell_MaterializedWorkspace *workspace = split->inventory.selected;
  CFG_Node *owner = workspace ? cfg_node_from_id(workspace->id) : &cfg_nil_node;

  // What each section lists.
  WheelhouseEntity subject = owner != &cfg_nil_node ? uishell_store_subject(scratch.arena, owner) : (WheelhouseEntity){0};
  UIShell_WorkspaceLayouts layouts = owner != &cfg_nil_node ? uishell_store_layouts(scratch.arena, owner) : (UIShell_WorkspaceLayouts){0};
  UIShell_StripViews views = owner != &cfg_nil_node ? uishell_store_strip_views(scratch.arena, owner) : (UIShell_StripViews){0};
  UIShell_StripEntries entries = owner != &cfg_nil_node ? uishell_store_strip_entries(scratch.arena, owner) : (UIShell_StripEntries){0};
  U64 counts[UIShell_StripSection_COUNT] = {subject.kind.len != 0, layouts.count, views.count};
  for(U64 i = 0; i < entries.count; i++)
  { counts[entries.v[i].section == WHEELHOUSE_STRIP_RELATED ? UIShell_StripSection_Related : UIShell_StripSection_Linked] += 1; }
  UIShell_StripEntry *related = push_array(scratch.arena, UIShell_StripEntry, entries.count+1);
  UIShell_StripEntry *linked = push_array(scratch.arena, UIShell_StripEntry, entries.count+1);
  {
    U64 r = 0, l = 0;
    for(U64 i = 0; i < entries.count; i++)
    {
      if(entries.v[i].section == WHEELHOUSE_STRIP_RELATED) { related[r++] = entries.v[i]; }
      else { linked[l++] = entries.v[i]; }
    }
  }

  F32 border = floor_f32(Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_border_px")), 4.f));
  F32 item_h = uishell_tool_strip_item_height(), divider_h = uishell_tool_strip_divider_height();
  F32 pad = floor_f32(ui_top_font_size()*0.3f);
  Rng1F32 item_x = r1f32(rect.x0+pad, rect.x1-pad-border);
  F32 y = rect.y0 + pad;
  // Arrange mode is the workspace's, so its button ends the workspace's strip.
  F32 foot = rect.y1 - pad - item_h - divider_h;
  if(foot > y)
  {
    UI_Rect(r2f32p(rect.x0+4, floor_f32(foot + divider_h/2), rect.x1-border-4, floor_f32(foot + divider_h/2)+1))
      UI_BackgroundColor(ui_color_from_name(str8_lit("border")))
    { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
    UI_Signal sig = uishell_tool_strip_item(r2f32p(item_x.min, foot+divider_h+1, item_x.max, foot+divider_h+item_h-1),
                                            rd_icon_kind_text_table[uishell_app_cmd_info_from_string(str8_lit("toggle_arrange")).icon_kind], 1,
                                            ws->arrange_state.arranging, 0, 0, ui_key_from_string(ui_key_zero(), str8_lit("###tool_strip_arrange")));
    uishell_tool_strip_tooltip(sig, rd_display_from_code_name(str8_lit("toggle_arrange")));
    if(ui_clicked(sig)) { uishell_cmd("toggle_arrange"); }
  }
  else { foot = rect.y1 - pad; }
  // Each section keeps its area, empty or not, so items stay put as Views
  // open and close and as the Visible Workspace changes.
  F32 sizes[UIShell_StripSection_COUNT] = {0};
  for(U64 i = 0; i < ArrayCount(uishell_tool_strip_size_settings); i++)
  {
    sizes[i] = Clamp(0.f, rd_setting_f32_from_name(uishell_tool_strip_size_settings[i]), (F32)UISHELL_TOOL_STRIP_SECTION_MAX);
    // One being dragged is at the pointer before the sections are placed.
    if(ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], uishell_tool_strip_divider_key((UIShell_StripSection)i)))
    {
      // As the setting keeps it, so this frame's layout is the next one's.
      F32 next = round_f32(uishell_tool_strip_size_from_drag(*ui_get_drag_struct(F32), ui_drag_delta().y, item_h)*100)/100;
      if(abs_f32(next - sizes[i]) >= 0.005f) { uishell_tool_strip_set_size(uishell_tool_strip_size_settings[i], next); sizes[i] = next; }
    }
  }
  F32 shown_above = 0;
  for(UIShell_StripSection section = 0; section < UIShell_StripSection_COUNT; section++)
  {
    U64 count = counts[section];
    B32 last = section == UIShell_StripSection_Linked;
    // The divider above each section after the first resizes the one above.
    if(section != 0)
    {
      uishell_tool_strip_divider(r2f32p(rect.x0, y, rect.x1-border, y+divider_h), section-1, sizes[section-1], shown_above);
      y += divider_h;
    }
    F32 height = Max(0.f, foot-y);
    if(!last) { height = Min(floor_f32(sizes[section]*item_h), height); }
    shown_above = height/item_h;
    Rng2F32 section_rect = r2f32p(rect.x0, y, rect.x1-border, y+height);
    y += height;
    if(height <= 0) { continue; }

    // Overflow scrolls by whole items, until the last one is wholly in view.
    U64 whole = (U64)(height/item_h);
    U64 *scroll = &state->strip_scroll[section];
    U64 max_scroll = count > whole ? count-whole : 0;
    *scroll = Min(*scroll, max_scroll);
    UI_Box *clip = &ui_nil_box;
    UI_Rect(section_rect)
    { clip = ui_build_box_from_stringf(UI_BoxFlag_Clip|UI_BoxFlag_Scroll|UI_BoxFlag_Clickable, "###tool_strip_section_%i", section); }
    UI_Parent(clip)
    {
      // Items the edge cuts off, or that wait below it, fade out into it.
      // Built first, it draws over them.
      if((F32)(count - *scroll)*item_h > height + 0.5f)
      {
        F32 fade_h = Min(floor_f32(item_h*0.75f), height);
        Vec4F32 *color = push_array(ui_build_arena(), Vec4F32, 1);
        *color = ui_color_from_name(str8_lit("background"));
        UI_Rect(r2f32p(0, height-fade_h, dim_2f32(section_rect).x, height))
        {
          UI_Box *fade = ui_build_box_from_key(0, ui_key_zero());
          ui_box_equip_custom_draw(fade, uishell_tool_strip_fade_draw, color);
        }
      }
      for(U64 i = *scroll; i < count && (F32)(i-*scroll)*item_h < height; i++)
      {
        F32 top = (F32)(i-*scroll)*item_h;
        Rng2F32 r = r2f32p(item_x.min-section_rect.x0, top+1, item_x.max-section_rect.x0, top+item_h-1);
        UI_Key key = ui_key_from_stringf(ui_key_zero(), "###tool_strip_item_%i_%I64u", section, i);
        switch(section)
        {
          case UIShell_StripSection_Subject:
          {
            UIShell_SidebarNode node = {0};
            U64 index = uishell_sidebar_card_find(state, subject, &node);
            UIShell_StripLook look = uishell_tool_strip_subject_look(state, subject);
            UI_Signal sig = uishell_tool_strip_item(r, look.glyph, look.icon_font, 0, look.weak, &look.tone, key);
            if(index != WHEELHOUSE_NONE) { uishell_sidebar_card_source(state, node, sig, str8_zero(), 1); }
            // Its row in the sidebar, which opens to show it.
            if(ui_clicked(sig))
            {
              state->reveal_workspace_id = workspace->id;
              CFG_Node *collapsed = cfg_node_child_from_string(split->owner_cfg, str8_lit("control_split_collapsed"));
              if(collapsed != &cfg_nil_node) { cfg_node_release(rd_state->cfg, collapsed); }
              ws->workspace_zoom_open = 0;
              rd_request_frame();
            }
          }break;
          case UIShell_StripSection_Layouts:
          {
            String8 name = layouts.names[i], glyph = layouts.glyphs[i];
            if(!glyph.size && name.size) { glyph = str8_prefix(name, utf8_decode(name.str, name.size).inc); }
            if(!glyph.size) { glyph = str8_lit("?"); }
            UI_Signal sig = uishell_tool_strip_item(r, glyph, 0, i == layouts.current, 0, 0, key);
            String8 tip = i == layouts.fallback ? push_str8f(scratch.arena, "%S (default)", name) : name;
            if(i == layouts.current && layouts.adjusted) { tip = push_str8f(scratch.arena, layouts.owned ? "%S, rearranged" : "%S, resized", tip); }
            uishell_tool_strip_tooltip(sig, tip);
            if(ui_clicked(sig) && i != layouts.current) { uishell_store_choose_layout(owner, name); }
            UI_Key menu = ui_key_from_stringf(key, "menu");
            if(ui_right_clicked(sig)) { ui_ctx_menu_open(menu, sig.box->key, v2f32(dim_2f32(r).x, 0)); }
            UI_CtxMenu(menu) RD_Font(RD_FontSlot_Main) UI_PrefWidth(ui_em(14, 1))
            {
              if(ui_clicked(ui_button(str8_lit("Show this layout")))) { uishell_store_choose_layout(owner, name); ui_ctx_menu_close(); }
              if(ui_clicked(ui_button(str8_lit("Show the default layout")))) { uishell_store_choose_layout(owner, str8_zero()); ui_ctx_menu_close(); }
              if(i == layouts.current && layouts.adjusted && ui_clicked(ui_button(str8_lit("Reset layout"))))
              { uishell_store_reset_layout(owner); ui_ctx_menu_close(); }
            }
          }break;
          case UIShell_StripSection_Views:
          {
            UIShell_StripView *view = &views.v[i];
            B32 placed = view->view != &cfg_nil_node;
            RD_ViewAddress address = placed ? rd_view_address_from_cfg(view->view) : rd_nil_view_address;
            // Weak when not shown, plain when shown, marked when its tab has the focus.
            B32 focused = placed && rd_view_is_selected(address) &&
              rd_panel_address_match(rd_panel_from_view(address), ws->active_panel);
            UI_Signal sig = uishell_tool_strip_item(r, uishell_tool_strip_view_icon(view), 1, focused, !placed, 0, key);
            String8 title = uishell_store_slot_title(view->key);
            uishell_tool_strip_tooltip(sig, placed ? title : push_str8f(scratch.arena, "%S (not shown: click to show)", title));
            uishell_tool_strip_view_drag(ws, sig, owner, view);
            if(placed)
            {
              UI_Key menu = ui_key_from_stringf(key, "menu");
              if(ui_right_clicked(sig)) { ui_ctx_menu_open(menu, sig.box->key, v2f32(dim_2f32(r).x, 0)); }
              UI_CtxMenu(menu) RD_Font(RD_FontSlot_Main) UI_TagF("implicit") UI_PrefWidth(ui_em(28.f, 1)) UI_PrefHeight(ui_em(2.25f, 1))
              {
                RD_PanelAddress in = rd_panel_from_view(address);
                UIShell_WorkspaceMount mount = uishell_workspace_mount_from_panel_owner(scratch.arena, in.owner);
                RD_PanelNode *panel = rd_panel_node_from_id(mount.panel_tree.root, in.id);
                if(panel != &rd_nil_panel_node)
                {
                  B32 has_strip = rd_dock_presentation(rd_dock_host_kind_from_panel_owner(in.owner), panel->tabs.count, 0) == RD_DockPresentation_Tabs;
                  rd_panel_menu_items(panel, rd_panel_leaf_count(&mount.panel_tree), address, has_strip, sig.box->key);
                }
              }
            }
            if(ui_clicked(sig))
            {
              if(placed)
              {
                UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_view(address), .view = address, .tab = address)
                { uishell_cmd("focus_tab"); }
              }
              else { uishell_store_show_slot(owner, 0, view->key); }
            }
          }break;
          case UIShell_StripSection_Related: { uishell_tool_strip_entity(state, r, related[i], key); }break;
          case UIShell_StripSection_Linked: { uishell_tool_strip_entity(state, r, linked[i], key); }break;
          default:{}break;
        }
      }
    }
    // After its items, so they take the hover first.
    UI_Signal wheel = ui_signal_from_box(clip);
    if(wheel.scroll.y > 0) { *scroll = Min(*scroll+1, max_scroll); }
    else if(wheel.scroll.y < 0 && *scroll > 0) { *scroll -= 1; }
  }

  // The strip's seam with the workspace, and its background: built last, as
  // siblings draw last-built first.
  if(border >= 1.f)
  {
    UI_Rect(r2f32p(rect.x1-border, rect.y0, rect.x1, rect.y1)) UI_BackgroundColor(ui_color_from_name(str8_lit("border")))
    { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_zero()); }
  }
  UI_Rect(rect) UI_BackgroundColor(ui_color_from_name(str8_lit("background")))
  { ui_build_box_from_stringf(UI_BoxFlag_DrawBackground|UI_BoxFlag_Clickable, "###tool_strip_%I64u", split->owner_cfg->id); }
  scratch_end(scratch);
}
