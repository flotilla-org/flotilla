// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

////////////////////////////////
//~ The store

global UIShell_Notices uishell_notices_state;
read_only global String8 uishell_notices_again = str8_lit_comp("Try again");

internal UIShell_Notices *
uishell_notices(void)
{
  UIShell_Notices *n = &uishell_notices_state;
  if(!n->store) { n->store = wheelhouse_notices_create(); n->again_arena = arena_alloc(); }
  return n;
}

// The time notices are kept and shown by, which a diagnostic sets.
internal WheelhouseNoticeTime
uishell_notices_now(void)
{
  WheelhouseNoticeTime now = rd_state->frame_replay.notice_time;
  if(now.us == 0) { now = (WheelhouseNoticeTime){now_time_us(), (S64)now_time_unix() + uishell_table_utc_offset()}; }
  return now;
}

internal String8
uishell_notice_place_bytes(Arena *arena, UIShell_NoticePlace *place)
{
  String8 payload = place->kind == UIShell_NoticePlaceKind_View ? str8_struct(&place->view) : place->kind == UIShell_NoticePlaceKind_File ? place->path : str8_zero();
  if(place->kind == UIShell_NoticePlaceKind_None) { return payload; }
  String8 bytes = {push_array(arena, U8, payload.size + 1), payload.size + 1};
  bytes.str[0] = (U8)place->kind;
  MemoryCopy(bytes.str + 1, payload.str, payload.size);
  return bytes;
}

internal UIShell_NoticePlace
uishell_notice_place(WheelhouseNotice *notice)
{
  UIShell_NoticePlace place = {0};
  if(notice->place_len == 0) { return place; }
  String8 payload = str8((U8 *)notice->place + 1, notice->place_len - 1);
  place.kind = notice->place[0];
  if(place.kind == UIShell_NoticePlaceKind_File) { place.path = payload; }
  else if(payload.size == sizeof(place.view)) { MemoryCopy(&place.view, payload.str, sizeof(place.view)); }
  else { place.kind = UIShell_NoticePlaceKind_None; }
  return place;
}

internal WheelhouseText
uishell_notice_text(String8 s)
{
  return (WheelhouseText){s.str, s.size};
}

internal U64
uishell_notice_post(CFG_ID window, String8 from, UIShell_NoticePlace place, String8 text, B32 just_done)
{
  UIShell_Notices *n = uishell_notices();
  Temp scratch = scratch_begin(0, 0);
  String8 place_bytes = uishell_notice_place_bytes(scratch.arena, &place);
  WheelhouseNoticePost post = {uishell_notice_text(str8_skip_chop_whitespace(text)), uishell_notice_text(from), window, place_bytes.str, place_bytes.size, just_done};
  U64 id = wheelhouse_notices_post(n->store, &post, uishell_notices_now());
  // One a view logs each frame is only counted once, and asks for no frame.
  if(id > n->last_id || just_done) { rd_request_frame(); }
  n->last_id = Max(n->last_id, id);
  scratch_end(scratch);
  return id;
}

////////////////////////////////
//~ Errors logged

internal B32
uishell_notices_from_begin(String8 from, String8 file)
{
  UIShell_Notices *n = uishell_notices();
  n->from = from;
  n->from_file = file;
  return 1;
}

internal void
uishell_notices_from_end(void)
{
  UIShell_Notices *n = uishell_notices();
  n->from = n->from_file = str8_zero();
}

internal B32
uishell_notices_person_acting(void)
{
  UIShell_Cmd *cmd = rd_state->running_cmd;
  return cmd != 0 && cmd->regs->automation == 0 && !str8_match(str8_prefix(cmd->name, 6), str8_lit("write_"), 0);
}

internal void
uishell_notice_log_error(String8 text)
{
  UIShell_Notices *n = uishell_notices();
  Temp scratch = scratch_begin(0, 0);
  UIShell_Regs *regs = uishell_regs();
  CFG_Node *view = rd_cfg_from_view(regs->view);
  UIShell_NoticePlace place = {0};
  String8 from = n->from;
  B32 just_done = 0;
  if(n->from_file.size) { place = (UIShell_NoticePlace){.kind = UIShell_NoticePlaceKind_File, .path = n->from_file}; }
  else if(from.size == 0)
  {
    if(view != &cfg_nil_node) { place = (UIShell_NoticePlace){.kind = UIShell_NoticePlaceKind_View, .view = regs->view}; }
    if(rd_state->running_cmd) { from = rd_display_from_code_name(rd_state->running_cmd->name); }
    if(from.size == 0 && view != &cfg_nil_node)
    {
      DR_FStrList title = rd_title_fstrs_from_cfg(scratch.arena, view, 0);
      from = dr_string_from_fstrs(scratch.arena, &title);
    }
    just_done = uishell_notices_person_acting();
  }
  if(from.size == 0) { from = str8_lit("Wheelhouse"); }
  U64 id = uishell_notice_post(regs->window, from, place, text, just_done);
  if(just_done && id)
  {
    arena_clear(n->again_arena);
    n->again.name = push_str8_copy(n->again_arena, rd_state->running_cmd->name);
    n->again.regs = push_array(n->again_arena, UIShell_Regs, 1);
    n->again.regs[0] = uishell_regs_copy(n->again_arena, rd_state->running_cmd->regs);
    n->again_id = id;
  }
  scratch_end(scratch);
}

////////////////////////////////
//~ The list

// The count's, in the footer or the title bar.
internal UI_Key
uishell_notices_count_key(void)
{
  return ui_key_from_string(ui_key_zero(), str8_lit("###notices_count"));
}

internal UI_Key
uishell_notices_list_key(void)
{
  return ui_key_from_string(ui_key_zero(), str8_lit("###notices_list"));
}

internal B32
uishell_notices_list_is_open(void)
{
  return ui_ctx_menu_is_open(uishell_notices_list_key());
}

internal UI_Key
uishell_notices_failure_key(void)
{
  return ui_key_from_string(ui_state->root->key, str8_lit("###notices_failure_menu"));
}

// Opens the list by the box `beside`, or by the failure's pop-up, which it
// must not cover: over it with the sidebar shown, else under it. Closes it
// when open.
internal void
uishell_notices_list_toggle(RD_WindowState *ws, UI_Key beside)
{
  UI_Key anchor = ws->notices.failing ? uishell_notices_failure_key() : beside;
  if(uishell_notices_list_is_open()) { ui_ctx_menu_close(); }
  else if(!ws->notices_in_title_bar) { ui_ctx_menu_open_above(uishell_notices_list_key(), anchor); }
  // The window's edge keeps it in.
  else { ui_ctx_menu_open(uishell_notices_list_key(), anchor, v2f32(0, dim_2f32(ui_box_from_key(anchor)->rect).y)); }
  rd_request_frame();
}

internal B32
uishell_notice_place_exists(UIShell_NoticePlace *place)
{
  return place->kind == UIShell_NoticePlaceKind_File ? properties_from_file_path(place->path).created != 0 :
         place->kind == UIShell_NoticePlaceKind_View ? rd_panel_exists(rd_panel_from_view(place->view)) : 0;
}

internal void
uishell_notice_go(RD_WindowState *ws, UIShell_NoticePlace *place)
{
  if(place->kind == UIShell_NoticePlaceKind_File) { uishell_cmd("open", .window = ws->cfg_id, .file_path = place->path); }
  else
  {
    CFG_Node *view = rd_cfg_from_view(place->view), *window = rd_window_from_cfg(view);
    CFG_Node *workspace = cfg_node_from_id(uishell_workspace_cfg_id_from_id(place->view.id));
    if(place->view.owner == RD_ViewOwnerKind_Workspace && workspace != &cfg_nil_node)
    { uishell_cmd("select_workspace", .window = window->id, .cfg = workspace->id); }
    uishell_cmd("focus_tab", .window = window->id, .panel = rd_panel_from_view(place->view), .tab = place->view, .view = place->view);
    uishell_cmd("focus_panel", .window = window->id, .panel = rd_panel_from_view(place->view));
  }
}

// What a notice says and offers in the list. The strings are the build's.
internal UIShell_NoticeRow
uishell_notice_row(WheelhouseNotice *notice, UIShell_NoticePlace *place)
{
  UIShell_NoticeRow row = {.text = push_str8_copy(ui_build_arena(), str8((U8 *)notice->text.data, notice->text.len))};
  row.from = push_str8f(ui_build_arena(), "From %S, %S", str8((U8 *)notice->from.data, notice->from.len), str8((U8 *)notice->when.data, notice->when.len));
  if(uishell_notice_place_exists(place)) { row.links[row.link_count++] = place->kind == UIShell_NoticePlaceKind_File ? str8_lit("Open the file") : str8_lit("Go there"); }
  row.links[row.link_count++] = str8_lit("Dismiss");
  return row;
}

// Lays the list out `w` wide in `parent`, or only measures it where that is 0.
internal F32
uishell_notices_list_rows(UIShell_Look *l, RD_WindowState *ws, UI_Box *parent, F32 w)
{
  WheelhouseNotices *store = uishell_notices()->store;
  WheelhouseNoticeTime now = uishell_notices_now();
  F32 y = 0, pad = l->space_m;
  // What takes over is first, by fleet, and can't be dismissed.
  WheelhouseText name = {0}, why = {0};
  U64 lost = 0;
  for(; ws->notices.failing && wheelhouse_notices_lost(store, lost, now, &name, &why); lost += 1)
  {
    String8 id = push_str8f(ui_build_arena(), "lost_%I64u", lost);
    if(lost != 0)
    {
      if(parent) { uishell_menu_rule(l, parent, &y, id); }
      else { y += 2*l->space_xs; }
    }
    UIShell_NoticeRow row = {.text = why.len ? push_str8_copy(ui_build_arena(), str8((U8 *)why.data, why.len)) : str8_lit("It doesn't answer."), .links = {uishell_notices_again}, .link_count = 1};
    row.from = push_str8f(ui_build_arena(), "From %S", str8((U8 *)name.data, name.len));
    U64 clicked = 1;
    y += l->space_xs;
    y += uishell_notice(l, parent, v2f32(pad, y), w - 2*pad, &row, id, &clicked);
    y += l->space_xs;
    if(clicked == 0) { uishell_subscriptions_retry(); }
  }
  WheelhouseNotice notice = {0};
  U64 dismissed = 0;
  for(U64 i = 0; wheelhouse_notices_get(store, i, now, &notice); i += 1)
  {
    UIShell_NoticePlace place = uishell_notice_place(&notice);
    UIShell_NoticeRow row = uishell_notice_row(&notice, &place);
    String8 id = push_str8f(ui_build_arena(), "notice_%I64u", notice.id);
    if(i + lost != 0)
    {
      if(parent) { uishell_menu_rule(l, parent, &y, id); }
      else { y += 2*l->space_xs; }
    }
    U64 clicked = row.link_count;
    y += l->space_xs;
    y += uishell_notice(l, parent, v2f32(pad, y), w - 2*pad, &row, id, &clicked);
    y += l->space_xs;
    if(clicked == row.link_count) { continue; }
    if(clicked + 1 == row.link_count) { dismissed = notice.id; }
    else { uishell_notice_go(ws, &place); ui_ctx_menu_close(); }
    rd_request_frame();
  }
  // Once it is read through, as it takes its notice's text with it.
  if(dismissed) { wheelhouse_notices_dismiss(store, dismissed); }
  return y;
}

// Settles what this frame of `ws` shows, before it is laid out.
internal void
uishell_notices_frame(RD_WindowState *ws)
{
  WheelhouseNotices *store = uishell_notices()->store;
  B32 listing = uishell_notices_list_is_open();
  if(listing) { wheelhouse_notices_listed(store); }
  B32 pointed = dim_2f32(ws->notices_popup_rect).x > 0 && contains_2f32(ws->notices_popup_rect, ui_mouse());
  ws->notices = wheelhouse_notices_frame(store, uishell_notices_now(), listing, pointed);
  uishell_notices()->failing = ws->notices.failing;
  if(ws->notices.due_us && rd_state->frame_replay.notice_time.us == 0) { rd_request_frame_at(ws->notices.due_us); }
}

// The list, while it is open: wider than a narrow sidebar, and scrolling when
// it is taller than most of the window.
internal void
uishell_notices_list_ui(RD_WindowState *ws)
{
  UIShell_Look look = uishell_look(), *l = &look;
  UI_CtxMenuCompact(uishell_notices_list_key())
  {
    if(ws->notices.count == 0 && !ws->notices.failing) { ui_ctx_menu_close(); }
    Vec2F32 window = dim_2f32(wm_window_facts(ws->os)->client_rect);
    F32 w = floor_f32(Min(l->px*30, window.x - 2*l->space_m));
    F32 h = uishell_notices_list_rows(l, ws, 0, w), shown = floor_f32(Min(h, window.y*0.7f));
    UI_Box *list = &ui_nil_box;
    UI_PrefWidth(ui_px(w, 1)) UI_PrefHeight(ui_px(shown, 1)) UI_ChildLayoutAxis(Axis2_Y)
    {
      list = ui_build_box_from_string(UI_BoxFlag_Clip|UI_BoxFlag_Scroll|UI_BoxFlag_ViewScrollY|UI_BoxFlag_ViewClampY|UI_BoxFlag_AllowOverflowY,
                                      str8_lit("###notices_list_rows"));
    }
    // Its rows are laid out from its width, which it has only once laid out.
    list->fixed_size = v2f32(w, shown);
    uishell_notices_list_rows(l, ws, list, w);
    UI_Parent(list) UI_PrefWidth(ui_px(1, 1)) UI_PrefHeight(ui_px(h, 1)) { ui_spacer(ui_px(h, 1)); }
    ui_signal_from_box(list);
  }
}

////////////////////////////////
//~ The pop-up

// Floats a notice over `edge`, or under it at the window's top, `open` of the
// way from the count's corner to where it returns that it ends up. No wider
// than `edge`, unless that is a narrow sidebar.
internal Rng2F32
uishell_notices_float(UIShell_Look *l, RD_WindowState *ws, Rng2F32 window, Rng2F32 edge, UIShell_NoticeRow *row, String8 id, F32 open, U64 *clicked)
{
  UI_Box *count = ui_box_from_key(uishell_notices_count_key());
  B32 below = ws->notices_in_title_bar;
  Vec2F32 corner = v2f32(edge.x1 - l->space_s, below ? edge.y0 : edge.y1);
  Rng2F32 from = ui_box_is_nil(count) ? r2f32(corner, corner) : count->rect;
  F32 room = from.x1 - edge.x0 - l->space_s, w = l->px*24;
  if(room >= l->px*16) { w = Min(w, room); }
  w = floor_f32(Min(w, dim_2f32(window).x - 2*l->space_s));
  F32 pad = l->space_m, h = uishell_notice(l, 0, v2f32(0, 0), w - 2*pad, row, id, 0) + 2*l->space_s;
  F32 x1 = Clamp(window.x0 + l->space_s + w, from.x1, window.x1 - l->space_s);
  F32 y0 = below ? edge.y1 + l->space_xs : edge.y0 - l->space_xs - h;
  Rng2F32 full = r2f32p(x1 - w, y0, x1, y0 + h);
  UI_Box *box = uishell_menu(l, ui_state->root, r2f32(mix_2f32(from.p0, full.p0, open), mix_2f32(from.p1, full.p1, open)), id);
  // Its words are where they end up, and the box opens over them.
  uishell_notice(l, box, v2f32(pad, l->space_s), w - 2*pad, row, id, clicked);
  ui_signal_from_box(box);
  return full;
}

// What takes over, until it is over, and past it what the person just did:
// over `edge`, the footer, or under it, the title bar. Built before what they
// lie over.
internal void
uishell_notices_popup_ui(RD_WindowState *ws, Rng2F32 window, Rng2F32 edge)
{
  WheelhouseNoticesShown *shown = &ws->notices;
  ws->notices_popup_rect = r2f32p(0, 0, 0, 0);
  UIShell_Notices *n = uishell_notices();
  UIShell_Look look = uishell_look(), *l = &look;
  if(shown->failing)
  {
    WheelhouseText words = wheelhouse_notices_failure(n->store);
    UIShell_NoticeRow row = {.text = push_str8_copy(ui_build_arena(), str8((U8 *)words.data, words.len)), .links = {uishell_notices_again, str8_lit("Details")}, .link_count = 2, .lasts = 1};
    F32 open = ui_anim(ui_key_from_string(ui_key_zero(), str8_lit("notices_failure_open")), 1.f, .initial = 0.f, .rate = rd_state->menu_animation_rate);
    U64 clicked = row.link_count;
    Rng2F32 rect = uishell_notices_float(l, ws, window, edge, &row, str8_lit("notices_failure"), open, &clicked);
    if(clicked == 0) { uishell_subscriptions_retry(); }
    if(clicked == 1) { uishell_notices_list_toggle(ws, uishell_notices_failure_key()); }
    if(ws->notices_in_title_bar) { edge.y1 = rect.y1; }
    else { edge.y0 = rect.y0; }
  }
  // One about no window shows where the person is.
  RD_WindowState *about = rd_window_state_from_cfg__existing(cfg_node_from_id(shown->popup_window));
  if(shown->popup == 0 || (about == &rd_nil_window_state ? ws->cfg_id != rd_state->last_focused_window : about != ws)) { return; }
  // Without animations it is there, then only the count is.
  B32 moves = rd_state->menu_animation_rate < 1.f;
  if(!moves && shown->shrunk > 0) { return; }
  WheelhouseNotice notice = {0};
  U64 i = 0;
  while(wheelhouse_notices_get(n->store, i, uishell_notices_now(), &notice) && notice.id != shown->popup) { i += 1; }
  if(notice.id != shown->popup) { return; }
  UIShell_NoticePlace place = uishell_notice_place(&notice);
  UIShell_NoticeRow row = uishell_notice_row(&notice, &place);
  // What to do about it now; the list has the rest.
  row.link_count = n->again_id == notice.id;
  row.links[0] = uishell_notices_again;
  F32 open = ui_anim(ui_key_from_stringf(ui_key_zero(), "notices_popup_%I64u", notice.id), 1.f, .initial = 0.f, .rate = rd_state->menu_animation_rate);
  open = Min(open, 1.f - Clamp(0.f, shown->shrunk, 1.f));
  U64 clicked = row.link_count;
  Rng2F32 full = uishell_notices_float(l, ws, window, edge, &row, str8_lit("notices_popup"), open, &clicked);
  if(open >= 1.f) { ws->notices_popup_rect = full; }
  if(clicked < row.link_count)
  {
    // It says so again if it fails again.
    wheelhouse_notices_dismiss(n->store, notice.id);
    n->again_id = 0;
    uishell_push_stored_cmd(n->again.name, n->again.regs);
    rd_request_frame();
  }
}

////////////////////////////////
//~ For diagnostics

// The newest notice's text, or empty. Borrowed until the store changes.
internal String8
uishell_notice_newest(void)
{
  WheelhouseNotice notice = {0};
  if(!wheelhouse_notices_get(uishell_notices()->store, 0, uishell_notices_now(), &notice)) { return str8_zero(); }
  return str8((U8 *)notice.text.data, notice.text.len);
}

internal void
uishell_notices_dismiss_all(void)
{
  WheelhouseNotice notice = {0};
  while(wheelhouse_notices_get(uishell_notices()->store, 0, uishell_notices_now(), &notice)) { wheelhouse_notices_dismiss(uishell_notices()->store, notice.id); }
}
