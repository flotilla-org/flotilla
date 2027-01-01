// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The picker's workspace: + opens it, leaving it without starting anything
// closes it, and a local kind is made in it. Runs after the other sidebar
// diagnostics on their window; the picker's page has its own
// (uishell_picker_page_diagnostics.c).

#define PickerCheck(cond, msg) do { if(!(cond)) { ok = 0; fprintf(stderr, "FAIL picker: %s\n", msg); } } while(0)

// Whether `node` or a descendant is named `name`, with a descendant named
// `value` when that is given.
internal B32
uishell_picker_diagnostics_has(CFG_Node *node, String8 name, String8 value)
{
  if(str8_match(node->string, name, 0))
  {
    if(!value.size) { return 1; }
    for(CFG_Node *c = node->first; c != &cfg_nil_node; c = c->next)
    { if(uishell_picker_diagnostics_has(c, value, str8_zero())) { return 1; } }
  }
  for(CFG_Node *c = node->first; c != &cfg_nil_node; c = c->next)
  { if(uishell_picker_diagnostics_has(c, name, value)) { return 1; } }
  return 0;
}

internal B32
uishell_picker_diagnostics(CFG_Node *window)
{
  B32 ok = 1;
  RD_WindowState *ws = rd_window_state_from_cfg__existing(window);
  UIShell_SidebarState *state = ws != &rd_nil_window_state ? uishell_sidebar_init(ws) : 0;
  PickerCheck(state && state->core, "sidebar fixture core");
  if(!ok) { return 0; }
  CFG_ID before = ws->root_controlled_split_selected_workspace_id;

  //- + opens the picker, selected, its one View.
  CFG_Node *picker = uishell_picker_open(window, str8_zero(), str8_zero());
  CFG_ID picker_id = picker->id;
  UIShell_WorkspaceId id = uishell_workspace_id_from_cfg(picker);
  PickerCheck(picker != &cfg_nil_node && ws->root_controlled_split_selected_workspace_id == picker_id, "+ opens the picker selected");
  PickerCheck(uishell_picker_diagnostics_has(picker, str8_lit("picker"), str8_zero()) &&
              !uishell_picker_diagnostics_has(picker, str8_lit("text"), str8_zero()), "its workspace shows only the picker");
  PickerCheck(str8_match(rd_label_from_cfg(picker), str8_lit("New…"), 0), "its row says so until something is started");
  uishell_picker_tick();
  PickerCheck(uishell_workspace_node_from_id(window, id) != &cfg_nil_node, "a picker stays while it is shown");

  //- Left without starting, it closes, and what it had typed waits for the
  //  window's next picker.
  Temp scratch = scratch_begin(0, 0);
  String8 typed = push_str8f(scratch.arena, "%05000d half a thought", 0);
  {
    UIShell_Picker *left = uishell_picker_find(window->id, id);
    UIShell_TextField message = {0};
    uishell_text_field_set(&message, typed);
    if(left) { uishell_picker_text_keep(&left->text, &message); }
    uishell_text_field_release(&message);
  }
  ws->root_controlled_split_selected_workspace_id = before;
  uishell_picker_tick();
  PickerCheck(uishell_workspace_node_from_id(window, id) == &cfg_nil_node && uishell_picker_count == 0, "a picker left unstarted vanishes");
  UIShell_PickerDraft *draft = uishell_picker_draft(window->id, 0);
  PickerCheck(draft && str8_match(draft->text.v, typed, 0), "what it had typed is kept as a draft, however long");
  if(draft) { draft->window = 0; uishell_picker_text_release(&draft->text); }
  scratch_end(scratch);

  //- A terminal is made in the picker's own workspace, which then stays.
  picker = uishell_picker_open(window, str8_zero(), str8_zero());
  id = uishell_workspace_id_from_cfg(picker);
  UIShell_Picker *entry = uishell_picker_find(window->id, id);
  PickerCheck(entry != 0, "the picker is tracked");
  if(entry) { entry->make = UIShell_PickerMake_Terminal; }
  uishell_picker_tick();
  picker = uishell_workspace_node_from_id(window, id);
  PickerCheck(picker != &cfg_nil_node && uishell_picker_diagnostics_has(picker, str8_lit("terminal"), str8_zero()) &&
              !uishell_picker_diagnostics_has(picker, str8_lit("picker"), str8_zero()), "Terminal replaces the picker with a terminal");
  PickerCheck(str8_match(rd_label_from_cfg(picker), str8_lit("Terminal"), 0), "it is named for what was made");
  ws->root_controlled_split_selected_workspace_id = before;
  uishell_picker_tick();
  PickerCheck(uishell_workspace_node_from_id(window, id) != &cfg_nil_node, "what the picker made stays when left");

  //- An empty workspace loses the picker's name for a new workspace's.
  picker = uishell_picker_open(window, str8_zero(), str8_zero());
  id = uishell_workspace_id_from_cfg(picker);
  entry = uishell_picker_find(window->id, id);
  if(entry) { entry->make = UIShell_PickerMake_Workspace; }
  uishell_picker_tick();
  String8 named = rd_label_from_cfg(uishell_workspace_node_from_id(window, id));
  PickerCheck(str8_match(str8_prefix(named, 9), str8_lit("Workspace"), 0), "an empty workspace is named as a new one is");

  //- Beside other Views it stays when it is left, and what it makes opens in
  //  a workspace of its own.
  {
    Temp temp = scratch_begin(0, 0);
    CFG_Node *desk = uishell_new_workspace_in(window, str8_lit("Desk"), str8_zero(), str8_zero());
    CFG_ID desk_id = desk->id;
    id = uishell_workspace_id_from_cfg(desk);
    RD_Arrangement *a = rd_arrangement_from_panel_owner(temp.arena, rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, desk));
    rd_new_view_tab(a, rd_arrangement_split(a, rd_arrangement_clear(a), Dir2_Down), str8_lit("picker"), str8_zero());
    rd_new_view_tab(a, a->root->first->id, str8_lit("text"), str8_zero());
    rd_arrangement_set(a);
    entry = uishell_picker_find(window->id, id);
    ws->root_controlled_split_selected_workspace_id = before;
    uishell_picker_tick();
    PickerCheck(uishell_workspace_node_from_id(window, id) != &cfg_nil_node, "a workspace with more than its picker stays when left");
    ws->root_controlled_split_selected_workspace_id = desk_id;
    if(entry) { entry->make = UIShell_PickerMake_Terminal; }
    uishell_picker_tick();
    CFG_Node *made = cfg_node_from_id(ws->root_controlled_split_selected_workspace_id);
    PickerCheck(made->id != desk_id && uishell_picker_diagnostics_has(made, str8_lit("terminal"), str8_zero()), "Terminal opens in a workspace of its own");
    desk = uishell_workspace_node_from_id(window, id);
    PickerCheck(uishell_picker_diagnostics_has(desk, str8_lit("picker"), str8_zero()) && uishell_picker_diagnostics_has(desk, str8_lit("text"), str8_zero()) &&
                str8_match(rd_label_from_cfg(desk), str8_lit("Desk"), 0), "what the picker is in is as it was");
    uishell_workspace_close(window, uishell_workspace_id_from_cfg(made), 0);
    uishell_workspace_close(window, id, 0);
    uishell_picker_tick();
    PickerCheck(uishell_picker_count == 0, "a closed workspace's picker is forgotten");
    scratch_end(temp);
  }
  ws->root_controlled_split_selected_workspace_id = before;
  fprintf(stderr, "Picker diagnostics: %s (opens selected, vanishes unstarted keeping a draft, makes a terminal in place, or beside other Views in its own)\n", ok ? "passed" : "FAILED");
  return ok;
}
