// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef WIN32_WINDOW_MANAGER_H
#define WIN32_WINDOW_MANAGER_H

////////////////////////////////
//~ rjf: Includes / Libraries

#include <uxtheme.h>
#include <dwmapi.h>
#include <shellscalingapi.h>
#include <wtsapi32.h>
#pragma comment(lib, "gdi32")
#pragma comment(lib, "dwmapi")
#pragma comment(lib, "UxTheme")
#pragma comment(lib, "comdlg32")
#pragma comment(lib, "wtsapi32")
#ifndef WM_NCUAHDRAWCAPTION
#define WM_NCUAHDRAWCAPTION (0x00AE)
#endif
#ifndef WM_NCUAHDRAWFRAME
#define WM_NCUAHDRAWFRAME (0x00AF)
#endif

////////////////////////////////
//~ rjf: Windows

typedef struct W32_WM_TitleBarClientArea W32_WM_TitleBarClientArea;
struct W32_WM_TitleBarClientArea
{
  W32_WM_TitleBarClientArea *next;
  Rng2F32 rect;
};

typedef struct W32_WM_Window W32_WM_Window;
struct W32_WM_Window
{
  W32_WM_Window *next;
  W32_WM_Window *prev;
  HWND hwnd;
  HDC hdc;
  WM_WindowFacts facts;
  WINDOWPLACEMENT last_window_placement;
  F32 dpi;
  B32 first_paint_done;
  B32 maximized;
  B32 custom_border;
  F32 custom_border_title_thickness;
  F32 custom_border_edge_thickness;
  B32 custom_border_composition_enabled;
  Arena *paint_arena;
  W32_WM_TitleBarClientArea *first_title_bar_client_area;
  W32_WM_TitleBarClientArea *last_title_bar_client_area;
  // Popups (wm_window_popup_open) are not in the window list: their input
  // arrives as their owner's events.
  W32_WM_Window *owner;
  W32_WM_Window *first_popup;
  W32_WM_Window *next_popup;
  U32 popup_layer;
  Rng2F32 popup_rect;
  Vec2S32 popup_screen_origin;
  B32 popup_shown;
  U32 popup_buttons; // held: left, middle, right; the popup has the capture while any are
  Vec2F32 popup_last_pos;
  // The client position of the last mouse move passed on, while it is still
  // where the app last saw the pointer.
  B32 mouse_move_seen;
  Vec2F32 mouse_move_pos;
};

////////////////////////////////
//~ rjf: Monitor Gathering Bundle

typedef struct W32_WM_MonitorGatherNode W32_WM_MonitorGatherNode;
struct W32_WM_MonitorGatherNode
{
  W32_WM_MonitorGatherNode *next;
  WM_Monitor v;
};

typedef struct W32_WM_MonitorGatherBundle W32_WM_MonitorGatherBundle;
struct W32_WM_MonitorGatherBundle
{
  Arena *arena;
  W32_WM_MonitorGatherNode *first_monitor;
  W32_WM_MonitorGatherNode *last_monitor;
  U64 monitor_count;
};

////////////////////////////////
//~ rjf: Global State

typedef struct W32_WM_State W32_WM_State;
struct W32_WM_State
{
  Arena *arena;
  U32 gfx_thread_tid;
  HINSTANCE hInstance;
  HCURSOR hCursor;
  WM_SystemInfo gfx_info;
  W32_WM_Window *first_window;
  W32_WM_Window *last_window;
  W32_WM_Window *free_window;
  B32 app_inactive;
  // Each keeps every window from being seen.
  B32 session_locked;
  B32 power_watched;
  B32 on_battery;
  B32 session_disconnected;
  WM_Key key_from_vkey_table[256];
};

////////////////////////////////
//~ rjf: Globals

global W32_WM_State *w32_wm_state = 0;
global WM_EventList w32_wm_event_list = {0};
global Arena *w32_wm_event_arena = 0;
global WM_Win32GetObject *w32_wm_get_object = 0; // wm_win32_set_get_object
global B32 w32_wm_resizing = 0;
// Dialogs asked for, opened by the next wm_get_events.
typedef struct W32_WM_Request W32_WM_Request;
struct W32_WM_Request
{
  W32_WM_Request *next;
  U64 id;
  B32 file; // else a message
  B32 error;
  String16 title;
  String16 text; // or the file's first folder
};
global Arena *w32_wm_request_arena = 0;
global W32_WM_Request *w32_wm_first_request = 0;
global W32_WM_Request *w32_wm_last_request = 0;
global B32 w32_wm_new_window_custom_border = 0;
global Arena *w32_wm_selection_arena = 0;
global String8 w32_wm_selection_text = {0};

////////////////////////////////
//~ rjf: Basic Helpers

internal Rng2F32 w32_wm_rng2f32_from_rect(RECT rect);

////////////////////////////////
//~ rjf: Windows

internal WM_Window       w32_wm_handle_from_window(W32_WM_Window *window);
internal W32_WM_Window * w32_wm_window_from_handle(WM_Window window);
internal W32_WM_Window * w32_wm_window_from_hwnd(HWND hwnd);
internal W32_WM_Window * w32_wm_popup_from_hwnd(HWND hwnd);
internal Rng2F32         w32_wm_client_rect(HWND hwnd);
internal B32             w32_wm_window_is_fullscreen(W32_WM_Window *window);
// What wm_window_facts answers with, from Windows now: every window's and
// popup's, or one's.
internal void            w32_wm_read_facts(void);
internal void            w32_wm_read_window_facts(W32_WM_Window *window);
internal W32_WM_Window * w32_wm_window_alloc(void);
internal void            w32_wm_window_release(W32_WM_Window *window);
internal WM_Event *      w32_wm_push_event(WM_EventKind kind, W32_WM_Window *window);
internal WM_Key          w32_wm_os_key_from_vkey(WPARAM vkey);
internal WPARAM          w32_wm_vkey_from_os_key(WM_Key key);
internal LRESULT         w32_wm_wnd_proc(HWND hwnd, UINT uMsg, WPARAM wParam, LPARAM lParam);

////////////////////////////////
//~ rjf: Monitors

internal BOOL w32_wm_monitor_gather_enum_proc(HMONITOR monitor, HDC hdc, LPRECT rect, LPARAM bundle_ptr);

#endif // WIN32_WINDOW_MANAGER_H
