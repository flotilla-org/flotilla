// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The tool strip at the Visible Workspace's left edge, narrow or wide
// (docs/design/subject-workspaces.md, "Tool strip"). The core says what it
// lists (wheelhouse_strip_get); this draws it and does what an entry opens.

// Settings of this device: dragging the strip's edge writes them.
#define UISHELL_TOOL_STRIP_WIDE str8_lit("tool_strip_wide")
#define UISHELL_TOOL_STRIP_WIDTH str8_lit("tool_strip_width")

//- Size

// Dragged to less than this, in ems, it settles at narrow.
#define UISHELL_TOOL_STRIP_SETTLE_EM 6.25f
#define UISHELL_TOOL_STRIP_LEAST_EM 9.f
#define UISHELL_TOOL_STRIP_MOST_EM 40.f

internal F32
uishell_tool_strip_narrow_px(F32 font_size)
{
  return ceil_f32(font_size*3.5f);
}

// Its width in `room`, which it leaves at least half of to the workspace:
// where that is too little to be wide in, it is narrow.
internal F32
uishell_tool_strip_width_px(RD_WindowState *ws, F32 font_size, F32 room)
{
  if(!ws->tool_strip_shown) { return 0; }
  F32 least = ceil_f32(font_size*UISHELL_TOOL_STRIP_LEAST_EM), most = floor_f32(room*0.5f);
  if(!rd_setting_b32_from_name(UISHELL_TOOL_STRIP_WIDE) || most < least) { return uishell_tool_strip_narrow_px(font_size); }
  return Clamp(least, ceil_f32(font_size*rd_setting_f32_from_name(UISHELL_TOOL_STRIP_WIDTH)), most);
}

internal B32
uishell_tool_strip_is_wide(F32 width, F32 font_size)
{
  return width > uishell_tool_strip_narrow_px(font_size);
}

internal void
uishell_tool_strip_set(U32 change, B32 wide, F32 em)
{
  if(abs_f32(em - rd_setting_f32_from_name(UISHELL_TOOL_STRIP_WIDTH)) >= 0.005f)
  {
    Temp scratch = scratch_begin(0, 0);
    rd_setting_change(UISHELL_TOOL_STRIP_WIDTH, change, push_str8f(scratch.arena, "%.2f", em));
    scratch_end(scratch);
  }
  if(wide != rd_setting_b32_from_name(UISHELL_TOOL_STRIP_WIDE)) { rd_setting_change(UISHELL_TOOL_STRIP_WIDE, change, wide ? str8_lit("1") : str8_lit("0")); }
}

internal void
uishell_tool_strip_toggle_wide(void)
{
  uishell_tool_strip_set(WHEELHOUSE_CHANGE_TO, !rd_setting_b32_from_name(UISHELL_TOOL_STRIP_WIDE), rd_setting_f32_from_name(UISHELL_TOOL_STRIP_WIDTH));
}

internal UI_Key
uishell_tool_strip_edge_key(RD_WindowState *ws)
{
  return ui_key_from_stringf(ui_key_zero(), "###tool_strip_edge_%I64u", ws->cfg_id);
}

// The width a drag of the edge began at, and the setting then, which is kept
// for when it is widened again if the drag ends narrow.
typedef struct UIShell_StripEdgeDrag UIShell_StripEdgeDrag;
struct UIShell_StripEdgeDrag
{
  F32 width;
  F32 em;
};

// Moves an edge being dragged to the pointer. Before anything is laid out by
// it, as the sidebar's boundary is.
internal B32
uishell_tool_strip_edge_drag(RD_WindowState *ws, F32 font_size)
{
  if(!ui_key_match(ui_state->active_box_key[UI_MouseButtonKind_Left], uishell_tool_strip_edge_key(ws))) { return 0; }
  UIShell_StripEdgeDrag *drag = ui_get_drag_struct(UIShell_StripEdgeDrag);
  if(abs_f32(ui_drag_delta().x) < 1.f) { return 0; }
  F32 em = (drag->width + ui_drag_delta().x)/font_size;
  B32 wide = em >= UISHELL_TOOL_STRIP_SETTLE_EM;
  uishell_tool_strip_set(uishell_change_along(), wide, wide ? Clamp(UISHELL_TOOL_STRIP_LEAST_EM, em, UISHELL_TOOL_STRIP_MOST_EM) : drag->em);
  return 1;
}

// The edge itself, at the right of `rect`; a double click goes back to the
// theme's.
internal B32
uishell_tool_strip_edge_ui(RD_WindowState *ws, Rng2F32 rect)
{
  if(dim_2f32(rect).x <= 0 || dim_2f32(rect).y <= 0) { return 0; }
  B32 changed = 0;
  F32 hit = ui_top_font_size()/3.f;
  Rng2F32 edge = r2f32p(rect.x1-hit, rect.y0, rect.x1+hit, rect.y1);
  UI_Rect(edge)
  {
    ui_set_next_hover_cursor(WM_Cursor_LeftRight);
    UI_Box *box = ui_build_box_from_key(UI_BoxFlag_MouseClickable, uishell_tool_strip_edge_key(ws));
    UI_Signal sig = ui_signal_from_box(box);
    rd_boundary_highlight(sig, Axis2_X, edge);
    if(ui_double_clicked(sig))
    {
      ui_kill_action();
      rd_setting_change(UISHELL_TOOL_STRIP_WIDE, WHEELHOUSE_CHANGE_TO, str8_zero());
      rd_setting_change(UISHELL_TOOL_STRIP_WIDTH, WHEELHOUSE_CHANGE_TO, str8_zero());
      changed = 1;
    }
    else if(ui_pressed(sig))
    {
      UIShell_StripEdgeDrag drag = {dim_2f32(rect).x, rd_setting_f32_from_name(UISHELL_TOOL_STRIP_WIDTH)};
      ui_store_drag_struct(&drag);
    }
  }
  return changed;
}

//- Where entries are

typedef struct UIShell_StripMetrics UIShell_StripMetrics;
struct UIShell_StripMetrics
{
  B32 wide;
  F32 pad;
  F32 row;
  // Above a section: its title, or without one the gap with a rule in it.
  F32 title;
  F32 gap;
};

internal UIShell_StripMetrics
uishell_tool_strip_metrics(B32 wide)
{
  F32 em = ui_top_font_size(), section = uishell_look_section_pad(em);
  UIShell_StripMetrics m = {wide};
  m.pad = floor_f32(em*0.3f);
  m.row = floor_f32(em*2.3f) + uishell_look_row_pad(em);
  m.title = floor_f32(em*2.1f) + section;
  m.gap = floor_f32(em*0.9f) + section;
  return m;
}

// The height above a section titled `title`; the first needs no gap.
internal F32
uishell_tool_strip_head(UIShell_StripMetrics *m, WheelhouseText title, B32 first)
{
  return m->wide && title.len ? m->title : first ? 0.f : m->gap;
}

internal F32
uishell_tool_strip_list_height(UIShell_StripMetrics *m, const WheelhouseStrip *strip)
{
  F32 y = m->pad;
  for(U64 s = 0; s < strip->section_count; s++)
  { y += uishell_tool_strip_head(m, strip->sections[s].title, s == 0) + (F32)strip->sections[s].entry_count*m->row; }
  return y + m->pad;
}

// Where the list is scrolled to as `to` lays it out, with the entry `off` cut
// at the top as `from` does in the same place.
internal F32
uishell_tool_strip_scroll_kept(UIShell_StripMetrics *from, UIShell_StripMetrics *to, const WheelhouseStrip *strip, F32 off)
{
  F32 was = from->pad, is = to->pad;
  if(off <= was) { return 0; }
  for(U64 s = 0; s < strip->section_count; s++)
  {
    was += uishell_tool_strip_head(from, strip->sections[s].title, s == 0);
    is += uishell_tool_strip_head(to, strip->sections[s].title, s == 0);
    F32 rows = (F32)strip->sections[s].entry_count;
    if(off < was + rows*from->row) { return Max(0.f, is + (off - was)/from->row*to->row); }
    was += rows*from->row;
    is += rows*to->row;
  }
  return is;
}

//- Drawing an entry

typedef struct UIShell_StripRow UIShell_StripRow;
struct UIShell_StripRow
{
  String8 glyph;
  B32 icon_font;
  String8 name;
  String8 says;
  // The theme's colour for its state, by tag; empty for none of its own.
  String8 tone;
  // Narrow: a dot for its state, or a number.
  B32 dot;
  String8 number;
  // Nothing in it, or not on screen.
  B32 weak;
  // Its View has the focus, or it is the place showing.
  B32 marked;
  // It opens a menu.
  B32 menu;
};

// Its icon: a symbolic name, or a glyph of its own; an unknown name, or none,
// is the one plain mark.
internal String8
uishell_tool_strip_glyph(String8 icon, B32 *icon_font)
{
  String8 glyph = icon.size ? uishell_sidebar_icon(icon, str8_zero(), icon_font) : str8_zero();
  if(glyph.size && !*icon_font)
  {
    U64 letters = 0;
    for(U64 at = 0; at < glyph.size && letters < 3; letters += 1) { at += utf8_decode(glyph.str+at, glyph.size-at).inc; }
    if(letters > 2) { glyph = str8_zero(); }
  }
  if(glyph.size) { return glyph; }
  *icon_font = 1;
  return rd_icon_kind_text_table[RD_IconKind_RadioHollow];
}

// The theme's tag for the state `status` of a `kind`, in its provider's word,
// and what it `says` it is doing; empty for one that is nothing to notice.
internal String8
uishell_tool_strip_tone(String8 kind, String8 status, String8 says, B32 attention)
{
  StringMatchFlags any = StringMatchFlag_CaseInsensitive;
  if(str8_match(status, str8_lit("failed"), any) || str8_match(status, str8_lit("ci_failing"), 0) || str8_match(status, str8_lit("conflicting"), 0)) { return str8_lit("bad"); }
  if(attention) { return str8_lit("neutral"); }
  if(uishell_sidebar_kind_is_subject(kind)) { return str8_match(status, str8_lit("ready_to_merge"), 0) ? str8_lit("good") : str8_zero(); }
  return str8_match(status, str8_lit("working"), any) || str8_match(says, str8_lit("working"), any) ? str8_lit("good") : str8_zero();
}

internal UI_Box *
uishell_tool_strip_text(Rng2F32 rect, F32 size, Vec4F32 color, UI_TextAlign align, String8 text, String8 id, UI_Key row)
{
  UI_Box *box = &ui_nil_box;
  UI_Rect(rect) UI_FontSize(size) UI_TextColor(color) UI_TextAlignment(align) UI_TextPadding(0)
  {
    box = ui_build_box_from_key(UI_BoxFlag_DrawText|UI_BoxFlag_DisableTruncatedHover, ui_key_from_string(row, id));
    ui_box_equip_display_string(box, text);
  }
  return box;
}

// One entry at `rect`, its icon in the strip's first `icon_w`: so it stays
// where it is as the strip widens. `cut` says whether some of it didn't fit.
internal UI_Signal
uishell_tool_strip_row(UIShell_Look *l, Rng2F32 rect, F32 icon_w, B32 wide, UIShell_StripRow *row, UI_Key key, B32 *cut)
{
  F32 em = ui_top_font_size();
  Vec2F32 dim = dim_2f32(rect);
  Vec4F32 tone = row->tone.size ? uishell_meaning_color(row->tone) : l->muted;
  Vec4F32 main = row->weak ? l->muted : l->text;
  if(row->marked) { ui_set_next_background_color(uishell_sidebar_selection_fill(0)); }
  UI_Box *box = &ui_nil_box;
  UI_Rect(rect) UI_CornerRadius(l->radius_small) UI_TagF("implicit")
  {
    box = ui_build_box_from_key(UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects|
                                UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, key);
  }
  uishell_focus_ring(l, box);
  // Siblings draw last-built first: the marks go over the icon.
  UI_Parent(box)
  {
    Vec2F32 mid = v2f32(floor_f32(icon_w/2), floor_f32(dim.y/2));
    if(!wide && row->number.size)
    {
      F32 size = em*0.72f, h = floor_f32(em*1.15f);
      F32 w = Max(h, ceil_f32(fnt_dim_from_tag_size_string(ui_top_font(), size, 0, 0, row->number).x + em*0.5f));
      F32 x1 = Min(dim.x, mid.x + floor_f32(em*0.35f) + w);
      UI_Rect(r2f32p(x1-w, mid.y, x1, mid.y+h)) UI_FontSize(size) UI_TextAlignment(UI_TextAlign_Center) UI_TextPadding(0)
        UI_CornerRadius(floor_f32(h/2)-1) UI_BackgroundColor(l->raised) UI_TextColor(l->text)
      {
        UI_Box *number = ui_build_box_from_key(UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DisableTextTrunc, ui_key_from_string(key, str8_lit("number")));
        ui_box_equip_display_string(number, row->number);
      }
    }
    else if(!wide && row->dot)
    {
      F32 size = floor_f32(em*0.55f), x0 = mid.x + floor_f32(em*0.5f), y0 = mid.y - floor_f32(em*0.9f);
      UI_Rect(r2f32p(x0, y0, x0+size, y0+size)) UI_CornerRadius(floor_f32(size/2)) UI_BackgroundColor(tone)
      { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_from_string(key, str8_lit("dot"))); }
    }
    RD_Font(row->icon_font ? RD_FontSlot_Icons : RD_FontSlot_Main)
    {
      UI_Box *icon = uishell_tool_strip_text(r2f32p(0, 0, icon_w, dim.y), em, main, UI_TextAlign_Center, row->glyph, str8_lit("icon"), key);
      icon->flags |= UI_BoxFlag_DisableTextTrunc;
    }
    if(wide)
    {
      F32 x0 = icon_w + l->space_xs, x1 = dim.x - l->space_s;
      if(row->menu)
      {
        F32 w = floor_f32(em*1.2f);
        RD_Font(RD_FontSlot_Icons) UI_Transparency(uishell_control_transparency(ui_key_match(ui_state->hot_box_key, key) || box->flags & UI_BoxFlag_FocusHot))
        { uishell_tool_strip_text(r2f32p(x1-w, 0, x1, dim.y), em*0.8f, l->text, UI_TextAlign_Center, rd_icon_kind_text_table[RD_IconKind_UpCaret], str8_lit("menu"), key); }
        x1 -= w + l->space_xs;
      }
      // Both as they are if they fit; else what it says keeps up to half.
      F32 says_size = em*0.9f, gap = l->space_s, room = Max(0.f, x1-x0);
      F32 name_w = ceil_f32(fnt_dim_from_tag_size_string(ui_top_font(), em, 0, 0, row->name).x) + 1.f;
      F32 says_w = row->says.size ? ceil_f32(fnt_dim_from_tag_size_string(ui_top_font(), says_size, 0, 0, row->says).x) + 1.f : 0.f;
      if(!row->says.size) { gap = 0; }
      if(name_w + gap + says_w > room)
      {
        *cut = 1;
        says_w = Min(says_w, Max(floor_f32((room-gap)*0.5f), room-gap-name_w));
        name_w = Min(name_w, Max(0.f, room-gap-says_w));
      }
      if(row->says.size)
      { uishell_tool_strip_text(r2f32p(x1-says_w, 0, x1, dim.y), says_size, tone, UI_TextAlign_Left, row->says, str8_lit("says"), key); }
      uishell_tool_strip_text(r2f32p(x0, 0, x0+name_w, dim.y), em, main, UI_TextAlign_Left, row->name, str8_lit("name"), key);
    }
  }
  return ui_signal_from_box(box);
}

// A section's title, or the rule in the gap above it.
internal void
uishell_tool_strip_head_ui(UIShell_Look *l, UIShell_StripMetrics *m, Rng2F32 rect, String8 title, UI_Key key)
{
  if(dim_2f32(rect).y <= 0) { return; }
  if(m->wide && title.size)
  {
    F32 size = ui_top_font_size()*0.85f;
    F32 h = floor_f32(ui_top_font_size()*1.6f);
    uishell_tool_strip_text(r2f32p(rect.x0 + l->space_s, rect.y1-h, rect.x1 - l->space_s, rect.y1), size, l->muted, UI_TextAlign_Left, title, str8_lit("title"), key);
    return;
  }
  F32 y = floor_f32((rect.y0+rect.y1)/2);
  UI_Rect(r2f32p(rect.x0 + l->space_s, y, rect.x1 - l->space_s, y+1)) UI_BackgroundColor(l->rule)
  { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_from_string(key, str8_lit("rule"))); }
}

//- Saying what an entry is

internal void
uishell_tool_strip_tooltip(UI_Signal sig, String8 text)
{
  if(ui_pointed_at(sig.box) && !ui_any_ctx_menu_is_open()) UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = sig.box->key;
    ui_label(text);
  }
}

// What the entry is, in one line: its name, its section, what it says, and
// why there is nothing behind it.
internal String8
uishell_tool_strip_spoken(Arena *arena, String8 section, String8 name, String8 says, String8 why)
{
  String8List parts = {0};
  String8 all[] = {name, section, says, why};
  for EachElement(i, all) { if(all[i].size) { str8_list_push(arena, &parts, all[i]); } }
  return str8_list_join(arena, &parts, &(StringJoin){.sep = str8_lit(", ")});
}

// The same beside the strip, for the entry the pointer is over or the keys
// have reached.
internal void
uishell_tool_strip_name_ui(UI_Box *beside, String8 section, String8 name, String8 says, String8 why)
{
  UI_Tooltip RD_Font(RD_FontSlot_Main)
  {
    ui_state->tooltip_anchor_key = beside->key;
    ui_label(name);
    String8 second = uishell_tool_strip_spoken(ui_build_arena(), section, says, str8_zero(), str8_zero());
    if(says.size == 0) { second = section; }
    else if(section.size) { second = push_str8f(ui_build_arena(), "%S: %S", section, says); }
    UI_TagF("weak")
    {
      if(second.size) { ui_label(second); }
      if(why.size) { ui_label(why); }
    }
  }
}

//- Dragging a View out of it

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
  RD_ViewAddress shown = uishell_store_placed_view(owner, key);
  if(state->strip_drop_direction == Dir2_Invalid || rd_view_address_is_nil(shown)) { return; }
  uishell_cmd("split_panel", .window = ws->cfg_id, .dst_panel = state->strip_drop_panel, .panel = rd_panel_from_view(shown), .view = shown,
              .dir2 = state->strip_drop_direction);
}

// A View's entry drags as its tab does; one not shown drags as a View to create.
internal void
uishell_tool_strip_view_drag(RD_WindowState *ws, UI_Signal sig, CFG_Node *owner, String8 key)
{
  if(!ui_dragging(sig) || rd_drag_is_active() || length_2f32(ui_drag_delta()) <= UIShell_DragThresholdPT) { return; }
  RD_ViewAddress view = uishell_store_placed_view(owner, key);
  if(!rd_view_address_is_nil(view))
  {
    UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_view(view), .view = view, .tab = view)
    { rd_drag_begin(UIShell_ContextRegSlot_View); }
    return;
  }
  UIShell_SidebarState *state = ws->sidebar;
  if(!state || key.size > sizeof(state->strip_drag_key)) { return; }
  MemoryCopy(state->strip_drag_key, key.str, key.size);
  state->strip_drag_key_size = key.size;
  state->strip_drag_owner = owner->id;
  UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_nil_panel_address, .view = rd_nil_view_address, .tab = rd_nil_view_address)
  { rd_drag_begin(UIShell_ContextRegSlot_View); }
  rd_state->drag_drop_creation_name = str8_lit("tool_strip_slot");
  rd_state->drag_drop_commit = uishell_tool_strip_drop;
}

//- Opening an entry

internal void
uishell_tool_strip_open(RD_WindowState *ws, UIShell_SidebarState *state, CFG_Node *owner, const WheelhouseStripEntry *entry, UIShell_SidebarNode *node)
{
  String8 slot = uishell_sidebar_string(entry->slot);
  switch(entry->opens)
  {
    default:{}break;
    case WHEELHOUSE_STRIP_OPENS_SLOT:
    {
      RD_ViewAddress view = uishell_store_placed_view(owner, slot);
      if(rd_view_address_is_nil(view)) { uishell_store_show_slot(owner, 0, slot); break; }
      UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_view(view), .view = view, .tab = view) { uishell_cmd("focus_tab"); }
    }break;
    case WHEELHOUSE_STRIP_OPENS_DOCUMENT:
    {
      RD_ViewAddress host = uishell_store_placed_view(owner, slot);
      if(!rd_view_address_is_nil(host))
      { uishell_store_show_document((RD_PanelAddress){rd_dock_owner_from_view(host)}, uishell_sidebar_string(entry->document)); }
    }break;
    case WHEELHOUSE_STRIP_OPENS_PLACE:
    {
      RD_ViewAddress view = uishell_store_placed_view(owner, slot);
      if(rd_view_address_is_nil(view))
      {
        uishell_store_show_slot(owner, 0, slot);
        view = uishell_store_placed_view(owner, slot);
      }
      else { UIShell_RegsScope(.window = ws->cfg_id, .panel = rd_panel_from_view(view), .view = view, .tab = view) { uishell_cmd("focus_tab"); } }
      uishell_view_place_go(view, uishell_sidebar_string(entry->place));
    }break;
    // Its URL, or its workspace, opened or shown.
    case WHEELHOUSE_STRIP_OPENS_ENTITY: { if(node) { uishell_sidebar_card_queue_action(state, *node, 0); } }break;
  }
  rd_request_frame();
}

internal void
uishell_tool_strip_view_menu(UI_Key menu, UI_Box *anchor, RD_ViewAddress view)
{
  UI_CtxMenu(menu) RD_Font(RD_FontSlot_Main) UI_TagF("implicit") UI_PrefWidth(ui_em(28.f, 1)) UI_PrefHeight(ui_em(2.25f, 1))
  {
    Temp scratch = scratch_begin(0, 0);
    RD_PanelAddress in = rd_panel_from_view(view);
    UIShell_WorkspaceMount mount = uishell_workspace_mount_from_panel_owner(scratch.arena, in.owner);
    RD_PanelNode *panel = rd_panel_node_from_id(mount.panel_tree.root, in.id);
    if(panel != &rd_nil_panel_node)
    {
      B32 has_strip = rd_dock_presentation(rd_dock_host_kind_from_panel_owner(in.owner), panel->tabs.count, 0) == RD_DockPresentation_Tabs;
      rd_panel_menu_items(panel, rd_panel_leaf_count(&mount.panel_tree), view, has_strip, anchor->key);
    }
    scratch_end(scratch);
  }
}

// A layout's name as the strip's entry for it reads.
internal String8
uishell_tool_strip_layout_name(Arena *arena, String8 name)
{
  String8 result = push_str8_copy(arena, name);
  for(U64 i = 0; i < result.size; i += 1) { if(result.str[i] == '-' || result.str[i] == '_') { result.str[i] = ' '; } }
  if(result.size) { result.str[0] = upper_from_char(result.str[0]); }
  return result;
}

internal void
uishell_tool_strip_layout_menu(UI_Key menu, CFG_Node *owner)
{
  UI_CtxMenu(menu) RD_Font(RD_FontSlot_Main) UI_TagF("implicit") UI_PrefWidth(ui_em(28.f, 1)) UI_PrefHeight(ui_em(2.25f, 1))
  {
    Temp scratch = scratch_begin(0, 0);
    UIShell_WorkspaceLayouts layouts = uishell_store_layouts(scratch.arena, owner);
    for(U64 i = 0; i < layouts.count; i++)
    {
      RD_IconKind mark = i == layouts.current ? RD_IconKind_Check : RD_IconKind_Null;
      String8 name = uishell_tool_strip_layout_name(scratch.arena, layouts.names[i]);
      if(i == layouts.fallback) { name = push_str8f(scratch.arena, "%S (default)", name); }
      if(ui_clicked(rd_icon_buttonf(mark, 0, "%S###layout_%I64u", name, i)))
      {
        // Choosing the default is following it, whichever it comes to be.
        if(i != layouts.current) { uishell_store_choose_layout(owner, i == layouts.fallback ? str8_zero() : layouts.names[i]); }
        ui_ctx_menu_close();
      }
    }
    if(layouts.adjusted)
    {
      ui_divider(ui_em(0.5f, 1));
      if(ui_clicked(rd_icon_buttonf(RD_IconKind_Undo, 0, "Reset layout###layout_reset"))) { uishell_store_reset_layout(owner); ui_ctx_menu_close(); }
    }
    scratch_end(scratch);
  }
}

// Whether a menu was asked for with the keys on it.
internal B32
uishell_tool_strip_menu_key(UI_Box *box)
{
  if(!(box->flags & UI_BoxFlag_FocusHot) || box->flags & UI_BoxFlag_FocusHotDisabled) { return 0; }
  for(UI_Event *evt = 0; ui_next_event(&evt);)
  {
    if(evt->kind == UI_EventKind_Press && evt->key == WM_Key_F10 && evt->modifiers == WM_Modifier_Shift) { ui_eat_event(evt); return 1; }
  }
  return 0;
}

//- The strip

internal UI_Key
uishell_tool_strip_entry_key(String8 key)
{
  return ui_key_from_stringf(ui_key_zero(), "###tool_strip_entry_%S", key);
}

#define UISHELL_TOOL_STRIP_LAYOUT str8_lit("layout")

// A screen reader's or an automation client's press of the entry `key`, done
// as the strip next builds: it may be gone by then.
internal void
uishell_tool_strip_request(RD_WindowState *ws, String8 key)
{
  UIShell_SidebarState *state = ws->sidebar;
  if(!state || key.size == 0 || key.size > sizeof(state->strip_request)) { return; }
  MemoryCopy(state->strip_request, key.str, key.size);
  state->strip_request_size = key.size;
  rd_request_frame();
}

internal void
uishell_tool_strip_annotate(RD_WindowState *ws, UI_Box *box, String8 key, String8 name, B32 keyed)
{
  if(!uishell_placement_annotating) { return; }
  WheelhouseIngressPlacementNode *node = uishell_placement_node(WHEELHOUSE_PLACEMENT_STRIP_ENTRY, 0, uishell_placement_window_id(ws));
  node->id.view.key = uishell_placement_copy(key);
  node->name = uishell_placement_copy(name);
  uishell_placement_annotate(box, node, keyed ? UI_AnnotationFlag_Focused : 0);
}

// Scrolls `clip` to show the `height` from `y` of what it holds.
internal void
uishell_tool_strip_reveal(UI_Box *clip, F32 y, F32 height, F32 margin)
{
  F32 view = clip->fixed_size.y, off = clip->view_off_target.y;
  if(y - margin < off) { off = Max(0.f, y - margin); }
  else if(y + height + margin > off + view) { off = y + height + margin - view; }
  clip->view_off_target.y = off;
}

// The list's fade: the strip's background colour (`user_data`), clear at the
// top and solid at the bottom, over entries that wait below its end.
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

// The entry whose name shows this frame.
typedef struct UIShell_StripNamed UIShell_StripNamed;
struct UIShell_StripNamed
{
  UI_Box *box;
  String8 section, name, says, why;
};

// Where an entry is and how the strip is, while it builds.
typedef struct UIShell_StripBuild UIShell_StripBuild;
struct UIShell_StripBuild
{
  RD_WindowState *ws;
  UIShell_SidebarState *state;
  CFG_Node *owner;
  UIShell_Look look;
  UIShell_StripMetrics metrics;
  F32 icon_w;
  // The entry asked for from outside.
  String8 request;
  // The one the keys are on, if they are in the strip.
  UI_Key keyed;
  UIShell_StripNamed pointed, reached;
};

// The pointer's entry says its name while narrow, or where not all of it
// fits; the keys' does too. Once its card is open, that says it.
internal void
uishell_tool_strip_names(UIShell_StripBuild *b, UI_Signal sig, UIShell_StripNamed named, B32 cut, B32 keyed)
{
  UIShell_HoverCard *card = &b->state->cards[0];
  if(card->open && ui_key_match(card->source, sig.box->key)) { return; }
  if(b->metrics.wide && !cut && named.why.size == 0) { return; }
  named.box = sig.box;
  if(ui_pointed_at(sig.box)) { b->pointed = named; }
  else if(keyed) { b->reached = named; }
}

internal void
uishell_tool_strip_entry_ui(UIShell_StripBuild *b, Rng2F32 rect, String8 section, const WheelhouseStripEntry *entry)
{
  UIShell_SidebarState *state = b->state;
  String8 id = uishell_sidebar_string(entry->key), kind = uishell_sidebar_string(entry->entity.kind), status = uishell_sidebar_string(entry->status);
  UIShell_StripRow row = {0};
  row.glyph = uishell_tool_strip_glyph(uishell_sidebar_string(entry->icon), &row.icon_font);
  row.name = uishell_sidebar_string(entry->name);
  row.says = uishell_sidebar_string(entry->says);
  row.tone = uishell_tool_strip_tone(kind, status, row.says, !!(entry->flags & WHEELHOUSE_STRIP_ATTENTION));
  row.dot = row.tone.size != 0 || (status.size && entry->opens != WHEELHOUSE_STRIP_OPENS_NOTHING && !str8_match(status, str8_lit("ended"), StringMatchFlag_CaseInsensitive));
  if(entry->flags & WHEELHOUSE_STRIP_HAS_COUNT && entry->count) { row.number = entry->count > 99 ? str8_lit("99+") : push_str8f(ui_build_arena(), "%u", entry->count); }
  row.weak = !!(entry->flags & WHEELHOUSE_STRIP_WEAK);
  row.marked = !!(entry->flags & WHEELHOUSE_STRIP_FOCUSED);

  UIShell_SidebarNode node = {0};
  B32 has_node = entry->flags & WHEELHOUSE_STRIP_HAS_ENTITY && uishell_sidebar_card_find(state, entry->entity, &node) != WHEELHOUSE_NONE;
  B32 cut = 0;
  UI_Key key = uishell_tool_strip_entry_key(id);
  UI_Signal sig = uishell_tool_strip_row(&b->look, rect, b->icon_w, b->metrics.wide, &row, key, &cut);
  B32 keyed = ui_key_match(b->keyed, key);
  UIShell_StripNamed named = {0, section, row.name, row.says, uishell_sidebar_string(entry->why)};
  uishell_tool_strip_names(b, sig, named, cut, keyed);
  if(uishell_placement_annotating)
  { uishell_tool_strip_annotate(b->ws, sig.box, id, uishell_tool_strip_spoken(ui_build_arena(), section, row.name, row.says, named.why), keyed); }
  if(has_node)
  {
    UI_Signal over = sig;
    // The keys open its card as the pointer does, and hold it there.
    if(keyed && !ui_pointed_at(sig.box))
    {
      over.f |= UI_SignalFlag_Hovering;
      state->cards[0].keyed = 1;
    }
    uishell_sidebar_card_source(state, node, over, str8_zero(), 0);
  }

  B32 asked = b->request.size && str8_match(b->request, id, 0);
  String8 slot = entry->opens == WHEELHOUSE_STRIP_OPENS_SLOT ? uishell_sidebar_string(entry->slot) : str8_zero();
  // A View not shown is in no panel, whose menu it would have.
  RD_ViewAddress view = slot.size ? uishell_store_placed_view(b->owner, slot) : rd_nil_view_address;
  if(ui_right_clicked(sig) || uishell_tool_strip_menu_key(sig.box))
  {
    Vec2F32 at = ui_right_clicked(sig) ? sub_2f32(ui_mouse(), sig.box->rect.p0) : v2f32(dim_2f32(rect).x, 0);
    if(has_node) { uishell_row_menu_open(b->ws, node, uishell_sidebar_is_subject(node), key, at, 0); }
    else if(!rd_view_address_is_nil(view)) { ui_ctx_menu_open(ui_key_from_string(key, str8_lit("view_menu")), key, at); }
  }
  if(slot.size)
  {
    if(!has_node && !rd_view_address_is_nil(view)) { uishell_tool_strip_view_menu(ui_key_from_string(key, str8_lit("view_menu")), sig.box, view); }
    uishell_tool_strip_view_drag(b->ws, sig, b->owner, slot);
  }
  if(ui_clicked(sig) || asked)
  {
    b->ws->tool_strip_focused = 0;
    uishell_tool_strip_open(b->ws, state, b->owner, entry, has_node ? &node : 0);
  }
}

internal void
uishell_tool_strip_layout_ui(UIShell_StripBuild *b, Rng2F32 rect, const WheelhouseStrip *strip)
{
  UIShell_StripRow row = {0};
  row.glyph = rd_icon_kind_text_table[RD_IconKind_XSplit];
  row.icon_font = row.menu = 1;
  row.name = uishell_sidebar_string(strip->layout_name);
  row.says = uishell_sidebar_string(strip->layout_says);
  B32 cut = 0;
  UI_Key key = uishell_tool_strip_entry_key(UISHELL_TOOL_STRIP_LAYOUT), menu = ui_key_from_string(key, str8_lit("layout_menu"));
  UI_Signal sig = uishell_tool_strip_row(&b->look, rect, b->icon_w, b->metrics.wide, &row, key, &cut);
  B32 keyed = ui_key_match(b->keyed, key);
  UIShell_StripNamed named = {0, uishell_sidebar_string(strip->layout_title), row.name, row.says};
  uishell_tool_strip_names(b, sig, named, cut, keyed);
  if(uishell_placement_annotating)
  { uishell_tool_strip_annotate(b->ws, sig.box, UISHELL_TOOL_STRIP_LAYOUT, uishell_tool_strip_spoken(ui_build_arena(), named.section, row.name, row.says, str8_zero()), keyed); }
  if(ui_clicked(sig) || ui_right_clicked(sig) || uishell_tool_strip_menu_key(sig.box) || str8_match(b->request, UISHELL_TOOL_STRIP_LAYOUT, 0))
  { ui_ctx_menu_open(menu, key, v2f32(dim_2f32(rect).x, 0)); }
  uishell_tool_strip_layout_menu(menu, b->owner);
}

// The entry whose View has the focus, else the first: where the keys start.
internal UI_Key
uishell_tool_strip_start(const WheelhouseStrip *strip)
{
  const WheelhouseStripEntry *start = 0;
  for(U64 s = 0; s < strip->section_count; s++)
  {
    for(U64 i = 0; i < strip->sections[s].entry_count; i++)
    {
      const WheelhouseStripEntry *entry = &strip->sections[s].entries[i];
      if(!start || entry->flags & WHEELHOUSE_STRIP_FOCUSED) { start = entry; }
      if(entry->flags & WHEELHOUSE_STRIP_FOCUSED) { return uishell_tool_strip_entry_key(uishell_sidebar_string(start->key)); }
    }
  }
  return uishell_tool_strip_entry_key(start ? uishell_sidebar_string(start->key) : UISHELL_TOOL_STRIP_LAYOUT);
}

// The strip in `rect`, as `strip` lists it for `owner`.
internal void
uishell_tool_strip_build(RD_WindowState *ws, Rng2F32 rect, CFG_Node *owner, const WheelhouseStrip *strip)
{
  UIShell_SidebarState *state = uishell_sidebar_init(ws);
  state->strip_rect = rect;
  state->cards[0].keyed = 0;
  if(!strip) { ws->tool_strip_focused = state->strip_had_keys = 0; return; }
  String8 request = str8(state->strip_request, state->strip_request_size);
  state->strip_request_size = 0;

  UIShell_StripBuild b = {ws, state, owner, uishell_look(), uishell_tool_strip_metrics(uishell_tool_strip_is_wide(dim_2f32(rect).x, rd_font_size()))};
  b.request = request;
  UIShell_StripMetrics *m = &b.metrics;
  F32 border = floor_f32(Clamp(0.f, rd_setting_f32_from_name(str8_lit("panel_border_px")), 4.f));
  F32 width = dim_2f32(rect).x - border, x0 = m->pad, x1 = width - m->pad;
  b.icon_w = Min(x1 - x0, uishell_tool_strip_narrow_px(rd_font_size()) - border - 2*m->pad);
  F32 foot = strip->has_layout ? uishell_tool_strip_head(m, strip->layout_title, 0) + m->row + m->pad : 0.f;
  F32 view = Max(0.f, dim_2f32(rect).y - foot);

  B32 keys = ws->tool_strip_focused && !ui_any_ctx_menu_is_open() && !ws->query_is_active;
  UI_Box *root = &ui_nil_box;
  UI_Focus(keys ? UI_FocusKind_On : UI_FocusKind_Off) UI_Rect(rect) UI_BackgroundColor(b.look.background)
  {
    ui_set_next_child_layout_axis(Axis2_Y);
    root = ui_build_box_from_stringf(UI_BoxFlag_MouseClickable|UI_BoxFlag_Clip|UI_BoxFlag_DrawBackground|UI_BoxFlag_DefaultFocusNav|
                                     UI_BoxFlag_DisableFocusOverlay|UI_BoxFlag_DisableFocusBorder, "###tool_strip_%I64u", owner->id);
  }
  // They start at the View in front, or there again if what they were on goes.
  if(keys && (!state->strip_had_keys || ui_box_is_nil(ui_box_from_key(root->default_nav_focus_hot_key))))
  {
    root->default_nav_focus_hot_key = root->default_nav_focus_next_hot_key = uishell_tool_strip_start(strip);
    rd_request_frame();
  }
  state->strip_had_keys = ws->tool_strip_focused;
  if(keys) { b.keyed = root->default_nav_focus_hot_key; }

  UI_Box *clip = &ui_nil_box;
  F32 reveal_y = -1;
  UI_Parent(root) UI_Focus(UI_FocusKind_Null)
  {
    // The strip's seam with the workspace.
    if(border >= 1.f) UI_Rect(r2f32p(width, 0, width+border, dim_2f32(rect).y)) UI_BackgroundColor(b.look.rule)
    { ui_build_box_from_key(UI_BoxFlag_DrawBackground, ui_key_from_string(root->key, str8_lit("seam"))); }
    F32 content = uishell_tool_strip_list_height(m, strip);
    UI_Key list = ui_key_from_string(root->key, str8_lit("list"));
    // Entries cut off by the end, or that wait below it, fade out into it.
    // Built first, it draws over them.
    if(content - ui_box_from_key(list)->view_off.y > view + 0.5f)
    {
      F32 fade = Min(floor_f32(m->row*0.75f), view);
      Vec4F32 *color = push_array(ui_build_arena(), Vec4F32, 1);
      *color = b.look.background;
      UI_Rect(r2f32p(0, view-fade, width, view))
      {
        UI_Box *box = ui_build_box_from_key(0, ui_key_from_string(root->key, str8_lit("fade")));
        ui_box_equip_custom_draw(box, uishell_tool_strip_fade_draw, color);
      }
    }
    UI_Rect(r2f32p(0, 0, width, view))
    {
      ui_set_next_child_layout_axis(Axis2_Y);
      clip = ui_build_box_from_key(UI_BoxFlag_Clip|UI_BoxFlag_Scroll|UI_BoxFlag_ViewScrollY|UI_BoxFlag_ViewClampY|UI_BoxFlag_AllowOverflowY, list);
    }
    // Widened or narrowed, what was at the top still is.
    if(state->strip_drawn && state->strip_wide != m->wide)
    {
      UIShell_StripMetrics was = uishell_tool_strip_metrics(state->strip_wide);
      clip->view_off_target.y = clip->view_off.y = floor_f32(uishell_tool_strip_scroll_kept(&was, m, strip, clip->view_off_target.y));
    }
    state->strip_drawn = 1;
    state->strip_wide = m->wide;
    UI_Parent(clip)
    {
      F32 y = m->pad;
      for(U64 s = 0; s < strip->section_count; s++)
      {
        const WheelhouseStripSection *section = &strip->sections[s];
        String8 title = uishell_sidebar_string(section->title);
        F32 head = uishell_tool_strip_head(m, section->title, s == 0);
        uishell_tool_strip_head_ui(&b.look, m, r2f32p(x0, y, x1, y+head), title, ui_key_from_stringf(root->key, "section_%I64u", s));
        y += head;
        for(U64 i = 0; i < section->entry_count; i++, y += m->row)
        {
          if(ui_key_match(b.keyed, uishell_tool_strip_entry_key(uishell_sidebar_string(section->entries[i].key)))) { reveal_y = y; }
          uishell_tool_strip_entry_ui(&b, r2f32p(x0, y+1, x1, y+m->row-1), title, &section->entries[i]);
        }
      }
      // What it scrolls over: the entries float.
      UI_PrefWidth(ui_px(1, 1)) { ui_spacer(ui_px(content, 1)); }
    }
    if(strip->has_layout)
    {
      F32 head = uishell_tool_strip_head(m, strip->layout_title, 0);
      uishell_tool_strip_head_ui(&b.look, m, r2f32p(x0, view, x1, view+head), uishell_sidebar_string(strip->layout_title), ui_key_from_string(root->key, str8_lit("layout_section")));
      uishell_tool_strip_layout_ui(&b, r2f32p(x0, view+head+1, x1, view+head+m->row-1), strip);
    }
    // Its name goes beside the strip, level with the entry.
    UIShell_StripNamed *named = b.pointed.box ? &b.pointed : b.reached.box ? &b.reached : 0;
    if(named && !ui_any_ctx_menu_is_open() && !rd_drag_is_active())
    {
      F32 line = ui_top_font_size()*0.5f, top = named->box->rect.y0 - rect.y0 - line;
      UI_Box *beside = &ui_nil_box;
      UI_Rect(r2f32p(width+border+b.look.space_xs, top-1, width+border+b.look.space_xs+1, top))
      { beside = ui_build_box_from_key(0, ui_key_from_string(root->key, str8_lit("beside"))); }
      uishell_tool_strip_name_ui(beside, named->section, named->name, named->says, named->why);
    }
  }
  // What the keys reach comes into sight, once: the wheel may leave it.
  if(!ui_key_match(b.keyed, state->strip_keyed) && reveal_y >= 0) { uishell_tool_strip_reveal(clip, reveal_y, m->row, m->pad); rd_request_frame(); }
  state->strip_keyed = b.keyed;
  ui_signal_from_box(clip);
  ui_signal_from_box(root);
}

internal void
uishell_tool_strip_ui(RD_WindowState *ws, Rng2F32 rect, UIShell_ControlledSplit *split)
{
  uishell_tool_strip_drop_apply(ws, uishell_sidebar_init(ws));
  CFG_Node *owner = split->inventory.selected ? cfg_node_from_id(split->inventory.selected->id) : &cfg_nil_node;
  uishell_tool_strip_build(ws, rect, owner, dim_2f32(rect).x > 0 && dim_2f32(rect).y > 0 ? uishell_store_strip(owner) : 0);
}
