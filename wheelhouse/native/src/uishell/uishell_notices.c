// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

////////////////////////////////
//~ The store

global UIShell_Notices uishell_notices_state;

internal UIShell_Notices *
uishell_notices(void)
{
  UIShell_Notices *n = &uishell_notices_state;
  if(!n->store) { n->store = wheelhouse_notices_create(); }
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

internal void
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
  uishell_notice_post(regs->window, from, place, text, just_done);
  scratch_end(scratch);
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
