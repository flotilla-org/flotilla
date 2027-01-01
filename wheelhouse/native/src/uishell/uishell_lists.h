// The lists a person searches and picks from: the command palette, settings,
// themes and the like (docs/design/lists.md).

#ifndef UISHELL_LISTS_H
#define UISHELL_LISTS_H

// The text of one row's setting, while it is typed in place.
typedef struct UIShell_ListEdit UIShell_ListEdit;
struct UIShell_ListEdit
{
  // The row's, in the core.
  U64 key;
  // What was saved, which cancelling puts back; empty for nothing.
  String8 was;
  // What was saved was this device's own.
  B32 differed;
  // Some of what was typed is saved: the rest is part of the same change.
  B32 saved;
  TxtPt cursor;
  TxtPt mark;
  U64 size;
  U8 buffer[KB(1)];
};

// A `watch` View's state.
typedef struct UIShell_List UIShell_List;
struct UIShell_List
{
  WheelhouseList *core;
  Arena *arena;
  // What the rows were made from: they are made again when any of it changes.
  String8 sources;
  String8 query;
  U64 cfg_gen;
  U64 code_defaults_gen;
  String8List folders;
  U64 folders_modified;
  U64 you_gen;
  U64 tables_gen;
  B32 stale;

  Arena *edit_arena;
  UIShell_ListEdit *edits;
  U64 edit_count;
  String8Array edit_themes;
};

// Of the workspaces whose tables are listed and opened (uishell_workspace_store.c,
// uishell_workspace_lifecycle.c).
internal RD_PanelOwner uishell_store_owner(CFG_Node *owner);
internal CFG_Node *uishell_new_workspace_in(CFG_Node *window, String8 name, String8 group, String8 project);

// A setting row's live value, and what its button says and runs, which the app
// supplies: none of it is saved.
typedef struct UIShell_RuntimeSetting UIShell_RuntimeSetting;
struct UIShell_RuntimeSetting
{
  String8 value;
  String8 action;
  String8 command;
};
internal UIShell_RuntimeSetting uishell_runtime_setting(Arena *arena, CFG_Node *cfg, String8 name);

// `view`'s list, its rows as they are now. The rows are read, and selected,
// through list->core.
internal UIShell_List *uishell_list_from_view(CFG_Node *view);
// The first of `sources` is a config node's settings, and it is gone.
internal B32 uishell_list_sources_gone(String8 sources);
// The config node of the first row `sources` lists for `query`, or nil.
internal CFG_Node *uishell_list_first_cfg(String8 sources, String8 query);

internal String8Array uishell_theme_names(Arena *arena);
internal String8 uishell_theme_code_from_name(Arena *arena, String8 name);
internal String8 uishell_theme_name_from_code(Arena *arena, String8 code);
internal void uishell_themes_frame(void);
internal void uishell_theme_follow(String8 name);
internal void uishell_flush_theme_use(void);

#endif // UISHELL_LISTS_H
