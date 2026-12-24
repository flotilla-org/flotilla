// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Opening an inbox as a workspace: its list, and a View beside it that
// follows what is selected (docs/core/sidebar-design/inbox.md).

// The list takes this share of the workspace's width, the item the rest.
#define UISHELL_INBOX_LIST_SHARE 0.42f

// The View in `owner`'s workspace that shows the table `link` names, or nil.
internal RD_ViewAddress
uishell_inbox_list(CFG_Node *owner, String8 link)
{
  RD_Arrangement *a = rd_arrangement_live(uishell_store_owner(owner));
  for(RD_ArrangementPanel *p = a->root; p != &rd_nil_arrangement_panel; p = rd_arrangement_next(a->root, p))
  {
    for(RD_ArrangementTab *t = p->first_tab; t; t = t->next)
    {
      CFG_Node *view = rd_cfg_from_view(t->view);
      if(str8_match(view->string, str8_lit("table"), 0) && str8_match(rd_expr_from_cfg(view), link, 0)) { return t->view; }
    }
  }
  return rd_nil_view_address;
}

// Opens the inbox of `entity`, labelled `label` in the sidebar.
internal void
uishell_inbox_open_of(UIShell_SidebarState *state, CFG_Node *window, WheelhouseEntity entity, String8 label)
{
  Temp scratch = scratch_begin(0, 0);
  char *error = 0, *participant = wheelhouse_inbox_participant(state->core, entity, &error);
  if(uishell_sidebar_result(state, participant != 0, error))
  { uishell_inbox_open(window, str8_cstring(participant), push_str8f(scratch.arena, "Inbox of %S", label), str8_zero()); }
  wheelhouse_string_free(participant);
  scratch_end(scratch);
}

// Shows the inbox of the participant at `address`, or of the person here when
// empty, at `item` if one is given: the window's workspace of it, or a new
// one named `name`.
internal void
uishell_inbox_open(CFG_Node *window, String8 address, String8 name, String8 item)
{
  if(window == &cfg_nil_node) { return; }
  Temp scratch = scratch_begin(0, 0);
  char *made = wheelhouse_inbox_link(uishell_sidebar_text(address));
  String8 link = push_str8_copy(scratch.arena, str8_cstring(made));
  wheelhouse_string_free(made);
  item = push_str8_copy(scratch.arena, item);
  CFG_Node *owner = &cfg_nil_node;
  RD_ViewAddress list = rd_nil_view_address;
  for(CFG_Node *child = window->first; child != &cfg_nil_node && rd_view_address_is_nil(list); child = child->next)
  {
    if(!str8_match(child->string, str8_lit("workspace"), 0)) { continue; }
    owner = child;
    list = uishell_inbox_list(child, link);
  }
  if(!rd_view_address_is_nil(list)) { uishell_cmd("select_workspace", .window = window->id, .cfg = owner->id); }
  else
  {
    owner = uishell_new_workspace_in(window, name.size ? name : str8_lit("Inbox"), str8_zero(), str8_zero());
    if(owner == &cfg_nil_node) { scratch_end(scratch); return; }
    RD_PanelOwner panel_owner = uishell_store_owner(owner);
    RD_Arrangement *a = rd_arrangement_from_panel_owner(scratch.arena, panel_owner);
    RD_PanelID panel = rd_arrangement_clear(a);
    CFG_Node *view = rd_cfg_from_view(rd_new_view_tab(a, panel, str8_lit("table"), link));
    uishell_store_set_setting(view, str8_lit("label"), str8_lit("Inbox"));
    rd_arrangement_set(a);
    rd_panel_focus_mark(rd_panel_address(panel_owner, panel));
    // The follower names the list's Slot, which it has once it is committed.
    CFG_Node *committed = &cfg_nil_node;
    UIShell_SidebarState *sidebar = uishell_store_state_from_view(view, &committed);
    if(sidebar) { uishell_store_sync_owner(sidebar, owner, 0); }
    list = uishell_inbox_list(owner, link);
    uishell_follow_beside(list);
    a = rd_arrangement_from_panel_owner(scratch.arena, panel_owner);
    if(a->root->child_count == 2)
    {
      a->root->first->weight = UISHELL_INBOX_LIST_SHARE;
      a->root->last->weight = 1.f - UISHELL_INBOX_LIST_SHARE;
      rd_arrangement_set(a);
    }
  }
  if(item.size)
  {
    WheelhouseTable *table = uishell_table_from_view(list);
    if(table)
    {
      wheelhouse_table_select(table, uishell_sidebar_text(item));
      wheelhouse_table_tab_set(table, 0);
    }
    else { uishell_store_set_setting(rd_cfg_from_view(list), str8_lit("selected"), item); }
    // Where only one of the two fits, the item is what was asked for: entered
    // once the list has it (uishell_follow_report).
    uishell_store_set_setting(rd_cfg_from_view(list), str8_lit("enter"), str8_lit("1"));
  }
  uishell_follow_focus(list);
  rd_request_frame();
  scratch_end(scratch);
}
