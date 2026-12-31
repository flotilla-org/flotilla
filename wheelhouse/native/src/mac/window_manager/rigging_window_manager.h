// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef RIGGING_WINDOW_MANAGER_H
#define RIGGING_WINDOW_MANAGER_H

// The hooks over rigging-window (wheelhouse/crates/wheelhouse-window), beside
// the Mac's own layer until it has proven itself (ADR 0015):
// --window_manager:rigging, or WHEELHOUSE_WINDOW_MANAGER=rigging.

#include "window.h"

#define RIG_WM_CONTROL_CAP 128
#define RIG_WM_POPUP_INPUT_CAP 16

// Bits a wake carries.
#define RIG_WM_WAKE  (1u<<0)
#define RIG_WM_FRAME (1u<<1)

typedef struct RIG_WM_Window RIG_WM_Window;
struct RIG_WM_Window
{
  RIG_WM_Window *next;
  RIG_WM_Window *prev;
  U32 id;
  void *view;
  WM_WindowFacts facts;
  WM_WindowFacts told; // as of its last events
  Vec2F32 mouse;
  // What a frame says of the title bar goes to the layer together, before the
  // next event could need it, and only when it is other than last time.
  B32 custom_border;
  F32 title_thickness;
  WheelhouseWindowRect controls[RIG_WM_CONTROL_CAP];
  U64 control_count;
  U64 chrome_hash;
  WM_TextInput text_input;
  // Popups are not in the window list: their input is their owner's.
  RIG_WM_Window *owner;
  RIG_WM_Window *first_popup;
  RIG_WM_Window *next_popup;
  B32 popup_shown;
  B32 popup_dirty;
  Rng2F32 popup_rect, popup_blur;
  Rng2F32 popup_owner_rect; // as it was placed
  F32 popup_blur_radius, popup_blur_opacity;
  B32 popup_blur_dark;
  WheelhouseWindowRect popup_input[RIG_WM_POPUP_INPUT_CAP];
  U64 popup_input_count;
};

typedef struct RIG_WM_State RIG_WM_State;
struct RIG_WM_State
{
  Arena *arena;
  WM_SystemInfo system_info;
  RIG_WM_Window *first_window;
  RIG_WM_Window *last_window;
  RIG_WM_Window *free_window;
  WheelhouseWindowSystem system; // as last read, with the facts
  B32 system_buttons;
  B32 native_menus;
  // Menu commands' names, by the number their item carries.
  String8 *commands;
  U64 command_count, command_cap;
  // Taken from turns, for the next wm_get_events.
  Arena *event_arena;
  WM_EventList events;
  B32 key_is_down[WM_Key_COUNT];
  // Frames built inside AppKit's loop.
  B32 was_resizing;
  B32 in_live_frame;
  B32 suppress_live_frames; // tests only
  U64 live_us;
};

global RIG_WM_State *rig_wm_state = 0;

internal RIG_WM_Window *rig_wm_window_from_handle(WM_Window handle);
internal void rig_wm_read_facts(void);
// Gives the layer what frames have said and it has yet to hear.
internal void rig_wm_commit(void);

#endif // RIGGING_WINDOW_MANAGER_H
