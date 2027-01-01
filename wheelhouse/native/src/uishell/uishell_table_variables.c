// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// A table and its workspace's variables: the row selected sets one, and its
// rows can be narrowed by others (docs/core/sidebar-design/following-panels.md).

// Before each of a table's frames: narrows it by the workspace's variables
// its link names, and takes the item its View was asked to show
// (uishell_template_open), in the tab that lists what waits.
internal void
uishell_table_prepare(RD_ViewAddress view, WheelhouseTable *table)
{
  UIShell_FollowSlot slot = uishell_follow_slot(view);
  if(slot.sidebar) { wheelhouse_table_bind(table, slot.sidebar->core, slot.workspace); }
  CFG_Node *cfg = rd_cfg_from_view(view);
  String8 item = uishell_store_setting(cfg, str8_lit("choose"));
  if(item.size)
  {
    wheelhouse_table_select(table, uishell_sidebar_text(item));
    wheelhouse_table_tab_set(table, 0);
    uishell_store_drop_setting(cfg, str8_lit("choose"));
  }
}

// The provider of `view`'s subjects: the subscription it reads.
internal String8
uishell_table_source(RD_ViewAddress view)
{
  String8 provider = rd_view_setting_from_view(view, str8_lit("provider"));
  return provider.size || !uishell_subscriptions.first ? provider : uishell_subscriptions.first->id;
}

// After each of a table's frames: the row selected, when that changed.
internal void
uishell_table_report(RD_ViewAddress view, WheelhouseTable *table)
{
  // Until it has its Slot, what is selected waits in the table.
  UIShell_FollowSlot slot = uishell_follow_slot(view);
  if(!slot.sidebar) { return; }
  String8 output = str8_lit("row");
  WheelhouseText key = uishell_sidebar_text(slot.key);
  WheelhouseTableActs message = {0};
  WheelhouseText address = {0};
  wheelhouse_selection_stands(slot.sidebar->core, slot.workspace, key, wheelhouse_table_message(table, &message, &address));
  B32 changed = wheelhouse_table_poll_selection(table);
  WheelhouseTableSelection row = {0};
  B32 some = wheelhouse_table_selection(table, &row);
  B32 entering = some && uishell_store_setting(rd_cfg_from_view(view), str8_lit("enter")).size != 0;
  // A table can outlive the core it told.
  if(!changed && !entering && (!some || wheelhouse_selection_known(slot.sidebar->core, slot.workspace, key, uishell_sidebar_text(output)))) { return; }
  Temp scratch = scratch_begin(0, 0);
  WheelhouseSelection selection = {row.item, row.title, 0, row.about_count, row.text};
  if(row.about_count)
  {
    String8 provider = uishell_table_source(view);
    if(!provider.size) { selection.about_count = 0; }
    WheelhouseEntity *about = push_array(scratch.arena, WheelhouseEntity, row.about_count);
    for(U64 i = 0; i < row.about_count; i += 1) { about[i] = (WheelhouseEntity){uishell_sidebar_text(provider), row.about[i].kind, row.about[i].address}; }
    selection.about = about;
  }
  uishell_follow_set(&slot, output, some ? &selection : 0);
  rd_view_setting_set(view, str8_lit("selected"), some ? uishell_sidebar_string(row.item) : str8_zero());
  scratch_end(scratch);
}
