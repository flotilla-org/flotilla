// Copyright (c) Epic Games Tools
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef CONFIG_BINDINGS_H
#define CONFIG_BINDINGS_H

typedef struct CFG_Binding CFG_Binding;
struct CFG_Binding
{
  WM_Key key;
  WM_Modifiers modifiers;
};

typedef struct CFG_NamedBinding CFG_NamedBinding;
struct CFG_NamedBinding
{
  String8 name;
  CFG_Binding binding;
};

typedef struct CFG_NamedBindingArray CFG_NamedBindingArray;
struct CFG_NamedBindingArray
{
  CFG_NamedBinding *v;
  U64 count;
};

typedef struct CFG_KeyMapNode CFG_KeyMapNode;
struct CFG_KeyMapNode
{
  CFG_KeyMapNode *name_hash_next;
  CFG_KeyMapNode *binding_hash_next;
  String8 name;
  CFG_Binding binding;
};

typedef struct CFG_KeyMapNodePtr CFG_KeyMapNodePtr;
struct CFG_KeyMapNodePtr
{
  CFG_KeyMapNodePtr *next;
  CFG_KeyMapNode *v;
};

typedef struct CFG_KeyMapNodePtrList CFG_KeyMapNodePtrList;
struct CFG_KeyMapNodePtrList
{
  CFG_KeyMapNodePtr *first;
  CFG_KeyMapNodePtr *last;
  U64 count;
};

typedef struct CFG_KeyMapSlot CFG_KeyMapSlot;
struct CFG_KeyMapSlot
{
  CFG_KeyMapNode *first;
  CFG_KeyMapNode *last;
};

typedef struct CFG_KeyMap CFG_KeyMap;
struct CFG_KeyMap
{
  U64 name_slots_count;
  CFG_KeyMapSlot *name_slots;
  U64 binding_slots_count;
  CFG_KeyMapSlot *binding_slots;
};

// What a key press did to the shortcut being recorded.
typedef enum CFG_BindingRecording
{
  CFG_BindingRecording_Waiting,
  CFG_BindingRecording_Canceled,
  CFG_BindingRecording_Removed,
  CFG_BindingRecording_Recorded,
}
CFG_BindingRecording;

internal WM_Key cfg_key_from_name(String8 name);
// The `keybindings` an older config file has under `root`, in its order.
internal CFG_NamedBindingArray cfg_old_bindings_from_cfg(Arena *arena, CFG_Node *root);
// Where two have the same keys, the first has them.
internal CFG_KeyMap *cfg_key_map_from_bindings(Arena *arena, CFG_NamedBindingArray bindings);
internal CFG_KeyMapNodePtrList cfg_key_map_node_ptr_list_from_name(Arena *arena, CFG_KeyMap *key_map, String8 string);
internal CFG_KeyMapNodePtrList cfg_key_map_node_ptr_list_from_binding(Arena *arena, CFG_KeyMap *key_map, CFG_Binding binding);

internal CFG_Binding cfg_native_menu_binding(CFG_KeyMap *key_map, String8 command);
internal String8 cfg_command_from_menu_or_binding(Arena *arena, CFG_KeyMap *key_map, WM_Event *event);

internal CFG_BindingRecording cfg_record_binding(WM_EventList *events, CFG_Binding *binding_out);

internal B32 cfg_terminal_edit_binding_eligible(CFG_Binding binding);
internal CFG_Binding cfg_native_menu_binding_for_owner(CFG_KeyMap *key_map, String8 command, B32 terminal);
#endif // CONFIG_BINDINGS_H
