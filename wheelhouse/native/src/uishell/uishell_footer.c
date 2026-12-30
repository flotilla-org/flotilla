// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

//- The sidebar's footer (docs/design/notices.md): the shortcuts at its left
// and the notices' count at its right. While arranging, the sections that were
// closed are listed above it.

////////////////////////////////
//~ Shortcuts

// The commands a person can put in the footer. The first is always there.
read_only global String8 uishell_shortcut_commands[] =
{
  str8_lit_comp("user_settings"),
  str8_lit_comp("open_inbox"),
  str8_lit_comp("new"),
  str8_lit_comp("toggle_overview"),
  str8_lit_comp("connect"),
};

typedef struct UIShell_Shortcuts UIShell_Shortcuts;
struct UIShell_Shortcuts
{
  // Which of the commands, in the footer's order.
  U64 v[ArrayCount(uishell_shortcut_commands)];
  U64 count;
};

// Not saved: they are Settings alone again at the next launch.
global UIShell_Shortcuts uishell_shortcuts = {.count = 1};

internal U64
uishell_shortcut_index(U64 command)
{
  U64 i = 0;
  while(i < uishell_shortcuts.count && uishell_shortcuts.v[i] != command) { i += 1; }
  return i;
}

internal void
uishell_shortcut_add(U64 command)
{
  if(command >= ArrayCount(uishell_shortcut_commands) || uishell_shortcut_index(command) < uishell_shortcuts.count) { return; }
  uishell_shortcuts.v[uishell_shortcuts.count++] = command;
}

// Moves a shortcut to `to`, those between closing up; past the end removes it.
internal void
uishell_shortcut_move(U64 command, U64 to)
{
  U64 from = uishell_shortcut_index(command);
  if(from >= uishell_shortcuts.count || (to >= uishell_shortcuts.count && command == 0)) { return; }
  for(U64 i = from; i + 1 < uishell_shortcuts.count; i += 1) { uishell_shortcuts.v[i] = uishell_shortcuts.v[i+1]; }
  uishell_shortcuts.count -= 1;
  if(to > uishell_shortcuts.count) { return; }
  for(U64 i = uishell_shortcuts.count; i > to; i -= 1) { uishell_shortcuts.v[i] = uishell_shortcuts.v[i-1]; }
  uishell_shortcuts.v[to] = command;
  uishell_shortcuts.count += 1;
}

internal UI_Key
uishell_shortcut_key(UI_Box *footer, U64 command)
{
  return ui_key_from_stringf(footer->key, "shortcut_%S", uishell_shortcut_commands[command]);
}

////////////////////////////////
//~ The footer

// The mode itself: the look keys' glance is too short to add or bring back
// anything, and must not move the sidebar.
internal B32
uishell_footer_arranging(RD_WindowState *ws)
{
  return ws->arrange_state.arranging && !ws->arrange_state.looking;
}

// Dashes round `box`, for what can be arranged.
internal UI_BOX_CUSTOM_DRAW(uishell_dashed_edge_draw)
{
  Vec4F32 color = *(Vec4F32 *)user_data;
  Rng2F32 r = box->rect;
  F32 dash = floor_f32(box->font_size*0.4f), step = dash*2;
  // The corners stay open, which reads as rounded.
  for(F32 x = r.x0 + dash; x < r.x1 - dash; x += step)
  {
    F32 x1 = Min(x + dash, r.x1 - dash);
    dr_rect(r2f32p(x, r.y0, x1, r.y0 + 1), color, 0, 0, 0);
    dr_rect(r2f32p(x, r.y1 - 1, x1, r.y1), color, 0, 0, 0);
  }
  for(F32 y = r.y0 + dash; y < r.y1 - dash; y += step)
  {
    F32 y1 = Min(y + dash, r.y1 - dash);
    dr_rect(r2f32p(r.x0, y, r.x0 + 1, y1), color, 0, 0, 0);
    dr_rect(r2f32p(r.x1 - 1, y, r.x1, y1), color, 0, 0, 0);
  }
}

internal void
uishell_dashed_edge(UIShell_Look *l, Rng2F32 rect)
{
  Vec4F32 *color = push_array(ui_build_arena(), Vec4F32, 1);
  *color = l->raised_rule;
  UI_Rect(rect)
  { ui_box_equip_custom_draw(ui_build_box_from_key(UI_BoxFlag_Floating, ui_key_zero()), uishell_dashed_edge_draw, color); }
}

// The declared sections with no View: those the core records as closed, and
// any closed since the last commit. Returns how many, up to `max` in `out`.
internal U64
uishell_footer_closed_sections(RD_WindowState *ws, UIShell_SectionTitle *out, U64 max)
{
  UIShell_SidebarState *state = ws->sidebar;
  if(!uishell_sidebar_viewing(state)) { return 0; }
  uishell_sidebar_section_titles(state);
  U64 count = 0;
  for(U64 i = 0; i < state->title_count; i += 1)
  {
    if(state->titles[i].hidden || uishell_sidebar_region_view(cfg_node_from_id(ws->cfg_id), state->titles[i].key) != &cfg_nil_node) { continue; }
    if(count < max) { out[count] = state->titles[i]; }
    count += 1;
  }
  return count;
}

internal F32
uishell_footer_closed_height(UIShell_Look *l, RD_WindowState *ws)
{
  if(!uishell_footer_arranging(ws)) { return 0; }
  // Its heading, each section, and New section.
  return (uishell_footer_closed_sections(ws, 0, 0) + 2)*l->row_h + 2*l->space_xs;
}

internal F32
uishell_footer_row_height(UIShell_Look *l, RD_WindowState *ws)
{
  F32 h = uishell_sidebar_row_height();
  // Room for each shortcut's ×.
  return uishell_footer_arranging(ws) ? Max(h, l->control_h + l->space_m + l->space_s) : h;
}

// How tall it is in a sidebar `dim` large: at most half of it is the list of
// closed sections, which scrolls.
internal F32
uishell_sidebar_footer_height(RD_WindowState *ws, Vec2F32 dim)
{
  if(!ws->sidebar) { return uishell_sidebar_row_height(); }
  UIShell_Look l = uishell_look();
  return Min(dim.y, uishell_footer_row_height(&l, ws) + Min(uishell_footer_closed_height(&l, ws), floor_f32(dim.y*0.5f)));
}

// The sections that were closed, each with Bring back, and New section.
internal void
uishell_footer_closed_ui(UIShell_Look *l, Rng2F32 rect, UIShell_ControlledSplit *split, RD_WindowState *ws)
{
  Temp scratch = scratch_begin(0, 0);
  U64 count = uishell_footer_closed_sections(ws, 0, 0);
  UIShell_SectionTitle *closed = push_array(scratch.arena, UIShell_SectionTitle, count);
  uishell_footer_closed_sections(ws, closed, count);
  F32 w = dim_2f32(rect).x, h = uishell_footer_closed_height(l, ws), y = l->space_xs;
  UI_Box *list = &ui_nil_box;
  UI_Rect(rect) UI_ChildLayoutAxis(Axis2_Y)
  {
    list = ui_build_box_from_string(UI_BoxFlag_Floating|UI_BoxFlag_Clip|UI_BoxFlag_Scroll|UI_BoxFlag_ViewScrollY|UI_BoxFlag_ViewClampY|UI_BoxFlag_AllowOverflowY,
                                    str8_lit("###closed_sections"));
  }
  UI_Parent(list)
  {
    F32 pad = l->space_s;
    for(U64 i = 0; i < count + 2; i += 1, y += l->row_h)
    {
      B32 heading = i == 0, add = i == count + 1;
      String8 name = heading ? str8_lit("Closed sections") : add ? str8_lit("New section") : closed[i-1].title;
      String8 act = heading ? count ? str8_zero() : str8_lit("None") : add ? str8_lit("Add") : str8_lit("Bring back");
      String8 key = heading ? str8_lit("heading") : add ? str8_lit("new_section") : closed[i-1].key;
      F32 act_w = act.size ? uishell_link_width(l, act) : 0, line_y = y + floor_f32((l->row_h - l->line)/2);
      UI_Rect(r2f32p(pad, y, w - pad - act_w, y + l->row_h)) UI_TextPadding(0) UI_TextColor(heading ? l->text : l->muted) UI_Font(heading ? l->font_strong : l->font)
      { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###closed_%S", key), name); }
      if(heading)
      {
        UI_Rect(r2f32p(w - pad - act_w, y, w - pad, y + l->row_h)) UI_TextPadding(0) UI_TextColor(l->muted) UI_TextAlignment(UI_TextAlign_Right)
        { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###closed_none"), act); }
        continue;
      }
      Vec2F32 end = v2f32(w - pad - act_w - l->space_xs, line_y);
      F32 foot = line_y;
      if(uishell_link(l, list, &end, pad, w, &foot, act, push_str8f(scratch.arena, "restore_%S", key)))
      {
        if(add) { uishell_sidebar_new_section(ws->sidebar, split->owner_cfg); }
        else { uishell_sidebar_bring_back(split, key); }
        rd_request_frame();
      }
    }
    UI_PrefWidth(ui_px(1, 1)) UI_PrefHeight(ui_px(h, 1)) { ui_spacer(ui_px(h, 1)); }
  }
  ui_signal_from_box(list);
  scratch_end(scratch);
}

// The menu of what can be added.
internal void
uishell_footer_add_menu(UIShell_Look *l, UI_Key menu)
{
  UI_CtxMenuCompact(menu) UI_PrefWidth(ui_px(floor_f32(l->px*14), 1)) UI_PrefHeight(ui_px(l->row_h, 1)) UI_TextPadding(l->space_s)
  {
    for(U64 i = 0; i < ArrayCount(uishell_shortcut_commands); i += 1)
    {
      if(uishell_shortcut_index(i) < uishell_shortcuts.count) { continue; }
      String8 command = uishell_shortcut_commands[i];
      if(ui_clicked(uishell_sidebar_button(push_str8f(ui_build_arena(), "%S###add_shortcut_%S", rd_display_from_code_name(command), command))))
      {
        uishell_shortcut_add(i);
        ui_ctx_menu_close();
        rd_request_frame();
      }
    }
  }
}

// The shortcuts from `x0`: returns where they end. While arranging each can be
// dragged along the row, and all but Settings has an ×.
internal F32
uishell_footer_shortcuts_ui(UIShell_Look *l, UI_Box *footer, F32 x0, Rng1F32 y, B32 arranging)
{
  F32 size = l->control_h, step = size + (arranging ? l->space_s : 0), gone = 0;
  UIShell_Shortcuts shown = uishell_shortcuts;
  for(U64 i = 0; i < shown.count; i += 1)
  {
    U64 command = shown.v[i];
    String8 name = uishell_shortcut_commands[command];
    Rng2F32 at = r2f32p(x0 + i*step, y.min, x0 + i*step + size, y.min + size);
    if(arranging && command != 0)
    {
      // Built first, so it is over the icon and takes the press.
      F32 cross = floor_f32(l->px*0.9f);
      Rng2F32 corner = r2f32p(at.x1 - floor_f32(cross*0.6f), at.y0 - floor_f32(cross*0.4f), 0, 0);
      corner.p1 = add_2f32(corner.p0, v2f32(cross, cross));
      UI_Box *box = &ui_nil_box;
      UI_Rect(corner) UI_CornerRadius(floor_f32(cross/2)) UI_BackgroundColor(l->muted) UI_TextColor(l->background) UI_TextAlignment(UI_TextAlign_Center)
        UI_TextPadding(0) UI_FontSize(l->size*0.7f)
      {
        box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawBackground|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|
                                        UI_BoxFlag_DrawActiveEffects|UI_BoxFlag_DisableTextTrunc, "×###remove_shortcut_%S", name);
      }
      if(ui_clicked(ui_signal_from_box(box))) { uishell_shortcut_move(command, max_U64); rd_request_frame(); gone = 1; }
    }
    UI_Signal sig = uishell_button_icon(l, at, rd_icon_kind_from_code_name(name), str8_zero(), rd_display_from_code_name(name), 0, uishell_shortcut_key(footer, command));
    if(!arranging && ui_clicked(sig)) { uishell_cmd("run_command", .cmd_name = name); }
    if(arranging && !gone && ui_dragging(sig) && length_2f32(ui_drag_delta()) > UIShell_DragThresholdPT)
    {
      F32 along = (ui_mouse().x - footer->rect.x0 - x0)/step;
      U64 to = (U64)Clamp(0.f, along, (F32)(shown.count - 1));
      if(to != i) { uishell_shortcut_move(command, to); }
      rd_request_frame();
    }
  }
  return x0 + shown.count*step;
}

internal void
uishell_sidebar_footer_ui(Rng2F32 rect, UIShell_ControlledSplit *split)
{
  RD_WindowState *ws = rd_window_state_from_cfg__existing(split->owner_cfg);
  if(ws == &rd_nil_window_state || !ws->sidebar) { return; }
  UIShell_Look look = uishell_look(), *l = &look;
  B32 arranging = uishell_footer_arranging(ws);
  F32 row_h = Min(uishell_footer_row_height(l, ws), dim_2f32(rect).y);
  Rng2F32 row = r2f32p(rect.x0, rect.y1 - row_h, rect.x1, rect.y1);
  if(arranging && row.y0 > rect.y0) { uishell_footer_closed_ui(l, r2f32p(rect.x0, rect.y0, rect.x1, row.y0), split, ws); }
  Vec2F32 dim = dim_2f32(row);
  UI_Box *root;
  // The footer takes the focus it is built under, not focus of its own:
  // forced on, it became the window's default navigation root, built as it
  // is before the workspace's panels, and ate every View's arrow keys.
  UI_Focus(UI_FocusKind_Null) UI_Rect(row)
  { root = ui_build_box_from_string(UI_BoxFlag_Clip|UI_BoxFlag_DefaultFocusNav|(rd_panels_on_ground() || arranging ? 0 : UI_BoxFlag_DrawSideTop), str8_lit("###sidebar_footer")); }
  UI_Parent(root)
  {
    F32 pad = l->space_xs, y0 = arranging ? dim.y - l->control_h - l->space_xs : floor_f32((dim.y - l->control_h)/2);
    Rng1F32 y = r1f32(y0, y0 + l->control_h);
    // The count first: where there is no room it covers what is at the left,
    // which stays where it is.
    WheelhouseNoticesShown *shown = &ws->notices;
    F32 count_x = dim.x - pad;
    F32 room = dim.x - 2*pad - uishell_shortcuts.count*(l->control_h + (arranging ? l->space_s : 0));
    // Arranging, what can be added comes before what there is to read.
    B32 brief = arranging || uishell_count_width(l, shown->count, 0) > room;
    // While the sidebar slides away the title bar has it already.
    if(shown->count && !ws->notices_in_title_bar && (!arranging || uishell_count_width(l, shown->count, 1) + 2*l->control_h < room))
    {
      count_x -= uishell_count_width(l, shown->count, brief);
      UI_Signal sig = uishell_count(l, r2f32p(count_x, y.min, dim.x - pad, y.max), shown->count, brief, uishell_notices_list_is_open(), uishell_notices_count_key());
      if(ui_pressed(sig)) { uishell_notices_list_toggle(ws, root->key); }
    }
    F32 x = uishell_footer_shortcuts_ui(l, root, pad, y, arranging);
    if(arranging)
    {
      UI_Key menu = ui_key_from_string(root->key, str8_lit("add_shortcut_menu"));
      uishell_footer_add_menu(l, menu);
      if(uishell_shortcuts.count < ArrayCount(uishell_shortcut_commands))
      {
        // In words where there is room.
        F32 line_y = y.min + floor_f32((l->control_h - l->line)/2);
        String8 label = str8_lit("+ Add shortcut");
        if(x + 2*l->space_xs + uishell_link_width(l, label) > count_x) { label = str8_lit("+"); }
        Vec2F32 end = v2f32(x, line_y);
        F32 foot = line_y;
        if(uishell_link(l, root, &end, x, dim.x*2, &foot, label, str8_lit("add_shortcut")))
        { ui_ctx_menu_open_above(menu, root->key); rd_request_frame(); }
      }
      uishell_dashed_edge(l, r2f32p(l->space_xs, l->space_xs, dim.x - l->space_xs, dim.y - 1));
    }
    else
    {
      // What the title bar has no room for (ADR-0006), and New workspace while
      // Workspaces isn't showing it.
      RD_ChromeElementKind relocated[] = {RD_ChromeElementKind_NewWorkspace, RD_ChromeElementKind_RevealWorkspace, RD_ChromeElementKind_OverviewToggle};
      for(U64 i = 0; i < ArrayCount(relocated); i += 1)
      {
        if(ws->chrome_niche[relocated[i]] != RD_ChromeNiche_SidebarActions) { continue; }
        // Its own box, as the button's parts would take a rectangle set here.
        UI_Box *slot = &ui_nil_box;
        UI_Rect(r2f32p(x, y.min, x + l->control_h, y.max)) UI_ChildLayoutAxis(Axis2_X) { slot = ui_build_box_from_key(UI_BoxFlag_Floating, ui_key_zero()); }
        UI_Parent(slot) UI_PrefWidth(ui_pct(1, 0)) UI_PrefHeight(ui_pct(1, 0))
        {
          switch(relocated[i])
          {
            case RD_ChromeElementKind_NewWorkspace: { rd_chrome_build_new_workspace(split->owner_cfg); }break;
            case RD_ChromeElementKind_RevealWorkspace: { rd_chrome_build_reveal_workspace(split->owner_cfg); }break;
            default: { rd_chrome_build_overview_toggle(ws); }break;
          }
        }
        x += l->control_h;
      }
    }
  }
}
