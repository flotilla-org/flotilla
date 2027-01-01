// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// What can be done with the item a View follows (uishell_acts.c;
// docs/core/sidebar-design/inbox.md).
#ifndef UISHELL_ACTS_H
#define UISHELL_ACTS_H

typedef struct UIShell_ActPlace UIShell_ActPlace;

typedef struct UIShell_ActsState UIShell_ActsState;
struct UIShell_ActsState
{
  // The item the boxes hold text for, and the verb whose form is open; hashes.
  U64 item;
  U64 form;
  B32 more;
  // One for the text under which the buttons are, or one for each of the
  // form's fields.
  UIShell_TextBox *boxes;
  U64 box_cap;
  // Why the last run couldn't be sent.
  U8 error[256];
  U64 error_size;
  // The item something was run on, then each draft it sent, ended by zeroes.
  U8 sent[4096];
  U64 sent_item;
  U64 sent_size;
  B32 sent_form;
  // The first box gets the keys, once it is built, or the menu's first row,
  // or the More button.
  B32 enter_form;
  B32 enter_menu;
  B32 leave_form;
  // As if Cancel were pressed.
  B32 close_form;
};

typedef struct UIShell_Acts UIShell_Acts;
struct UIShell_Acts
{
  UIShell_ActsState *state;
  UIShell_Look *look;
  UI_Box *page;
  UIShell_PageFocus *focus;
  WheelhouseCore *core;
  // What runs its acts: a table, on its selected row, or else a row's menu,
  // with the provider of its fleet's tables or, `in_table`, the row's table,
  // for `window`.
  WheelhouseTable *table;
  WheelhouseRowMenu *row;
  WheelhouseTablesProvider *provider;
  B32 in_table;
  U64 window;
  String8 item;
  // What the form's title says it acts on, where nothing beside it does.
  String8 of;
  WheelhouseTableActs acts;
  // It sends a message to whom the inbox's messages go to, whatever is
  // selected.
  B32 message;
  // Names its boxes, apart from the other's on the page.
  String8 id;
  // Whose More button it has: its own, or the selected item's where that is
  // all the item has.
  UIShell_Acts *more;
  const WheelhouseAct *form;
  U64 form_index;
  F32 width;
  F32 height;
  // How the last run goes, above the rest.
  String8 said;
  UIShell_TextBoxFrame *fields;
  F32 *field_y;
  UIShell_ActPlace **choices;
  // The form's line of help; none where it asks a question.
  String8 help;
  F32 confirm_y;
  UIShell_ActPlace *places;
  U64 place_count;
  // The open menu, or empty.
  Rng2F32 menu;
  // The first of the form, or the box to write in; none where neither shows.
  UI_Key first;
};

internal F32 uishell_acts_begin(UIShell_Acts *a, UIShell_ActsState *s, UIShell_Look *l, UI_Box *page, UIShell_PageFocus *focus, WheelhouseCore *core,
                                String8 item, WheelhouseTable *table, F32 width);
internal F32 uishell_message_begin(UIShell_Acts *a, UIShell_ActsState *s, UIShell_Acts *item, F32 width);
internal F32 uishell_acts_form_begin(UIShell_Acts *a, UIShell_ActsState *s, UIShell_Look *l, UI_Box *page, UIShell_PageFocus *focus, WheelhouseCore *core,
                                     String8 item, F32 width);
internal void uishell_acts_open(UIShell_ActsState *s, WheelhouseCore *core, String8 item, const WheelhouseAct *act);
internal void uishell_acts_end(UIShell_Acts *a, Rng2F32 rect);
internal B32 uishell_acts_back(UIShell_Acts *a);

#endif // UISHELL_ACTS_H
