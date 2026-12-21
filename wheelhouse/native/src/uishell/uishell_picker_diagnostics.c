// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The picker (#4962): + opens it in a workspace of its own, leaving it
// without starting anything closes it, and a local kind is made in its
// workspace. Runs after the other sidebar diagnostics on their window.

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
  U64 terminal = WHEELHOUSE_NONE;
  for(U64 i = 0; i < wheelhouse_picker_entry_count(); i++)
  {
    WheelhousePickerEntry entry = {0};
    wheelhouse_picker_entry(i, &entry);
    if(entry.kind == WHEELHOUSE_PICKER_TERMINAL) { terminal = i; }
  }
  PickerCheck(terminal != WHEELHOUSE_NONE, "the dropdown offers a terminal");

  //- + opens the picker, selected, its one View.
  CFG_Node *picker = uishell_picker_open(window, str8_zero(), str8_zero());
  CFG_ID picker_id = picker->id;
  UIShell_WorkspaceId id = uishell_workspace_id_from_cfg(picker);
  PickerCheck(picker != &cfg_nil_node && ws->root_controlled_split_selected_workspace_id == picker_id, "+ opens the picker selected");
  PickerCheck(uishell_picker_diagnostics_has(picker, str8_lit("picker"), str8_zero()) &&
              !uishell_picker_diagnostics_has(picker, str8_lit("text"), str8_zero()), "its workspace shows only the picker");
  uishell_picker_tick();
  PickerCheck(uishell_workspace_node_from_id(window, id) != &cfg_nil_node, "a picker stays while it is shown");

  //- Left without starting, it closes, and what it had typed waits for the
  //  window's next picker.
  {
    UIShell_Picker *left = uishell_picker_find(window->id, id);
    String8 typed = str8_lit("half a thought");
    if(left) { left->size = typed.size; MemoryCopy(left->text, typed.str, typed.size); }
  }
  ws->root_controlled_split_selected_workspace_id = before;
  uishell_picker_tick();
  PickerCheck(uishell_workspace_node_from_id(window, id) == &cfg_nil_node && uishell_picker_count == 0, "a picker left unstarted vanishes");
  UIShell_PickerDraft *draft = uishell_picker_draft(window->id, 0);
  PickerCheck(draft && str8_match(str8(draft->text, draft->size), str8_lit("half a thought"), 0), "what it had typed is kept as a draft");
  if(draft) { draft->window = 0; }

  //- A terminal is made in the picker's own workspace, which then stays.
  picker = uishell_picker_open(window, str8_zero(), str8_zero());
  id = uishell_workspace_id_from_cfg(picker);
  UIShell_Picker *entry = uishell_picker_find(window->id, id);
  PickerCheck(entry != 0, "the picker is tracked");
  if(entry)
  {
    String8 command = str8_lit("echo picked");
    entry->make = 1;
    entry->entry = terminal;
    entry->size = command.size;
    MemoryCopy(entry->text, command.str, command.size);
  }
  uishell_picker_tick();
  picker = uishell_workspace_node_from_id(window, id);
  PickerCheck(picker != &cfg_nil_node && uishell_picker_diagnostics_has(picker, str8_lit("terminal"), str8_lit("echo picked")) &&
              !uishell_picker_diagnostics_has(picker, str8_lit("picker"), str8_zero()), "Terminal replaces the picker with a terminal running the command");
  ws->root_controlled_split_selected_workspace_id = before;
  uishell_picker_tick();
  PickerCheck(uishell_workspace_node_from_id(window, id) != &cfg_nil_node, "what the picker made stays when left");
  fprintf(stderr, "Picker diagnostics: %s (opens selected, vanishes unstarted keeping a draft, makes a terminal in place)\n", ok ? "passed" : "FAILED");
  return ok;
}
