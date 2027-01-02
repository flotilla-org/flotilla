// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef UISHELL_VIEWS_H
#define UISHELL_VIEWS_H

// Shared by sidebar, card and ordinary tab grips in the unity build.
enum { UIShell_DragThresholdPT = 10 };
read_only global F32 UIShell_GripWidthEM = 1.5f;

// Optional terminal measurements, independent of the workload driving the views.
// The collector owns storage and resets it at the start of each measured frame.
typedef struct UIShell_TerminalMetrics UIShell_TerminalMetrics;
struct UIShell_TerminalMetrics
{
  U64 provider_starts, provider_start_us, background_starts;
  U64 provider_resize_us, provider_update_us, empty_layout_resizes, provider_resizes;
  U64 background_updates, snapshot_deferred;
  U64 deferred, glyph_us, rebuilds, cells_built, terminal_visits, updates;
};
global UIShell_TerminalMetrics *uishell_terminal_metrics;
// Moves whenever any terminal View's session or size changes, or its state
// comes or goes: the Automation Endpoint's input stamp reads it rather than
// every terminal (uishell_automation_stamp). Moved only through
// uishell_terminal_automation_touch, so every site is one grep away.
global U64 uishell_terminal_automation_generation;
internal void uishell_terminal_automation_touch(void) { uishell_terminal_automation_generation += 1; }

////////////////////////////////
//~ rjf: Renderer UI Functions (uishell_renderers.h)

WH_VIEW_UI_FUNCTION_DEF(pinned_cards);
WH_VIEW_UI_FUNCTION_DEF(sidebar_section);
WH_VIEW_UI_FUNCTION_DEF(shell_text);
WH_VIEW_UI_FUNCTION_DEF(terminal);
WH_VIEW_UI_FUNCTION_DEF(jackstay);
WH_VIEW_UI_FUNCTION_DEF(scroll_region_fixture);
WH_VIEW_UI_FUNCTION_DEF(table);
WH_VIEW_UI_FUNCTION_DEF(rich_text);
internal B32 uishell_rt_view_is_conversation(RD_ViewAddress view);
internal B32 uishell_terminal_view_background(RD_ViewState *vs, Vec4F32 *color);
WH_VIEW_UI_FUNCTION_DEF(sessions);
WH_VIEW_UI_FUNCTION_DEF(binary);
WH_VIEW_UI_FUNCTION_DEF(placeholder);
WH_VIEW_UI_FUNCTION_DEF(watch);
WH_VIEW_UI_FUNCTION_DEF(getting_started);
WH_VIEW_UI_FUNCTION_DEF(pending);
WH_VIEW_UI_FUNCTION_DEF(picker);
WH_VIEW_UI_FUNCTION_DEF(connect);
WH_VIEW_UI_FUNCTION_DEF(user_settings);
// What + opens: a workspace whose one View is the picker (uishell_picker.c).
internal CFG_Node *uishell_picker_open(CFG_Node *window, String8 group, String8 project);
WH_SLOT_PLACEHOLDER_FUNCTION_DEF(terminal);

// The pending page's state: commands sent to it while it waits, replayed to
// the View it becomes.
typedef struct UIShell_PendingViewState UIShell_PendingViewState;
struct UIShell_PendingViewState
{
  Arena *deferred_cmd_arena;
  UIShell_CmdList deferred_cmds;
};

// What is typed in the picker; what is chosen in it is the core's.
typedef struct UIShell_PickerField UIShell_PickerField;
struct UIShell_PickerField
{
  UIShell_PickerField *next;
  // Its row's key, hashed.
  U64 row;
  // The core's count of texts it changed itself, when this one was read.
  U64 texts;
  UIShell_TextBox box;
};

typedef struct UIShell_PickerViewState UIShell_PickerViewState;
struct UIShell_PickerViewState
{
  B32 initialized;
  UIShell_PageFocus focus;
  // The one menu open, if the core says one is.
  UIShell_MenuFrom menu;
  UIShell_TextField message;
  // Lasts as long as the view, and holds the text rows' boxes.
  Arena *arena;
  UIShell_PickerField *first_field;
  // Why the last Start could not be made.
  U8 refusal[256];
  U64 refusal_size;
  B32 copied;
  // It stands among other Views, and not for a workspace of its own.
  B32 beside;
  // It holds a failed start's choices, to change.
  B32 filled;
  // Its message box was given the keys as it opened.
  B32 opened;
};

// The steps of Fleets, each the whole page.
typedef enum UIShell_ConnectStep
{
  // Nothing is joined: an invite, pasted, as the page opens.
  UIShell_ConnectStep_Start,
  UIShell_ConnectStep_List,
  // An invite, or a reply, pasted.
  UIShell_ConnectStep_Paste,
  UIShell_ConnectStep_LetIn,
  // What was pasted, and what became of it.
  UIShell_ConnectStep_Opened,
  // One of this machine's own joins.
  UIShell_ConnectStep_Join,
}
UIShell_ConnectStep;

// Where Fleets is, and what is typed in it (uishell_connect.c).
typedef struct UIShell_ConnectViewState UIShell_ConnectViewState;
struct UIShell_ConnectViewState
{
  UIShell_PageFocus focus;
  // An invite or a reply, pasted.
  UIShell_TextField message;
  // What this person and this computer are to be called, first filled in for
  // the invite `names_of`, a hash of its link.
  UIShell_TextField person;
  UIShell_TextField computer;
  U64 names_of;
  // A hash of what was last copied, and of the screen shown.
  U64 copied;
  U64 screen;
  UIShell_ConnectStep step;
  // A hash of the reply whose join shows.
  U64 join;
  // Something pasted is being opened; the invite that is open is being joined by.
  B32 opening;
  B32 joining;
};

// What is open and typed in Settings (uishell_settings_page.c); which page it
// shows, and what is on it, are the core's.
typedef enum UIShell_SettingsMenu
{
  UIShell_SettingsMenu_None,
  UIShell_SettingsMenu_Pages,
  UIShell_SettingsMenu_Choices,
  UIShell_SettingsMenu_More,
}
UIShell_SettingsMenu;

// A text row's box: what is typed is saved by Enter, or on leaving it.
typedef struct UIShell_SettingsField UIShell_SettingsField;
struct UIShell_SettingsField
{
  UIShell_SettingsField *next;
  // Its row's key, hashed.
  U64 row;
  B32 active;
  UIShell_TextBox box;
};

typedef struct UIShell_SettingsPageState UIShell_SettingsPageState;
struct UIShell_SettingsPageState
{
  WheelhouseSettingsPage *core;
  Arena *arena;
  UIShell_PageFocus focus;
  UIShell_TextBox search;
  UIShell_SettingsField *first_field;
  // The menu open, and the key, hashed, of the row it is for.
  UIShell_SettingsMenu open;
  U64 open_row;
  UIShell_MenuFrom menu;
  // The color being changed: its row, and its hue, saturation and value,
  // which it keeps where the color itself has lost them.
  U64 color_row;
  U32 color;
  Vec3F32 hsv;
  // Asking what to save the theme as.
  B32 naming;
  UIShell_TextBox name;
  U8 said[256];
  U64 said_size;
  B32 said_wrong;
  // It is new, and scrolls into sight.
  B32 said_shows;
};

#endif // UISHELL_VIEWS_H
