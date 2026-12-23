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

// The shell's own config schemas; each Renderer's presentation settings are
// in the registry (uishell_renderers.h). uishell_name_schemas has both.
read_only global UIShell_NameSchemaInfo uishell_name_schema_info_table[] =
{
  {str8_lit_comp("user"), str8_lit_comp(
    "@inherit(code_defaults)"
    "x:{"
    "@display_name('Animations') @description(\"Enables animations.\") @default(1) 'animations': bool,"
    "@display_name('Scrolling Animations') @description(\"Enables scrolling animations.\") @expand_if(\"$.animations\") @default(1) 'scrolling_animations': bool,"
    "@display_name('Tooltip Animations') @description(\"Enables tooltip animations.\") @expand_if(\"$.animations\") @default(1) 'tooltip_animations': bool,"
    "@display_name('Menu Animations') @description(\"Enables menu animations.\") @expand_if(\"$.animations\") @default(1) 'menu_animations': bool,"
    "@display_name('Workspace Animations') @description(\"Flies the view between workspaces and the overview. Off, or with the system's reduce motion, it cuts.\") @expand_if(\"$.animations\") @default(1) 'workspace_animations': bool,"
    "@display_name('Animation Speed') @description(\"Multiplies UI animation speed; lower is slower, useful for inspecting transitions.\") @expand_if(\"$.animations\") @default(1.f) 'animation_speed': @range[0.1f, 3.f] f32,"
    "@display_name('UI Font') @description(\"Path to the font used when displaying non-code UI elements. Empty uses the embedded default.\") @default('') 'main_font': string,"
    "@display_name('Code Font') @description(\"Path to the font used when displaying code and terminal cells. Empty uses the embedded default.\") @default('') 'code_font': string,"
    "@display_name('Deny Application Clipboard Writes') @description(\"Discards clipboard writes and clears from focused local or remote terminal applications. Writes are allowed by default. Operator Copy remains available.\") @default(0) 'deny_application_clipboard_writes': bool,"
    "@display_name('Terminal Fallback Fonts') @description(\"Comma, semicolon, or newline separated font paths used as terminal glyph fallbacks before embedded terminal fallback fonts.\") @default('') 'terminal_fallback_fonts': string,"
    "@default(\"Default (Dark)\") @display_name('User Theme') @description(\"The user's theme, which describes all colors used throughout the UI.\") 'theme': string,"
    "@no_expand @display_name('User Theme') 'theme_colors': set,"
    "@display_name('Autocompletion Lister') @description(\"Enables the autocompletion lister while typing expressions.\") @default(1) 'autocompletion_lister': bool,"
    "@display_name('View Call Argument Helper') @description(\"Enables the view call argument helper while typing expressions.\") @default(1) 'view_call_argument_helper': bool,"
    "@default(1) @display_name('Cursor Scope Lines') @description(\"Controls whether or not scopes containing the cursor in text views are drawn.\") 'cursor_scope_lines': bool,"
    "@default(1) @display_name('Cursor Scope End Annotations') @description(\"Controls whether or not ending annotations for scopes containing the cursor are drawn.\") 'cursor_scope_end_annotations': bool,"
    "@default(1) @display_name('Cursor Trail') @description(\"Controls whether or not a movement trail of the cursor is drawn.\") 'cursor_trail': bool,"
    "@default(1) @display_name('Popup Windows') @description(\"Shows menus in windows of their own, so they can reach past the window's edges. Where that isn't supported, menus stay inside the window.\") 'popup_windows': bool,"
    "@default(1) @display_name('Popup Tooltips') @description(\"Shows tooltips in windows of their own, so they can reach past the window's edges. Needs Popup Windows.\") 'popup_tooltips': bool,"
    "@default(1) @display_name('Popup Cards') @description(\"Shows the sidebar's hover and floating cards in windows of their own, so they can reach past the window's edges. Needs Popup Windows.\") 'popup_cards': bool,"
    "@default('') @display_name('Glass') @description(\"How floating surfaces (menus, hover cards, a View's bars) are drawn: off, opaque; tint, translucent; blur, translucent over a blur of what's behind; liquid, as blur for now. Empty follows the theme. A software renderer draws at most tint, reduce transparency at most tint and increase contrast off.\") 'glass': string,"
    "@default(1) @display_name('Drop Shadows') @description(\"Controls whether or not drop shadows are drawn.\") 'drop_shadows': bool,"
    "@default(1.f) @display_name('Rounded Corner Amount') @description(\"Controls the degree to which UI corners are rounded.\") 'rounded_corner_amount': @range[0, 1] f32,"
    "@default(1) @display_name('Native Window Decorations') @description(\"Shows native traffic lights in custom window title bars.\") 'mac_window_decorations': bool,"
    "@default(0) @display_name('Native Menu Bar') @description(\"Uses the macOS menu bar instead of the in-window menu.\") 'mac_native_menu_bar': bool,"
    "@default(0) @display_name('Compact Menu Bar') @description(\"Collapses the in-window menu bar into a single drop-down button, freeing the title-bar row.\") 'compact_menu_bar': bool,"
    "@default(0) @display_name('Show Project Selector') @description(\"Shows the project selector (project name) in the title bar.\") 'show_project_selector': bool,"
    "@default(0) @display_name('Show Status Bar') @description(\"Shows the bottom status bar (build/version, task and error status).\") 'show_status_bar': bool,"
    "@default(1) @display_name('Direct Cleat Attach') @description(\"Opens a vessel's terminal straight onto its Cleat session when its provider offers one. Off, it opens through its attach command when there is one. Changing it reopens open terminals the other way.\") 'direct_cleat_attach': bool,"
    "@default('automatic') @display_name('Agent Opens As') @description(\"Which of an agent's Facets opening it shows: conversation, terminal, or automatic: its conversation, else its terminal. One the agent doesn't have opens as automatic would. Changing it reopens open agents.\") 'agent_opens_as': string,"
    "@default('rows') @display_name('Overview View Mode') @description(\"How the overview lays out workspaces: rows, each group a strip that slides sideways, or grid, each group a block of tiles.\") 'overview_view_mode': string,"
    "@default('shelves') @display_name('Overview Grid Packing') @description(\"How the overview's grid packs its groups into the region: shelves, every tile one size, or treemap, a rectangle per group by how many workspaces it has.\") 'overview_grid_packing': string,"
    "@default(160.f) @display_name('Overview Readable Tile Width') @description(\"How wide, in points, a tile in the overview's grid needs to be to read. When the current workspace's tile would be narrower with the whole grid in view, the overview zooms in on it and pans.\") 'overview_readable_tile_width': @range[0.f, 2000.f] f32,"
    "@default(1) @display_name('Show Tool Strip') @description(\"Shows the strip of icons at the workspace's left edge, when it holds something besides the View on screen: its subject, layouts, Views, related workspaces and linked items.\") 'show_tool_strip': bool,"
    "@default('sectioned') @display_name('View Dock Style') @description(\"How a View Dock draws its sections: sectioned, one rounded shape with a rule between them; pills, a rounded shape each; or tabs, tab strips with the workspace's borders.\") 'view_dock_style': string,"
    "@default(1.f) @display_name('Tool Strip Subject Size') @description(\"The height of the tool strip's subject section, in items.\") 'tool_strip_subject_size': @range[0.f, 64.f] f32,"
    "@default(2.f) @display_name('Tool Strip Layouts Size') @description(\"The height of the tool strip's layouts section, in items; it scrolls past that.\") 'tool_strip_layouts_size': @range[0.f, 64.f] f32,"
    "@default(6.f) @display_name('Tool Strip Views Size') @description(\"The height of the tool strip's Views section, in items; it scrolls past that.\") 'tool_strip_views_size': @range[0.f, 64.f] f32,"
    "@default(4.f) @display_name('Tool Strip Related Size') @description(\"The height of the tool strip's related-workspaces section, in items; it scrolls past that. The linked items take the rest.\") 'tool_strip_related_size': @range[0.f, 64.f] f32,"
    "@default('full') @display_name('Automation') @description(\"What local clients may do over the Automation Endpoint: off, observe or full. Off serves none of its routes, from the next frame, and tells terminals no address, from the next launch.\") 'automation': string,"
    "@default('on') @display_name('Accessibility') @description(\"Whether assistive tools (screen readers, computer-use agents) may read and drive each window through the platform's accessibility API: on or off; any other value is off. Apart from Automation, which doesn't limit it. See docs/accessibility.md.\") 'accessibility': string,"
    "@default('off') @display_name('Automation Terminal Text') @description(\"Whether automation clients may read a terminal's visible text: off or screen. Never its scrollback.\") 'automation_terminal_text': string,"
    "@default(0) @display_name('Hover Cards Outside Sidebar') @description(\"Anchors hover cards beyond the sidebar edge instead of near the hovered row or chip.\") 'hover_cards_outside_sidebar': bool,"
    "@default(1) @display_name('Overlay Scroll Bars') @description(\"Draws thin scroll bars that float over content and fade out when idle, instead of the classic gutter scroll bars.\") 'overlay_scrollbars': bool,"
    "@default('cards') @display_name('Look') @description(\"The shape of the window, apart from the theme's colors: cards, rounded panels with gaps on a ground of their own; classic, flush panels with lines between them. It sets what Panel Ground, Panel Corner Radius, Panel Gap, Panel Border, Rounded Corner Amount, Tab Style, Row Padding and Section Padding are when they aren't set.\") 'look': string,"
    "@default(0) @display_name('Panel Ground') @description(\"Draws the window behind the panels, the sidebar and the title bar in the theme's ground color, with no line between them. A panel alone in its workspace fills it, with no gap or rounded corners.\") 'panel_ground': bool,"
    "@default(0.f) @display_name('Panel Corner Radius') @description(\"How far panels' corners are rounded, in ems of their text.\") 'panel_corner_radius': @range[0.f, 2.f] f32,"
    "@default(0.f) @display_name('Row Padding') @description(\"Extra height for the sidebar's and menus' rows, in ems. Terminals, tables and code keep their own density.\") 'row_padding': @range[0.f, 1.f] f32,"
    "@default(0.f) @display_name('Section Padding') @description(\"Extra space around a page and the sidebar's groups, in ems.\") 'section_padding': @range[0.f, 2.f] f32,"
    "@default(0.55f) @display_name('Inactive Panel Dim') @description(\"Fades panels other than the keyboard-focused one toward the background, as a subtractive focus cue. 0 disables.\") 'inactive_panel_dim': @range[0.f, 0.8f] f32,"
    "@default(0.f) @display_name('Panel Gap') @description(\"Space between adjacent panels, in ems. 0 = flush (panels share a single seam); a larger value separates them as cards.\") 'panel_gap': @range[0.f, 1.f] f32,"
    "@default(1.f) @display_name('Panel Border') @description(\"Thickness of panel frame borders, in pixels (rounded down to whole pixels; values below 1 hide the borders).\") 'panel_border_px': @range[0.f, 4.f] f32,"
    "@default(0.4f) @display_name('Tab Gap') @description(\"Space between adjacent tabs, in ems. 0 = flush; larger values expose the tab bar background between tabs.\") 'tab_gap': @range[0.f, 1.f] f32,"
    "@default('auto') @display_name('Panel Actions') @description(\"When a panel's ⋯ menu button shows: auto, while the panel has focus or the pointer is over its header; always.\") 'panel_actions': string,"
    "@default('body') @display_name('Tab Style') @description(\"How workspace panels draw their tabs: body, the selected tab opens into the panel; line, uppercase labels over an accent underline; segmented, the selected tab raised like a segmented control; pill, a soft fill behind the selected tab.\") 'tab_style': string,"
    "@default('line') @display_name('Sidebar Tab Style') @description(\"How sidebar section headers draw their tab lists: body, line or segmented.\") 'sidebar_tab_style': string,"
    "@default(0) @display_name('Tabs In Title Bar') @description(\"Renders the main workspace's top-row panel tabs in the window title bar, alongside whatever menu form is shown.\") 'tabs_in_title_bar': bool,"
    "@default(2) @display_name('User Tab Width') 'tab_width': @range[1, 32] u64,"
    "@default(1) @display_name('Focus Menu Bar With Alt') @description(\"Mimics standard Windows behavior of focusing the menu bar using the Alt key.\") 'focus_menu_bar_with_alt': bool,"
    "@default(0) @display_name('Use Native File System Dialog') @description(\"Uses the operating system's file system dialog box.\") 'use_native_file_system_dialog': bool,"
    "@default(1) @display_name('Transient Tabs') @description(\"When snapping to source code locations, opens new files in a transient tab if they are not already open.\") 'transient_tabs': bool,"
    "}"
  )},
  {str8_lit_comp("project"), str8_lit_comp(
    "x:{"
    "@display_name('Project Name') 'name': string,"
    "@default(2) @display_name('Project Tab Width') 'tab_width': @range[1, 32] u64,"
    "@display_name('Display Pointer Addresses Before Contents') @description(\"When visualizing pointers, always shows the address first.\") @default(0) display_pointer_addresses_before_contents: bool,"
    "@default(\"None\") @display_name('Project Theme') @description(\"The project's theme, which can override the user's theme.\") 'theme': string,"
    "@no_expand @display_name('Project Theme') @description(\"The project's theme colors, which can override the user's theme.\") 'theme_colors': set,"
    "}"
  )},
  {str8_lit_comp("theme_color"), str8_lit_comp(
    "x:{"
    "@display_name('Tags') tags: string,"
    "@display_name('Value') value: @color @hex u32,"
    "}"
  )},
  {str8_lit_comp("window"), str8_lit_comp(
    "x:{"
    "@display_name('Workspace Name') @description(\"Name of the window-backed workspace.\") 'label': string,"
    "@default(1) @display_name('Smooth UI Text') @description(\"Controls whether or not UI text is fully anti-aliased.\") 'smooth_ui_text': bool,"
    "@default(1) @display_name('Hint UI Text') @description(\"Controls whether or not UI text is hinted.\") 'hint_ui_text': bool,"
    "@default(0) @display_name('Smooth Code Text') @description(\"Controls whether or not code text is fully anti-aliased.\") 'smooth_code_text': bool,"
    "@default(1) @display_name('Hint Code Text') @description(\"Controls whether or not code text is hinted.\") 'hint_code_text': bool,"
    "@default(11) @display_name('Window Font Size') @description(\"Controls the window's default font size.\") 'font_size': @range[6, 72] u64,"
    "@default(3.f) @display_name('Window Row Height') @description(\"Controls the window's default row height, in multiples of the font size.\") 'row_height': @range[1.75f, 5.f] f32,"
    "@default(3.f) @description(\"Controls the height of tabs, in multiples of the font size.\") 'tab_height': @range[1.75f, 5.f] f32,"
    "@default(1) @display_name('Use Project Theme') @description(\"Prefer using the project theme for this window, if any.\") 'use_project_theme': bool,"
    "}"
  )},
  {str8_lit_comp("workspace"), str8_lit_comp(
    "x:{"
    "@display_name('Workspace Name') 'label': string,"
    "@optional @display_name('Workspace Theme') @description(\"Theme preset or theme file used when rendering this workspace. Empty inherits the window/default theme.\") 'theme': string,"
    "}"
  )},
  {str8_lit_comp("tab"), str8_lit_comp(
    "@row_commands(@file copy_tab_full_path, @file show_file_in_explorer, duplicate_tab, close_tab)"
    "x:{"
    "@override @display_name('Tab Font Size') @description(\"Controls the tab's font size.\") @no_callee_helper 'font_size': @range[6, 72] u64,"
    "}"
  )},
  {str8_lit_comp("recent_project"), str8_lit_comp("x:{'path':path, 'name':string}")},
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
