// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The tables whose rows sidebar sections list (docs/core/sidebar-design/inbox.md),
// one per link, whichever windows show it.

typedef struct UIShell_SectionTable UIShell_SectionTable;
struct UIShell_SectionTable
{
  UIShell_SectionTable *next;
  String8 link;
  WheelhouseTable *table;
  // The daemon the table is read from, and when it was last read.
  U64 of;
  U64 frame;
};

global Arena *uishell_section_tables_arena = 0;
global UIShell_SectionTable *uishell_section_tables = 0;

// The table of `link`, once its daemon has said who is here; NULL before.
internal WheelhouseTable *
uishell_section_table(String8 link)
{
  UIShell_Subscription *s = uishell_subscriptions.first;
  if(!s || !s->tables) { return 0; }
  UIShell_SectionTable *t = uishell_section_tables;
  for(; t && !str8_match(t->link, link, 0); t = t->next) {}
  if(!t)
  {
    if(!uishell_section_tables_arena) { uishell_section_tables_arena = arena_alloc(); }
    t = push_array(uishell_section_tables_arena, UIShell_SectionTable, 1);
    t->link = push_str8_copy(uishell_section_tables_arena, link);
    SLLStackPush(uishell_section_tables, t);
  }
  F32 line = uishell_sidebar_row_height();
  U64 of = u64_hash_from_str8(s->id) ^ u64_hash_from_str8(s->daemon) ^ (U64)s->tables;
  if(t->table && t->of != of)
  {
    wheelhouse_table_free(t->table);
    t->table = 0;
  }
  if(!t->table)
  {
    t->table = wheelhouse_tables_provider_open_table(s->tables, uishell_sidebar_text(t->link), line, line, uishell_table_utc_offset(), wm_send_wakeup_event);
    t->of = of;
  }
  if(t->table && t->frame != rd_state->frame_index)
  {
    t->frame = rd_state->frame_index;
    U64 now = now_time_us();
    // Its sections read their lines themselves, so the Grid shows none.
    U64 wake = wheelhouse_table_frame(t->table, line, line, now);
    for(BinnacleEffect effect; binnacle_grid_poll_effect(wheelhouse_table_grid(t->table), &effect);) {}
    if(wake != WHEELHOUSE_TABLE_NEVER) { rd_request_frame_at(now + wake); }
  }
  return t->table;
}

// A diagnostic's rows, in place of a daemon's: this many, each `message:N`.
global U64 uishell_section_table_canned;

internal void
uishell_section_tables_settle(UIShell_SidebarState *state, CFG_ID window)
{
  B32 told = 0;
  for(UIShell_SectionTable *t = uishell_section_tables; t; t = t->next) { told |= wheelhouse_table_settle(t->table, state->core, window) != 0; }
  if(told) { rd_request_frame(); }
}

// The refusals the rows of the table of `link` have to say, in the rows' order,
// with their heights in a sidebar `width` wide.
internal UIShell_SectionSaid *
uishell_section_table_said(Arena *arena, String8 link, F32 width, U64 *count)
{
  WheelhouseTable *table = uishell_section_table_canned ? 0 : uishell_section_table(link);
  *count = wheelhouse_table_refusals(table, 0, 0);
  UIShell_SectionSaid *said = push_array(arena, UIShell_SectionSaid, *count);
  if(*count == 0) { return said; }
  Temp scratch = scratch_begin(&arena, 1);
  WheelhouseTableRefusal *refusals = push_array(scratch.arena, WheelhouseTableRefusal, *count);
  wheelhouse_table_refusals(table, refusals, *count);
  for(U64 i = 0; i < *count; i += 1)
  { said[i] = (UIShell_SectionSaid){refusals[i].position, uishell_sidebar_said_height((UIShell_SidebarNode){.refusal = refusals[i].reason}, 0, width)}; }
  scratch_end(scratch);
  return said;
}

internal F32
uishell_section_table_said_height(String8 link, F32 width)
{
  Temp scratch = scratch_begin(0, 0);
  U64 count = 0;
  F32 height = 0;
  UIShell_SectionSaid *said = uishell_section_table_said(scratch.arena, link, width, &count);
  for(U64 i = 0; i < count; i += 1) { height += said[i].height; }
  scratch_end(scratch);
  return height;
}

// Where row `row` starts, below what the rows above it say.
internal F32
uishell_section_table_row_top(UIShell_SectionSaid *said, U64 count, F32 row_height, U64 row)
{
  F32 top = row*row_height;
  for(U64 i = 0; i < count && said[i].row < row; i += 1) { top += said[i].height; }
  return top;
}

// The row at `y`, or whose refusal is.
internal U64
uishell_section_table_row_at(UIShell_SectionSaid *said, U64 count, F32 row_height, F32 y)
{
  for(U64 i = 0; i < count; i += 1)
  {
    F32 end = (said[i].row+1)*row_height;
    if(y < end) { break; }
    if(y < end + said[i].height) { return said[i].row; }
    y -= said[i].height;
  }
  return (U64)(Max(0.f, y)/row_height);
}

// Up to `room` rows of the table of `link` from row `first`, `*count` of them.
internal WheelhouseTableLine *
uishell_section_table_lines(Arena *arena, String8 link, U64 first, U64 room, U64 *count)
{
  WheelhouseTableLine *lines = push_array(arena, WheelhouseTableLine, room+1);
  if(uishell_section_table_canned)
  {
    for(*count = 0; *count < room && first+*count < uishell_section_table_canned; *count += 1)
    {
      lines[*count].kind = uishell_sidebar_text(str8_lit("message"));
      lines[*count].address = uishell_sidebar_text(push_str8f(arena, "message:%I64u", first+*count));
      lines[*count].text = uishell_sidebar_text(push_str8f(arena, "Question %I64u about the harbour wall", first+*count+1));
    }
    return lines;
  }
  U64 total = 0;
  *count = wheelhouse_table_lines(uishell_section_table(link), first, lines, room, &total);
  return lines;
}

// How many rows the table of `link` has.
internal U64
uishell_section_table_total(String8 link)
{
  if(uishell_section_table_canned) { return uishell_section_table_canned; }
  U64 total = 0;
  wheelhouse_table_lines(uishell_section_table(link), 0, 0, 0, &total);
  return total;
}

// Choosing a table section's heading, or its row at `address`.
internal void
uishell_section_table_open(CFG_Node *window, String8 opens, String8 address)
{
  if(opens.size) { uishell_template_open(window, opens, str8_zero(), str8_zero(), address); }
}
