// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Panels that follow another panel's selection (uishell_follow.c;
// docs/core/sidebar-design/following-panels.md).
#ifndef UISHELL_FOLLOW_H
#define UISHELL_FOLLOW_H

// What a following View keeps between items: its Renderer's own state goes
// with the item it shows.
typedef struct UIShell_FollowState UIShell_FollowState;
struct UIShell_FollowState
{
  UIShell_FollowState *next;
  RD_ViewAddress view;
  // Its header, its content and what is under it are one page to Tab.
  UIShell_PageFocus focus;
  // The user came in from the list: the first control gets the keys.
  B32 entered;
};

// A following View's frame: its header, and the content's place under it.
typedef struct UIShell_FollowFrame UIShell_FollowFrame;
struct UIShell_FollowFrame
{
  UIShell_FollowState *state;
  Rng2F32 rect;
  UI_Box *page;
  // The page's stop for the content, which has the keys while it is there.
  UI_Key stop;
  B32 content_has_keys;
  // Nothing is selected: the content isn't drawn.
  B32 empty;
};

internal B32 uishell_follow_begin(UIShell_FollowFrame *f, WH_ViewContext *ctx);
internal void uishell_follow_end(UIShell_FollowFrame *f, WH_ViewContext *ctx);
// The user's own slot beside `view`, showing what it has selected.
internal void uishell_follow_beside(RD_ViewAddress view);
// Tells the core what `view`'s table has selected, when that changed.
internal void uishell_follow_report(RD_ViewAddress view, WheelhouseTable *table);
// Puts the keys in the View that follows `view`, and it in front where only
// one fits; 0 when none follows it.
internal B32 uishell_follow_enter(RD_ViewAddress view);
// As uishell_follow_enter, only where one of the two shows: a click there
// opens the item.
internal void uishell_follow_clicked(RD_ViewAddress view);
// Gives the room of a View and its follower to one of them where both don't
// fit.
internal void uishell_follow_make_room(UIShell_WorkspaceMount *mount, Rng2F32 area);

#endif // UISHELL_FOLLOW_H
