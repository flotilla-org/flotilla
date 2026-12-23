// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_META_H
#define UISHELL_META_H

#include "uishell/generated/uishell.meta.c"

#define RD_APP_BINDING_VERSION_REMAP_OLD_NAME_TABLE uishell_binding_version_remap_old_name_table
#define RD_APP_BINDING_VERSION_REMAP_NEW_NAME_TABLE uishell_binding_version_remap_new_name_table

typedef struct UIShell_NameSchemaInfo UIShell_NameSchemaInfo;
struct UIShell_NameSchemaInfo
{
  String8 name;
  String8 schema;
};

typedef struct UIShell_NameSchemaInfoArray UIShell_NameSchemaInfoArray;
struct UIShell_NameSchemaInfoArray
{
  UIShell_NameSchemaInfo *v;
  U64 count;
};

internal UIShell_Regs
uishell_regs_copy(Arena *arena, UIShell_Regs *src)
{
  UIShell_Regs dst = src[0];
  dst.cfg_list = cfg_id_list_copy(arena, &src->cfg_list);
  dst.file_path = push_str8_copy(arena, src->file_path);
  dst.expr = push_str8_copy(arena, src->expr);
  dst.string = push_str8_copy(arena, src->string);
  dst.cmd_name = push_str8_copy(arena, src->cmd_name);
  if(dst.cfg_list.count == 0 && dst.cfg != 0)
  {
    cfg_id_list_push(arena, &dst.cfg_list, dst.cfg);
  }
  return dst;
}

typedef struct UIShell_AppRegSlotInfo UIShell_AppRegSlotInfo;
struct UIShell_AppRegSlotInfo
{
  String8 code_name;
};

read_only global UIShell_AppRegSlotInfo uishell_app_reg_slot_info_table[UIShell_AppRegSlot_COUNT] =
{
  [UIShell_AppRegSlot_Window]                  = {str8_lit_comp("window")},
  [UIShell_AppRegSlot_Panel]                   = {str8_lit_comp("panel")},
  [UIShell_AppRegSlot_Tab]                     = {str8_lit_comp("tab")},
  [UIShell_AppRegSlot_View]                    = {str8_lit_comp("view")},
  [UIShell_AppRegSlot_PrevTab]                 = {str8_lit_comp("prev_tab")},
  [UIShell_AppRegSlot_DstPanel]                = {str8_lit_comp("dst_panel")},
  [UIShell_AppRegSlot_Cfg]                     = {str8_lit_comp("cfg")},
  [UIShell_AppRegSlot_CfgList]                 = {str8_lit_comp("cfg_list")},
  [UIShell_AppRegSlot_FilePath]                = {str8_lit_comp("file_path")},
  [UIShell_AppRegSlot_Cursor]                  = {str8_lit_comp("cursor")},
  [UIShell_AppRegSlot_Mark]                    = {str8_lit_comp("mark")},
  [UIShell_AppRegSlot_TextKey]                 = {str8_lit_comp("text_key")},
  [UIShell_AppRegSlot_LangKind]                = {str8_lit_comp("lang_kind")},
  [UIShell_AppRegSlot_Vaddr]                   = {str8_lit_comp("vaddr")},
  [UIShell_AppRegSlot_Expr]                    = {str8_lit_comp("expr")},
  [UIShell_AppRegSlot_UIKey]                   = {str8_lit_comp("ui_key")},
  [UIShell_AppRegSlot_OffPx]                   = {str8_lit_comp("off_px")},
  [UIShell_AppRegSlot_RegSlot]                 = {str8_lit_comp("reg_slot")},
  [UIShell_AppRegSlot_ForceConfirm]            = {str8_lit_comp("force_confirm")},
  [UIShell_AppRegSlot_ForceFocus]              = {str8_lit_comp("force_focus")},
  [UIShell_AppRegSlot_DoImplicitRoot]          = {str8_lit_comp("do_implicit_root")},
  [UIShell_AppRegSlot_DoLister]                = {str8_lit_comp("do_lister")},
  [UIShell_AppRegSlot_DoBigRows]               = {str8_lit_comp("do_big_rows")},
  [UIShell_AppRegSlot_NonGraphical]            = {str8_lit_comp("non_graphical")},
  [UIShell_AppRegSlot_PreferNewTab]            = {str8_lit_comp("prefer_new_tab")},
  [UIShell_AppRegSlot_ActivateWithSingleClick] = {str8_lit_comp("activate_with_single_click")},
  [UIShell_AppRegSlot_Dir2]                    = {str8_lit_comp("dir2")},
  [UIShell_AppRegSlot_String]                  = {str8_lit_comp("string")},
  [UIShell_AppRegSlot_CmdName]                 = {str8_lit_comp("cmd_name")},
  [UIShell_AppRegSlot_WMEvent]                 = {str8_lit_comp("wm_event")},
};

internal UIShell_AppRegSlot
uishell_app_reg_slot_from_context_reg_slot(UIShell_ContextRegSlot slot)
{
  UIShell_AppRegSlot result = UIShell_AppRegSlot_Null;
  switch(slot)
  {
    default: break;
    case UIShell_ContextRegSlot_Window:                  {result = UIShell_AppRegSlot_Window;}break;
    case UIShell_ContextRegSlot_Panel:                   {result = UIShell_AppRegSlot_Panel;}break;
    case UIShell_ContextRegSlot_Tab:                     {result = UIShell_AppRegSlot_Tab;}break;
    case UIShell_ContextRegSlot_View:                    {result = UIShell_AppRegSlot_View;}break;
    case UIShell_ContextRegSlot_PrevTab:                 {result = UIShell_AppRegSlot_PrevTab;}break;
    case UIShell_ContextRegSlot_DstPanel:                {result = UIShell_AppRegSlot_DstPanel;}break;
    case UIShell_ContextRegSlot_Cfg:                     {result = UIShell_AppRegSlot_Cfg;}break;
    case UIShell_ContextRegSlot_CfgList:                 {result = UIShell_AppRegSlot_CfgList;}break;
    case UIShell_ContextRegSlot_FilePath:                {result = UIShell_AppRegSlot_FilePath;}break;
    case UIShell_ContextRegSlot_Cursor:                  {result = UIShell_AppRegSlot_Cursor;}break;
    case UIShell_ContextRegSlot_Mark:                    {result = UIShell_AppRegSlot_Mark;}break;
    case UIShell_ContextRegSlot_TextKey:                 {result = UIShell_AppRegSlot_TextKey;}break;
    case UIShell_ContextRegSlot_LangKind:                {result = UIShell_AppRegSlot_LangKind;}break;
    case UIShell_ContextRegSlot_Vaddr:                   {result = UIShell_AppRegSlot_Vaddr;}break;
    case UIShell_ContextRegSlot_Expr:                    {result = UIShell_AppRegSlot_Expr;}break;
    case UIShell_ContextRegSlot_UIKey:                   {result = UIShell_AppRegSlot_UIKey;}break;
    case UIShell_ContextRegSlot_OffPx:                   {result = UIShell_AppRegSlot_OffPx;}break;
    case UIShell_ContextRegSlot_RegSlot:                 {result = UIShell_AppRegSlot_RegSlot;}break;
    case UIShell_ContextRegSlot_ForceConfirm:            {result = UIShell_AppRegSlot_ForceConfirm;}break;
    case UIShell_ContextRegSlot_ForceFocus:              {result = UIShell_AppRegSlot_ForceFocus;}break;
    case UIShell_ContextRegSlot_DoImplicitRoot:          {result = UIShell_AppRegSlot_DoImplicitRoot;}break;
    case UIShell_ContextRegSlot_DoLister:                {result = UIShell_AppRegSlot_DoLister;}break;
    case UIShell_ContextRegSlot_DoBigRows:               {result = UIShell_AppRegSlot_DoBigRows;}break;
    case UIShell_ContextRegSlot_NonGraphical:            {result = UIShell_AppRegSlot_NonGraphical;}break;
    case UIShell_ContextRegSlot_PreferNewTab:            {result = UIShell_AppRegSlot_PreferNewTab;}break;
    case UIShell_ContextRegSlot_ActivateWithSingleClick: {result = UIShell_AppRegSlot_ActivateWithSingleClick;}break;
    case UIShell_ContextRegSlot_Dir2:                    {result = UIShell_AppRegSlot_Dir2;}break;
    case UIShell_ContextRegSlot_String:                  {result = UIShell_AppRegSlot_String;}break;
    case UIShell_ContextRegSlot_CmdName:                 {result = UIShell_AppRegSlot_CmdName;}break;
    case UIShell_ContextRegSlot_WMEvent:                 {result = UIShell_AppRegSlot_WMEvent;}break;
  }
  return result;
}

internal String8
uishell_context_reg_slot_code_name(UIShell_ContextRegSlot slot)
{
  UIShell_AppRegSlot app_slot = uishell_app_reg_slot_from_context_reg_slot(slot);
  String8 result = {0};
  if(app_slot < UIShell_AppRegSlot_COUNT)
  {
    result = uishell_app_reg_slot_info_table[app_slot].code_name;
  }
  return result;
}

internal UIShell_NameSchemaInfoArray uishell_name_schemas(void);

internal B32
uishell_cfg_schema_name_is_listed(String8 name)
{
  B32 result = 0;
  UIShell_NameSchemaInfoArray schemas = uishell_name_schemas();
  for EachIndex(idx, schemas.count)
  {
    if(str8_match(name, schemas.v[idx].name, 0))
    {
      result = 1;
      break;
    }
  }
  return result;
}

internal String8
uishell_file_view_name_from_probe(U64 num_utf8_bytes, U64 num_unknown_bytes)
{
  String8 result = {0};
  if(num_utf8_bytes > num_unknown_bytes*4 || num_unknown_bytes == 0)
  {
    result = str8_lit("text");
  }
  else
  {
    result = str8_lit("binary");
  }
  return result;
}

internal String8
uishell_fallback_file_view_name(void)
{
  String8 result = str8_lit("binary");
  return result;
}

internal void
uishell_push_palette_query_roots(Arena *arena, String8List *exprs)
{
  str8_list_pushf(arena, exprs, "query:recent_projects");
  str8_list_pushf(arena, exprs, "query:user_settings");
  str8_list_pushf(arena, exprs, "query:project_settings");
}

#define UISHELL_APP_PUSH_PALETTE_QUERY_ROOTS(arena, exprs) uishell_push_palette_query_roots((arena), (exprs))

internal String8
uishell_initial_open_file_path_from_args(Arena *arena, Arena *scratch_arena, String8List *target_args)
{
  String8 result = {0};
  if(target_args->node_count > 0 && target_args->first->string.size != 0)
  {
    String8 file_path = target_args->first->string;
    PathStyle style = path_style_from_str8(file_path);
    if(style == PathStyle_Relative)
    {
      String8 current_path = get_current_path(scratch_arena);
      file_path = push_str8f(scratch_arena, "%S/%S", current_path, file_path);
      file_path = path_normalized_from_string(scratch_arena, file_path);
    }
    result = push_str8_copy(arena, file_path);
  }
  return result;
}

internal void
uishell_build_help_menu(void)
{
  UI_TagF("weak")
    UI_Row UI_TextAlignment(UI_TextAlign_Center) UI_Padding(ui_pct(1, 0))
    UI_PrefWidth(ui_text_dim(ui_top_font_size()*2.f, 1))
  {
    ui_label(str8_lit("Native UI shell experiment"));
  }
}

#define UISHELL_APP_BUILD_HELP_MENU() uishell_build_help_menu()

////////////////////////////////
//~ rjf: App Menu Metadata

internal RD_AppMenuSpecList
uishell_app_file_menu_specs(void)
{
#define UIShell_MenuCmd(name, cp) {0, str8_lit_comp(name), cp}
#define UIShell_MenuSep()        {1, {0}, 0}
  local_persist RD_AppMenuItemSpec file_items[] =
  {
    UIShell_MenuCmd("open", 'o'),
    UIShell_MenuSep(),
    UIShell_MenuCmd("new_project", 'j'),
    UIShell_MenuCmd("open_project", 'p'),
    UIShell_MenuCmd("open_recent_project", 'r'),
    UIShell_MenuCmd("save_project", 'a'),
    UIShell_MenuCmd("project_settings", 't'),
    UIShell_MenuSep(),
    UIShell_MenuCmd("new_user", 'w'),
    UIShell_MenuCmd("open_user", 'u'),
    UIShell_MenuCmd("save_user", 's'),
    UIShell_MenuCmd("user_settings", 'e'),
    UIShell_MenuSep(),
    UIShell_MenuCmd("exit", 'x'),
  };
  local_persist RD_AppMenuSpec specs[] =
  {
    {str8_lit_comp("File"), 'f', WM_Key_F, ArrayCount(file_items), file_items},
  };
  RD_AppMenuSpecList result = {ArrayCount(specs), specs};
#undef UIShell_MenuSep
#undef UIShell_MenuCmd
  return result;
}

////////////////////////////////
//~ rjf: Shell Default Panels

internal void
uishell_default_workspace_panels(CFG_Node *window, CFG_Node *panels_owner)
{
  // A text panel beside a narrower output panel, replacing what was there.
  Temp scratch = scratch_begin(0, 0);
  RD_PanelOwner owner = rd_panel_owner_from_host(RD_PanelOwnerKind_Workspace, panels_owner);
  RD_Arrangement *arrangement = rd_arrangement_from_panel_owner(scratch.arena, owner);
  RD_PanelID main_panel = rd_arrangement_clear(arrangement);
  RD_PanelID side_panel = rd_arrangement_split(arrangement, main_panel, Dir2_Right);
  rd_arrangement_resize(arrangement, main_panel, 0.22f, 0);
  rd_new_view_tab(arrangement, main_panel, str8_lit("text"), str8_zero());
  rd_new_view_tab(arrangement, side_panel, str8_lit("text"), str8_lit("query:output"));
  rd_arrangement_set(arrangement);
  // The main panel has focus (its Presentation State).
  rd_panel_focus_mark(rd_panel_address(owner, main_panel));
  scratch_end(scratch);
  
  RD_WindowState *ws = rd_window_state_from_cfg(window);
  if(ws != &rd_nil_window_state)
  {
    ws->window_layout_reset = 1;
  }
}

internal void
uishell_reset_panels(CFG_Node *window)
{
  Temp scratch = scratch_begin(0, 0);
  uishell_sidebar_reset_regions(window);
  UIShell_WorkspaceMount workspace_mount = uishell_workspace_mount_from_window(scratch.arena, window);
  uishell_default_workspace_panels(window, workspace_mount.owner_cfg);
  scratch_end(scratch);
}

#define UISHELL_APP_RESET_PANELS(window) uishell_reset_panels(window)
// A new workspace gets default panels without resetting the window's sidebar.
#define UISHELL_APP_DEFAULT_WORKSPACE_PANELS(window, owner) uishell_default_workspace_panels((window), (owner))

#endif // UISHELL_META_H
