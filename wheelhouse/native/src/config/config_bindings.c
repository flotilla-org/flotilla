// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

internal WM_Key
cfg_key_from_name(String8 name)
{
  for EachEnumVal(WM_Key, k)
  {
    if(str8_match(name, wm_key_cfg_name_table[k], StringMatchFlag_CaseInsensitive)) { return k; }
  }
  return WM_Key_Null;
}

internal CFG_NamedBindingArray
cfg_old_bindings_from_cfg(Arena *arena, CFG_Node *root)
{
  CFG_NamedBindingArray bindings = {0};
  U64 cap = 0;
  for(CFG_Node *set = root->first; set != &cfg_nil_node; set = set->next)
  {
    if(!str8_match(set->string, str8_lit("keybindings"), 0)) { continue; }
    for(CFG_Node *n = set->first; n != &cfg_nil_node; n = n->next) { cap += 1; }
  }
  bindings.v = push_array(arena, CFG_NamedBinding, cap);
  for(CFG_Node *set = root->first; set != &cfg_nil_node; set = set->next)
  {
    if(!str8_match(set->string, str8_lit("keybindings"), 0)) { continue; }
    for(CFG_Node *n = set->first; n != &cfg_nil_node; n = n->next)
    {
      CFG_NamedBinding binding = {0};
      for(CFG_Node *child = n->first; child != &cfg_nil_node; child = child->next)
      {
        String8 s = child->string;
        WM_Key key = WM_Key_Null;
        if(str8_match(s, str8_lit("ctrl"), 0))       { binding.binding.modifiers |= WM_Modifier_Ctrl; }
        else if(str8_match(s, str8_lit("alt"), 0))   { binding.binding.modifiers |= WM_Modifier_Alt; }
        else if(str8_match(s, str8_lit("shift"), 0)) { binding.binding.modifiers |= WM_Modifier_Shift; }
        else if(str8_match(s, str8_lit("accel"), 0)) { binding.binding.modifiers |= WM_Modifier_Accel; }
        else if(str8_match(s, str8_lit("super"), 0) || str8_match(s, str8_lit("cmd"), 0) || str8_match(s, str8_lit("command"), 0))
        { binding.binding.modifiers |= WM_Modifier_Super; }
        else if((key = cfg_key_from_name(s)) != WM_Key_Null) { binding.binding.key = key; }
        else { binding.name = push_str8_copy(arena, s); }
      }
      if(binding.name.size != 0 && binding.binding.key != WM_Key_Null) { bindings.v[bindings.count++] = binding; }
    }
  }
  return bindings;
}

internal CFG_KeyMap *
cfg_key_map_from_bindings(Arena *arena, CFG_NamedBindingArray bindings)
{
  CFG_KeyMap *key_map = push_array(arena, CFG_KeyMap, 1);
  key_map->name_slots_count = 4096;
  key_map->name_slots = push_array(arena, CFG_KeyMapSlot, key_map->name_slots_count);
  key_map->binding_slots_count = 4096;
  key_map->binding_slots = push_array(arena, CFG_KeyMapSlot, key_map->binding_slots_count);
  for EachIndex(i, bindings.count)
  {
    CFG_KeyMapNode *n = push_array(arena, CFG_KeyMapNode, 1);
    n->name = push_str8_copy(arena, bindings.v[i].name);
    n->binding = bindings.v[i].binding;
    CFG_KeyMapSlot *name_slot = &key_map->name_slots[u64_djb2_hash_from_str8(n->name)%key_map->name_slots_count];
    CFG_KeyMapSlot *binding_slot = &key_map->binding_slots[u64_djb2_hash_from_str8(str8_struct(&n->binding))%key_map->binding_slots_count];
    SLLQueuePush_N(name_slot->first, name_slot->last, n, name_hash_next);
    SLLQueuePush_N(binding_slot->first, binding_slot->last, n, binding_hash_next);
  }
  return key_map;
}

internal CFG_KeyMapNodePtrList
cfg_key_map_node_ptr_list_from_name(Arena *arena, CFG_KeyMap *key_map, String8 string)
{
  CFG_KeyMapNodePtrList list = {0};
  {
    U64 hash = u64_djb2_hash_from_str8(string);
    U64 slot_idx = hash%key_map->name_slots_count;
    for(CFG_KeyMapNode *n = key_map->name_slots[slot_idx].first; n != 0; n = n->name_hash_next)
    {
      if(str8_match(n->name, string, 0))
      {
        CFG_KeyMapNodePtr *ptr = push_array(arena, CFG_KeyMapNodePtr, 1);
        ptr->v = n;
        SLLQueuePush(list.first, list.last, ptr);
        list.count += 1;
      }
    }
  }
  return list;
}

internal CFG_KeyMapNodePtrList
cfg_key_map_node_ptr_list_from_binding(Arena *arena, CFG_KeyMap *key_map, CFG_Binding binding)
{
  CFG_KeyMapNodePtrList list = {0};
  {
    U64 hash = u64_djb2_hash_from_str8(str8_struct(&binding));
    U64 slot_idx = hash%key_map->binding_slots_count;
    for(CFG_KeyMapNode *n = key_map->binding_slots[slot_idx].first; n != 0; n = n->binding_hash_next)
    {
      if(MemoryMatchStruct(&binding, &n->binding))
      {
        CFG_KeyMapNodePtr *ptr = push_array(arena, CFG_KeyMapNodePtr, 1);
        ptr->v = n;
        SLLQueuePush(list.first, list.last, ptr);
        list.count += 1;
      }
    }
  }
  return list;
}

// Select in effective configuration order, skipping unsupported and shadowed
// bindings. Never publish a shortcut that the shell assigns to another command.
internal B32
cfg_terminal_edit_binding_eligible(CFG_Binding binding)
{
  // Plain Ctrl editing chords belong to the child, including application interrupt.
  return !(binding.modifiers == WM_Modifier_Ctrl &&
    (binding.key == WM_Key_C || binding.key == WM_Key_V || binding.key == WM_Key_A ||
     binding.key == WM_Key_X || binding.key == WM_Key_Z || binding.key == WM_Key_Y));
}

internal CFG_Binding
cfg_native_menu_binding_for_owner(CFG_KeyMap *key_map, String8 command, B32 terminal)
{
  CFG_Binding result = {0};
  if(key_map != 0)
  {
    U64 slot = u64_djb2_hash_from_str8(command)%key_map->name_slots_count;
    for(CFG_KeyMapNode *n = key_map->name_slots[slot].first; n; n = n->name_hash_next)
    {
      if((terminal && !cfg_terminal_edit_binding_eligible(n->binding)) ||
         !str8_match(n->name, command, 0) ||
         wm_menu_codepoint_from_key(n->binding.key) == 0 ||
         (n->binding.modifiers & ~(WM_Modifier_Ctrl|WM_Modifier_Super|WM_Modifier_Shift|WM_Modifier_Alt)))
      {
        continue;
      }
      U64 binding_slot = u64_djb2_hash_from_str8(str8_struct(&n->binding))%key_map->binding_slots_count;
      CFG_KeyMapNode *owner = key_map->binding_slots[binding_slot].first;
      for(; owner && !MemoryMatchStruct(&owner->binding, &n->binding); owner = owner->binding_hash_next) {}
      if(owner && str8_match(owner->name, command, 0))
      {
        result = n->binding;
        break;
      }
    }
  }
  return result;
}

internal CFG_Binding
cfg_native_menu_binding(CFG_KeyMap *key_map, String8 command)
{ return cfg_native_menu_binding_for_owner(key_map, command, 0); }

internal String8
cfg_command_from_menu_or_binding(Arena *arena, CFG_KeyMap *key_map, WM_Event *event)
{
  String8 result = {0};
  if(event->kind == WM_EventKind_MenuCommand) { result = event->string; }
  else if(event->kind == WM_EventKind_Press)
  {
    CFG_Binding binding = {event->key, event->modifiers};
    CFG_KeyMapNodePtrList nodes = cfg_key_map_node_ptr_list_from_binding(arena, key_map, binding);
    if(nodes.first != 0) { result = nodes.first->v->name; }
  }
  return result;
}

// The shell and policy tests share how a shortcut is recorded from events. A
// native menu open cancels the entire batch before any key can be recorded.
internal CFG_BindingRecording
cfg_record_binding(WM_EventList *events, CFG_Binding *binding_out)
{
  if(wm_events_cancel_key_recording(events) || wm_key_press(events, wm_window_zero(), 0, WM_Key_Esc))
  { return CFG_BindingRecording_Canceled; }
  if(wm_key_press(events, wm_window_zero(), 0, WM_Key_Delete)) { return CFG_BindingRecording_Removed; }
  for(WM_Event *event = events->first; event != 0; event = event->next)
  {
    if(event->kind == WM_EventKind_Press &&
       event->key != WM_Key_Return &&
       event->key != WM_Key_Backspace &&
       event->key != WM_Key_LeftMouseButton &&
       event->key != WM_Key_RightMouseButton &&
       event->key != WM_Key_MiddleMouseButton &&
       event->key != WM_Key_Ctrl &&
       event->key != WM_Key_Alt &&
       event->key != WM_Key_Shift)
    {
      *binding_out = (CFG_Binding){event->key, event->modifiers};
      U32 codepoint = wm_codepoint_from_modifiers_and_key(event->modifiers, event->key);
      wm_text(events, event->window, codepoint);
      wm_eat_event(events, event);
      return CFG_BindingRecording_Recorded;
    }
  }
  return CFG_BindingRecording_Waiting;
}
