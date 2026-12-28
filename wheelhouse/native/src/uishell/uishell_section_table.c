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
  // The most rows a section has had room for.
  U64 room;
};

global Arena *uishell_section_tables_arena = 0;
global UIShell_SectionTable *uishell_section_tables = 0;

// The table of `link`, holding at least `room` rows, once its daemon has said who
// is here; NULL before.
internal WheelhouseTable *
uishell_section_table(String8 link, U64 room)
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
  if(room > t->room) { t->room = room; rd_request_frame(); }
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
    // Its header, and one row beyond those shown.
    U64 wake = wheelhouse_table_frame(t->table, line, line*(t->room + 2), now);
    for(BinnacleEffect effect; binnacle_grid_poll_effect(wheelhouse_table_grid(t->table), &effect);) {}
    if(wake != WHEELHOUSE_TABLE_NEVER) { rd_request_frame_at(now + wake); }
  }
  return t->table;
}

// How many rows the table of `link` has.
internal U64
uishell_section_table_total(String8 link)
{
  U64 total = 0;
  wheelhouse_table_lines(uishell_section_table(link, 0), 0, 0, &total);
  return total;
}

// Choosing a table section's heading, or its row at `address`.
internal void
uishell_section_table_open(CFG_Node *window, U32 opens, String8 address)
{
  if(opens == WHEELHOUSE_OPENS_INBOX) { uishell_inbox_open(window, str8_zero(), str8_zero(), address); }
}
