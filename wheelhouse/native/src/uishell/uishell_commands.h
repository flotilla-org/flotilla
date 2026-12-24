// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_COMMANDS_H
#define UISHELL_COMMANDS_H

////////////////////////////////
//~ rjf: App Command Metadata

typedef enum UIShell_RegSlot
{
  UIShell_RegSlot_Null,
  UIShell_RegSlot_FilePath,
  UIShell_RegSlot_Cfg,
  UIShell_RegSlot_CmdName,
  UIShell_RegSlot_String,
  UIShell_RegSlot_Cursor,
  UIShell_RegSlot_Vaddr,
  UIShell_RegSlot_COUNT
}
UIShell_RegSlot;

typedef struct UIShell_Query UIShell_Query;
struct UIShell_Query
{
  UIShell_QueryFlags flags;
  UIShell_RegSlot slot;
  String8 expr;
  String8 view_name;
};

typedef struct UIShell_CmdInfo UIShell_CmdInfo;
struct UIShell_CmdInfo
{
  String8 string;
  String8 display_name;
  RD_IconKind icon_kind;
  String8 description;
  String8 search_tags;
  String8 ctx_filter;
  UIShell_CmdFlags flags;
  UIShell_Query query;
};

read_only global UIShell_CmdInfo uishell_nil_cmd_info = {0};

#define UISHELL_CMD_FLAG_UI  UIShell_CmdFlag_ListInUI
#define UISHELL_CMD_FLAG_TAB (UIShell_CmdFlag_ListInUI|UIShell_CmdFlag_ListInTab)
#define UISHELL_Q_NONE       {0, UIShell_RegSlot_Null, {0}, {0}}
#define UISHELL_Q_FILE       {UIShell_QueryFlag_AllowFiles|UIShell_QueryFlag_Floating|UIShell_QueryFlag_Required, UIShell_RegSlot_FilePath, str8_lit_comp("query:files"), {0}}
#define UISHELL_Q_FILE_OPT   {UIShell_QueryFlag_AllowFiles|UIShell_QueryFlag_Floating, UIShell_RegSlot_Null, {0}, {0}}
#define UISHELL_Q_RECENT     {UIShell_QueryFlag_Floating|UIShell_QueryFlag_Required, UIShell_RegSlot_Cfg, str8_lit_comp("query:recent_projects"), {0}}
#define UISHELL_Q_STRING     {UIShell_QueryFlag_CodeInput|UIShell_QueryFlag_KeepOldInput|UIShell_QueryFlag_SelectOldInput|UIShell_QueryFlag_Required, UIShell_RegSlot_String, {0}, {0}}
#define UISHELL_Q_CURSOR     {UIShell_QueryFlag_CodeInput|UIShell_QueryFlag_Required, UIShell_RegSlot_Cursor, {0}, {0}}
#define UISHELL_Q_ADDR       {UIShell_QueryFlag_CodeInput|UIShell_QueryFlag_Required, UIShell_RegSlot_Vaddr, {0}, {0}}
#define UISHELL_CMD(name, display, icon, desc, tags, flags, query) {str8_lit_comp(name), str8_lit_comp(display), RD_IconKind_##icon, str8_lit_comp(desc), str8_lit_comp(tags), {0}, flags, query}
// One that acts on a target: its context filter is `workspace`, `panel` or
// `view`, which the Automation Endpoint lists as its targets (ADR 0014).
#define UISHELL_CMD_IN(ctx, name, display, icon, desc, tags, flags, query) {str8_lit_comp(name), str8_lit_comp(display), RD_IconKind_##icon, str8_lit_comp(desc), str8_lit_comp(tags), str8_lit_comp(ctx), flags, query}

read_only global UIShell_CmdInfo uishell_app_config_cmd_info_table[] =
{
  UISHELL_CMD("new_user", "New User", Add, "Creates a new user file.", "user,config", UISHELL_CMD_FLAG_UI, UISHELL_Q_FILE_OPT),
  UISHELL_CMD("new_project", "New Project", Add, "Creates a new project file.", "project,config", UISHELL_CMD_FLAG_UI, UISHELL_Q_FILE_OPT),
  UISHELL_CMD("open_user", "Open User", Person, "Opens a user file.", "user,config", UISHELL_CMD_FLAG_UI, UISHELL_Q_FILE),
  UISHELL_CMD("open_project", "Open Project", Briefcase, "Opens a project file.", "project,config", UISHELL_CMD_FLAG_UI, UISHELL_Q_FILE),
  UISHELL_CMD("open_recent_project", "Open Recent Project", Briefcase, "Opens a recently used project file.", "project,recent", UISHELL_CMD_FLAG_UI, UISHELL_Q_RECENT),
  UISHELL_CMD("save_user", "Save User", Save, "Saves user data to a file.", "user,config", UISHELL_CMD_FLAG_UI, UISHELL_Q_FILE),
  UISHELL_CMD("save_project", "Save Project", Save, "Saves project data to a file.", "project,config", UISHELL_CMD_FLAG_UI, UISHELL_Q_FILE),
  UISHELL_CMD("user_settings", "User Settings", Gear, "Opens user settings.", "settings", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD("project_settings", "Project Settings", Gear, "Opens project settings.", "settings", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD("add_flotilla_subscription", "Add Flotilla Subscription", Add, "Subscribes the Dashboard to a host's flotillad: its Tender publication (tender/<fingerprint>:flotilla/http/<fleet>/<home>), or \"default\" for Flotilla's own on this machine.", "dashboard,subscription,provider,flotilla,daemon,tender,publication", UISHELL_CMD_FLAG_UI, UISHELL_Q_STRING),
  UISHELL_CMD("connect", "Connect to Your Fleet", Machine, "Opens the page that connects this machine to a fleet: its Tender identity, the fleet's publication and how each stands.", "fleet,connect,flotilla,tender,publication,identity,subscription", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD("install_command_line_tools", "Install Command-Line Tools", Machine, "Links flotilla, cleat and tender into ~/.local/bin, from Wheelhouse.app and Tender.app. Leaves any other file or link there alone.", "command line,cli,terminal,flotilla,cleat,tender,install,link", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD("remove_subscription", "Remove Subscription", X, "Removes a Dashboard subscription, named by its ID, publication or daemon endpoint, and its facts.", "dashboard,subscription,provider,flotilla,daemon,tender,publication", UISHELL_CMD_FLAG_UI, UISHELL_Q_STRING),
  UISHELL_CMD("retry_subscriptions", "Retry Subscriptions", Refresh, "Opens again the tables flotillad refused, for every Dashboard subscription, without restarting it.", "dashboard,subscription,provider,flotilla,retry,refused,tables", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
};

read_only global UIShell_CmdInfo uishell_app_file_cmd_info_table[] =
{
  UISHELL_CMD("set_current_path", "Set Current Path", FileOutline, "Sets the current file browsing path.", "path", 0, UISHELL_Q_NONE),
  UISHELL_CMD("open", "Open", FileOutline, "Opens a file.", "file,open", UISHELL_CMD_FLAG_UI, UISHELL_Q_FILE),
  UISHELL_CMD("show_file_in_explorer", "Show File In Explorer", FolderClosedFilled, "Shows a file in the system file explorer.", "file,path", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
};

read_only global UIShell_CmdInfo uishell_app_viewer_cmd_info_table[] =
{
  UISHELL_CMD_IN("view", "goto_line", "Go To Line", Null, "Jumps to a line number.", "line", UISHELL_CMD_FLAG_UI, UISHELL_Q_CURSOR),
  UISHELL_CMD_IN("view", "center_cursor", "Center Cursor", Null, "Centers the cursor.", "", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "contain_cursor", "Contain Cursor", Null, "Scrolls to contain the cursor.", "", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "find_next", "Find Next", Find, "Finds the next match.", "find,search", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "find_prev", "Find Previous", Find, "Finds the previous match.", "find,search", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "search", "Search", Find, "Begins searching.", "find,search", UISHELL_CMD_FLAG_UI, UISHELL_Q_STRING),
  UISHELL_CMD_IN("view", "search_backwards", "Search Backwards", Find, "Begins searching backwards.", "find,search", UISHELL_CMD_FLAG_UI, UISHELL_Q_STRING),
  UISHELL_CMD_IN("view", "goto_address", "Go To Address", Null, "Jumps to a file offset in the binary view.", "offset,address", UISHELL_CMD_FLAG_UI, UISHELL_Q_ADDR),
  UISHELL_CMD_IN("view", "copy_markdown", "Copy as Markdown", Clipboard, "Copies the Rich Text selection as markdown.", "copy,markdown,rich text", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "open_conversation_thread", "Open Conversation Thread", Thread, "Opens a conversation's subagent thread as a View of its own.", "conversation,thread,subagent,rich text", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "remove_queued_prompt", "Remove Queued Prompt", Trash, "Withdraws a prompt queued behind a running agent turn before it starts: the focused one, or the newest when nothing in the View has focus.", "remove,withdraw,queue,prompt,agent,composer", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("workspace", "open_inbox", "Open Inbox", Thread, "Shows what is waiting on you, with what each is about beside it.", "inbox,messages,waiting,stopped", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("workspace", "resize_inbox_summary", "Resize Inbox Summary", Thread, "Lists none, a few or more of what is waiting on you in the sidebar.", "inbox,sidebar,summary,size", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "follow_selection", "Show Selection Beside", Grid, "Opens a panel beside a table that shows whichever of its rows is selected.", "follow,selection,table,panel,beside", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "toggle_markdown_source", "Toggle Markdown Source", FileOutline, "Shows a markdown file's source, or its Rich Text again.", "markdown,source,rich text", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  
  UISHELL_CMD("output", "Output", List, "Opens an Output tab.", "tab", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD("text", "Text", FileOutline, "Opens a Text tab.", "tab,file", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD("jackstay", "Open Jackstay Source", Machine, "Opens a Jackstay source connection view.", "tab,jackstay,stream", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD("terminal", "Terminal", Machine, "Opens a Terminal tab.", "tab,terminal,shell", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD("web", "Web", Window, "Opens a web page tab, on the start page.", "tab,web,browser,page", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD_IN("panel", "open_url", "Open URL", Window, "Opens a web page tab at an address.", "web,browser,page,url,open", UISHELL_CMD_FLAG_UI, UISHELL_Q_STRING),
  UISHELL_CMD_IN("view", "terminal_scroll_page_up", "Scroll Terminal View Up", Machine, "Scrolls the outer terminal document up one visible page without child input.", "terminal,scroll,page", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "terminal_scroll_page_down", "Scroll Terminal View Down", Machine, "Scrolls the outer terminal document down one visible page without child input.", "terminal,scroll,page", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "terminal_transfer", "Hand Terminal to Daemon", Machine, "Moves this live terminal to its configured daemon (default if unset).", "terminal,transfer,daemon", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD_IN("view", "terminal_adopt", "Adopt Terminal", Machine, "Moves this live terminal into Wheelhouse without replacing its view.", "terminal,adopt,hosting", UISHELL_CMD_FLAG_UI, UISHELL_Q_NONE),
  UISHELL_CMD("terminal_fixture", "Terminal Fixture", Machine, "Opens a deterministic terminal glyph fixture tab.", "tab,terminal,glyph,fixture", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD("scroll_region_fixture", "Scroll Region Fixture", Grid, "Opens a two-axis scroll region fixture.", "tab,scroll,fixture", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD("open_table", "Open Table", Grid, "Opens a table tab over one of the canned tables.", "tab,table,grid,binnacle", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
  UISHELL_CMD("binary", "Binary", Grid, "Opens a Binary tab.", "tab,file,hex", UISHELL_CMD_FLAG_TAB, UISHELL_Q_NONE),
};

internal UIShell_AppRegSlot uishell_app_reg_slot_from_query_reg_slot(UIShell_RegSlot slot);

internal UIShell_AppCmdInfo
uishell_app_cmd_info_from_cmd_info(UIShell_CmdInfo *info)
{
  UIShell_AppCmdInfo result = {0};
  if(info != &uishell_nil_cmd_info)
  {
    result.string = info->string;
    result.display_name = info->display_name;
    result.icon_kind = info->icon_kind;
    result.description = info->description;
    result.search_tags = info->search_tags;
    result.ctx_filter = info->ctx_filter;
    result.flags = info->flags;
    result.query_flags = info->query.flags;
    result.query_slot = uishell_app_reg_slot_from_query_reg_slot(info->query.slot);
    result.query_expr = info->query.expr;
    result.query_view_name = info->query.view_name;
  }
  return result;
}

#define UISHELL_CMD_PACK_INFO_FUNCTIONS(prefix, table) \
internal U64 \
prefix##_cmd_count(void) \
{ \
  return ArrayCount(table); \
} \
internal UIShell_AppCmdInfo \
prefix##_cmd_info_from_index(U64 idx) \
{ \
  UIShell_AppCmdInfo result = {0}; \
  if(idx < ArrayCount(table)) \
  { \
    result = uishell_app_cmd_info_from_cmd_info(&table[idx]); \
  } \
  return result; \
} \
internal UIShell_AppCmdInfo \
prefix##_cmd_info_from_string(String8 string) \
{ \
  UIShell_AppCmdInfo result = {0}; \
  for EachElement(idx, table) \
  { \
    if(str8_match(string, table[idx].string, 0)) \
    { \
      result = uishell_app_cmd_info_from_cmd_info(&table[idx]); \
      break; \
    } \
  } \
  return result; \
}

UISHELL_CMD_PACK_INFO_FUNCTIONS(uishell_app_config_cmd_pack, uishell_app_config_cmd_info_table)
UISHELL_CMD_PACK_INFO_FUNCTIONS(uishell_app_file_cmd_pack, uishell_app_file_cmd_info_table)
UISHELL_CMD_PACK_INFO_FUNCTIONS(uishell_app_viewer_cmd_pack, uishell_app_viewer_cmd_info_table)

#undef UISHELL_CMD_PACK_INFO_FUNCTIONS

internal UIShell_AppRegSlot
uishell_app_reg_slot_from_query_reg_slot(UIShell_RegSlot slot)
{
  UIShell_AppRegSlot result = UIShell_AppRegSlot_Null;
  switch(slot)
  {
    default: break;
    case UIShell_RegSlot_Null:     {result = UIShell_AppRegSlot_Null;}break;
    case UIShell_RegSlot_FilePath: {result = UIShell_AppRegSlot_FilePath;}break;
    case UIShell_RegSlot_Cfg:      {result = UIShell_AppRegSlot_Cfg;}break;
    case UIShell_RegSlot_CmdName:  {result = UIShell_AppRegSlot_CmdName;}break;
    case UIShell_RegSlot_String:   {result = UIShell_AppRegSlot_String;}break;
    case UIShell_RegSlot_Cursor:   {result = UIShell_AppRegSlot_Cursor;}break;
    case UIShell_RegSlot_Vaddr:    {result = UIShell_AppRegSlot_Vaddr;}break;
  }
  return result;
}

#undef UISHELL_CMD_IN
#undef UISHELL_CMD
#undef UISHELL_Q_ADDR
#undef UISHELL_Q_CURSOR
#undef UISHELL_Q_STRING
#undef UISHELL_Q_RECENT
#undef UISHELL_Q_FILE_OPT
#undef UISHELL_Q_FILE
#undef UISHELL_Q_NONE
#undef UISHELL_CMD_FLAG_TAB
#undef UISHELL_CMD_FLAG_UI

////////////////////////////////
//~ rjf: App Default Bindings

#define UISHELL_BIND(name, key, mods) {str8_lit_comp(name), {WM_Key_##key, mods}}

read_only global UIShell_DefaultBinding uishell_app_config_default_binding_table[] =
{
  UISHELL_BIND("new_project", N, WM_Modifier_Accel|WM_Modifier_Shift),
  UISHELL_BIND("open_project", O, WM_Modifier_Accel|WM_Modifier_Shift),
  UISHELL_BIND("save_project", S, WM_Modifier_Accel|WM_Modifier_Shift),
};

read_only global UIShell_DefaultBinding uishell_app_file_default_binding_table[] =
{
  UISHELL_BIND("open", O, WM_Modifier_Accel),
};

read_only global UIShell_DefaultBinding uishell_app_viewer_default_binding_table[] =
{
  UISHELL_BIND("goto_line", G, WM_Modifier_Accel),
  UISHELL_BIND("goto_address", G, WM_Modifier_Alt),
  UISHELL_BIND("search", F, WM_Modifier_Accel),
  UISHELL_BIND("search_backwards", R, WM_Modifier_Accel),
  UISHELL_BIND("find_next", F3, 0),
  UISHELL_BIND("find_prev", F3, WM_Modifier_Accel),
  UISHELL_BIND("find_prev", F3, WM_Modifier_Shift),
};

#define UISHELL_CMD_PACK_BINDING_FUNCTIONS(prefix, table) \
internal U64 \
prefix##_binding_count(void) \
{ \
  return ArrayCount(table); \
} \
internal UIShell_DefaultBinding \
prefix##_binding_from_index(U64 idx) \
{ \
  UIShell_DefaultBinding result = {0}; \
  if(idx < ArrayCount(table)) \
  { \
    result = table[idx]; \
  } \
  return result; \
}

UISHELL_CMD_PACK_BINDING_FUNCTIONS(uishell_app_config_cmd_pack, uishell_app_config_default_binding_table)
UISHELL_CMD_PACK_BINDING_FUNCTIONS(uishell_app_file_cmd_pack, uishell_app_file_default_binding_table)
UISHELL_CMD_PACK_BINDING_FUNCTIONS(uishell_app_viewer_cmd_pack, uishell_app_viewer_default_binding_table)

#undef UISHELL_CMD_PACK_BINDING_FUNCTIONS

#undef UISHELL_BIND

#endif // UISHELL_COMMANDS_H
