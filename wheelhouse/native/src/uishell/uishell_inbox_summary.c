// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What waits on whoever is here, at the head of the sidebar: a line with how
// many, and as many of them under it as the user drew it out to
// (docs/core/sidebar-design/inbox.md).

#define UISHELL_INBOX_SUMMARY_FEW  3
#define UISHELL_INBOX_SUMMARY_MORE 6
#define UISHELL_INBOX_SUMMARY_MAX  12

typedef struct UIShell_InboxSummary UIShell_InboxSummary;
struct UIShell_InboxSummary
{
  WheelhouseTable *table;
  // The daemon the table is read from, and when it was last read.
  U64 of;
  U64 frame;
};

global UIShell_InboxSummary uishell_inbox_summary = {0};

// The summary's table, once its daemon has said who is here; NULL before.
internal WheelhouseTable *
uishell_inbox_summary_table(UIShell_Subscription *s)
{
  UIShell_InboxSummary *summary = &uishell_inbox_summary;
  F32 line = uishell_sidebar_row_height();
  U64 of = u64_hash_from_str8(s->id) ^ u64_hash_from_str8(s->daemon) ^ (U64)s->tables;
  if(summary->table && summary->of != of)
  {
    wheelhouse_table_free(summary->table);
    summary->table = 0;
  }
  if(!summary->table)
  {
    char *link = wheelhouse_inbox_waiting_link();
    summary->table = wheelhouse_tables_provider_open_table(s->tables, uishell_sidebar_text(str8_cstring(link)), line, line, uishell_table_utc_offset(), wm_send_wakeup_event);
    summary->of = of;
    wheelhouse_string_free(link);
  }
  if(summary->table && summary->frame != rd_state->frame_index)
  {
    summary->frame = rd_state->frame_index;
    U64 now = now_time_us();
    U64 wake = wheelhouse_table_frame(summary->table, line, line*(UISHELL_INBOX_SUMMARY_MAX + 2), now);
    for(BinnacleEffect effect; binnacle_grid_poll_effect(wheelhouse_table_grid(summary->table), &effect);) {}
    if(wake != WHEELHOUSE_TABLE_NEVER) { rd_request_frame_at(now + wake); }
  }
  return summary->table;
}

// How many of what waits `window`'s summary lists.
internal U64
uishell_inbox_summary_lines(CFG_Node *window)
{
  String8 saved = uishell_store_setting(window, str8_lit("inbox_lines"));
  return saved.size ? Min(u64_from_str8(saved, 10), UISHELL_INBOX_SUMMARY_MAX) : UISHELL_INBOX_SUMMARY_FEW;
}

internal void
uishell_inbox_summary_set_lines(CFG_Node *window, U64 lines)
{
  Temp scratch = scratch_begin(0, 0);
  uishell_store_set_setting(window, str8_lit("inbox_lines"), push_str8f(scratch.arena, "%llu", (unsigned long long)Min(lines, UISHELL_INBOX_SUMMARY_MAX)));
  scratch_end(scratch);
  rd_request_frame();
}

// One line, a few, more, and one line again.
internal void
uishell_inbox_summary_step(CFG_Node *window)
{
  U64 lines = uishell_inbox_summary_lines(window);
  uishell_inbox_summary_set_lines(window, lines < UISHELL_INBOX_SUMMARY_FEW ? UISHELL_INBOX_SUMMARY_FEW :
                                          lines < UISHELL_INBOX_SUMMARY_MORE ? UISHELL_INBOX_SUMMARY_MORE : 0);
}

internal UI_Signal
uishell_inbox_summary_line(UIShell_Look *l, UI_Box *root, F32 *y, F32 height, F32 indent, String8 text, Vec4F32 color, String8 id)
{
  UI_Box *box = &ui_nil_box;
  UI_Parent(root) UI_Rect(r2f32p(l->space_xs, *y, root->fixed_size.x - l->space_xs, *y + height)) UI_CornerRadius(l->radius_small) UI_TextPadding(indent) UI_TextColor(color)
  {
    box = ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_Clickable|UI_BoxFlag_DrawText|UI_BoxFlag_DrawHotEffects|UI_BoxFlag_DrawActiveEffects, "###inbox_line_%S", id);
    ui_box_equip_display_string(box, text);
  }
  *y += height;
  return ui_signal_from_box(box);
}

// Draws the summary at the head of `rect` and returns its height: 0 with no
// daemon to ask.
internal F32
uishell_inbox_summary_ui(Rng2F32 rect, CFG_Node *window)
{
  UIShell_Subscription *s = uishell_subscriptions.first;
  if(!s || !s->tables) { return 0; }
  UIShell_Look look = uishell_look(), *l = &look;
  Vec2F32 dim = dim_2f32(rect);
  F32 row = uishell_sidebar_row_height();
  U64 wanted = uishell_inbox_summary_lines(window), total = 0;
  // The sections keep the greater part of a short sidebar.
  U64 fits = (U64)Max(0.f, dim.y*0.4f/row - 1);
  WheelhouseTableLine *lines = push_array(ui_build_arena(), WheelhouseTableLine, UISHELL_INBOX_SUMMARY_MAX + 1);
  // "1 more" would take the line that one can have.
  U64 most = Min(wanted, fits), count = wheelhouse_table_lines(uishell_inbox_summary_table(s), lines, most ? most + 1 : 0, &total);
  if(total > count) { count = Min(count, most); }
  B32 more = count != 0 && total > count;
  F32 seam = Max(4.f, floor_f32(l->px*0.4f)), y = l->space_xs, height = y + row*(1 + count + more) + seam;

  UI_Box *root = &ui_nil_box;
  UI_Focus(UI_FocusKind_Null) UI_Rect(r2f32p(rect.x0, rect.y0, rect.x1, rect.y0 + height)) UI_FixedWidth(dim.x)
  { root = ui_build_box_from_string(UI_BoxFlag_Clip, str8_lit("###inbox_summary")); }
  F32 indent = floor_f32(l->px*1.2f);
  UI_Signal head = {0};
  RD_Font(RD_FontSlot_MainSemibold) { head = uishell_inbox_summary_line(l, root, &y, row, indent, str8_lit("Inbox"), l->text, str8_lit("head")); }
  if(total)
  {
    String8 text = push_str8f(ui_build_arena(), "%llu", (unsigned long long)total);
    UI_Parent(head.box) UI_Rect(r2f32p(0, 0, head.box->fixed_size.x, row)) UI_TextAlignment(UI_TextAlign_Right) UI_TextPadding(l->space_s) UI_TextColor(l->text) RD_Font(RD_FontSlot_MainSemibold)
    { ui_box_equip_display_string(ui_build_box_from_stringf(UI_BoxFlag_Floating|UI_BoxFlag_DrawText, "###inbox_count"), text); }
  }
  B32 open = ui_clicked(head) != 0;
  String8 item = {0};
  for(U64 i = 0; i < count; i += 1)
  {
    String8 address = uishell_sidebar_string(lines[i].address);
    if(ui_clicked(uishell_inbox_summary_line(l, root, &y, row, 2*indent, push_str8_copy(ui_build_arena(), uishell_sidebar_string(lines[i].text)), l->text, address))) { open = 1, item = address; }
  }
  if(more)
  {
    String8 text = push_str8f(ui_build_arena(), "%llu more", (unsigned long long)(total - count));
    open = ui_clicked(uishell_inbox_summary_line(l, root, &y, row, 2*indent, text, l->muted, str8_lit("more"))) || open;
  }

  // The seam: drag to list more or fewer; a double-click gives the usual few.
  Rng2F32 edge = r2f32p(0, height - seam, dim.x, height);
  UI_Parent(root) UI_Rect(edge)
  {
    ui_set_next_hover_cursor(WM_Cursor_UpDown);
    UI_Signal sig = ui_signal_from_box(ui_build_box_from_string(UI_BoxFlag_Floating|UI_BoxFlag_Clickable, str8_lit("###inbox_summary_seam")));
    if(ui_hovering(sig) || ui_dragging(sig)) UI_Rect(r2f32p(l->space_s, height - 2, dim.x - l->space_s, height)) UI_BackgroundColor(l->rule)
    { ui_build_box_from_string(UI_BoxFlag_Floating|UI_BoxFlag_DrawBackground, str8_lit("###inbox_summary_rule")); }
    if(ui_double_clicked(sig)) { ui_kill_action(); uishell_inbox_summary_set_lines(window, UISHELL_INBOX_SUMMARY_FEW); }
    else if(ui_pressed(sig)) { F32 from = (F32)(count + more); ui_store_drag_struct(&from); }
    else if(ui_dragging(sig) && abs_f32(ui_drag_delta().y) >= 1)
    { uishell_inbox_summary_set_lines(window, (U64)Max(0.f, floor_f32(*ui_get_drag_struct(F32) + ui_drag_delta().y/row + 0.5f))); }
  }
  if(open) { uishell_inbox_open(window, str8_zero(), str8_zero(), item); }
  return height;
}
