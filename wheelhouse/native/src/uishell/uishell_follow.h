// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Panels that follow another panel's selection (uishell_follow.c;
// docs/core/sidebar-design/following-panels.md).
#ifndef UISHELL_FOLLOW_H
#define UISHELL_FOLLOW_H

#include "uishell/uishell_acts.h"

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
  // The buttons and boxes around the content have the keys, not the content.
  B32 page_has_keys;
  // A text box had the keys, as of the last frame.
  B32 writing;
  UIShell_ActsState acts;
  UIShell_ActsState message;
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
  UIShell_Look look;
  UIShell_Acts acts;
  UIShell_Acts message;
  B32 content_has_keys;
  // Nothing is selected: the content isn't drawn.
  B32 empty;
};

// A table's part (uishell_table_variables.c): before and after each of its
// frames.
internal void uishell_table_prepare(RD_ViewAddress view, WheelhouseTable *table);
internal void uishell_table_report(RD_ViewAddress view, WheelhouseTable *table);
// `view`'s table, 0 where it shows none: told what came where the View wasn't
// drawn, as behind the one that follows it (uishell_table.c).
internal WheelhouseTable *uishell_table_from_view(RD_ViewAddress view);

internal B32 uishell_follow_begin(UIShell_FollowFrame *f, WH_ViewContext *ctx);
internal void uishell_follow_end(UIShell_FollowFrame *f, WH_ViewContext *ctx);
// The user's own slot beside `view`, showing what it has selected.
internal void uishell_follow_beside(RD_ViewAddress view);
// Whether `view` shows what `followed` has selected: what one reads while the
// keys stay in the list, so it isn't dimmed as another inactive panel is.
internal B32 uishell_follow_shows(RD_ViewAddress view, RD_ViewAddress followed);
// Tells the core that a person chose `item`, which says `text`, as `view`'s
// `output` (data/views.kdl): what follows it shows that.
internal void uishell_follow_choose(RD_ViewAddress view, String8 output, String8 item, String8 text);
// Puts the keys in the View that follows `view`, and it in front where only
// one fits; 0 when none follows it.
internal B32 uishell_follow_enter(RD_ViewAddress view);
// As uishell_follow_enter, only where one of the two shows: a click there
// opens the item.
internal void uishell_follow_clicked(RD_ViewAddress view);
// Whether what surrounds the content `view` follows with has the keys, so a
// terminal there gets none.
internal B32 uishell_follow_page_has_keys(RD_ViewAddress view);
// Gives the room of a View and its follower to one of them where both don't
// fit, noting it in `mount->held`.
internal void uishell_follow_make_room(Arena *arena, UIShell_WorkspaceMount *mount, Rng2F32 area);

#endif // UISHELL_FOLLOW_H
