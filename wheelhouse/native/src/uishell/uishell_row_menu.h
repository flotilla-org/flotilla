// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The menu of a sidebar row: what can be done with the thing it shows
// (uishell_row_menu.c; docs/design/sidebar-headers.md, "A row's menu").
#ifndef UISHELL_ROW_MENU_H
#define UISHELL_ROW_MENU_H

typedef struct UIShell_RowMenu UIShell_RowMenu;
struct UIShell_RowMenu
{
  // 0 while it is closed.
  WheelhouseRowMenu *menu;
  Arena *arena;
  // The row it is of, copied from its node.
  WheelhouseText key;
  String8 label;
  WheelhouseEntity entity;
  // The link of the table it is a row of, and what a click on it opens; empty
  // for a row that is no table's.
  String8 table, opens;
  // How its level shows (wheelhouse_level_menu) is here too.
  B32 has_level;
  // The workspace a row stands for that has no subject.
  CFG_ID workspace;
  // The build it was opened in, and the ⋯ it ends level with, if that opened it.
  U64 build;
  UI_Key more;
  // The form of the act that asks, by the item it is of.
  String8 item;
  UIShell_ActsState acts;
  UIShell_PageFocus focus;
  F32 height;
  // The workspace it asks whether to close; zero while it lists.
  WheelhouseWorkspaceId closing;
};

// Opens the menu of `node`'s row at `off` from the box `anchor`, or under it
// and level with its end where it is the row's ⋯ (`more`).
internal void uishell_row_menu_open(RD_WindowState *ws, UIShell_SidebarNode node, B32 has_level, UI_Key anchor, Vec2F32 off, B32 more);
internal B32 uishell_row_menu_is_open(UIShell_SidebarState *state, UIShell_SidebarNode node);
internal void uishell_row_menu_close(UIShell_RowMenu *m);
// Builds the open menu, once a frame.
internal void uishell_row_menu_ui(RD_WindowState *ws);

#endif // UISHELL_ROW_MENU_H
