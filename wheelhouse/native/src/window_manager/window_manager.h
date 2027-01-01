// Copyright (c) Epic Games Tools
// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/)

#ifndef WINDOW_MANAGER_H
#define WINDOW_MANAGER_H

////////////////////////////////
//~ rjf: Graphics System Info

typedef struct WM_SystemInfo WM_SystemInfo;
struct WM_SystemInfo
{
  F32 double_click_time;
  F32 caret_blink_time;
  F32 default_refresh_rate;
  // The system wants scroll bars shown all the time (macOS: "Show scroll
  // bars: Always", or "Automatically" with a mouse attached). Other
  // platforms have no such preference and leave it 0.
  B32 scroll_bars_always_shown;
};

////////////////////////////////
//~ rjf: Window Types

typedef U32 WM_WindowFlags;
enum
{
  WM_WindowFlag_CustomBorder       = (1<<0),
  WM_WindowFlag_UseDefaultPosition = (1<<1),
};

typedef struct WM_Window WM_Window;
struct WM_Window
{
  U64 u64[1];
};

////////////////////////////////
//~ Native Surface Types

// What a render backend needs from a window to present into it: the
// connection and the OS-level window or layer. Render backends read windows
// only through this, never through a window manager's own state.
typedef enum WM_NativeSurfaceKind
{
  WM_NativeSurfaceKind_Null,
  WM_NativeSurfaceKind_X11,
  WM_NativeSurfaceKind_Wayland,
  WM_NativeSurfaceKind_Win32,
  WM_NativeSurfaceKind_Cocoa,
}
WM_NativeSurfaceKind;

typedef struct WM_NativeSurface WM_NativeSurface;
struct WM_NativeSurface
{
  WM_NativeSurfaceKind kind;
  union
  {
    // display is a Display *; window and visual_id are XIDs.
    struct { void *display; U64 window; U64 visual_id; B32 transparent; } x11;
    // display is a wl_display *, surface a wl_surface *.
    struct { void *display; void *surface; B32 popup; } wayland;
    // hwnd is an HWND, hdc its HDC (0 for a popup, which OpenGL never draws).
    struct { void *hwnd; void *hdc; B32 popup; } win32;
    // view is the NSView * drawn into; its window is [view window].
    struct { void *view; B32 popup; } cocoa;
  };
};

////////////////////////////////
//~ rjf: Monitor Types

typedef struct WM_Monitor WM_Monitor;
struct WM_Monitor
{
  U64 u64[1];
};

typedef struct WM_MonitorArray WM_MonitorArray;
struct WM_MonitorArray
{
  WM_Monitor *v;
  U64 count;
};

////////////////////////////////
//~ Window Facts

// What a window manager knows of a window, together. wm_window_facts returns
// them as they were last read: when the window opened, at the end of each
// wm_get_events, before a frame the window manager itself asks for (a live
// resize), and after each call here that changes the window. Between those a
// frame sees one unchanging set. A system that doesn't say leaves the value
// wm_window_facts_nil has, except where noted.
typedef struct WM_WindowFacts WM_WindowFacts;
struct WM_WindowFacts
{
  // The client area, from its own origin, and the window on its screen, frame
  // included. In points on macOS and Wayland, pixels on Windows and X11.
  Rng2F32 client_rect;
  Rng2F32 window_rect;
  // Units of client_rect per layout unit, and pixels per unit of client_rect.
  F32 layout_scale;
  F32 backing_scale;
  WM_Monitor monitor;
  // Its display's rate, or 0. Where the system only has one rate for all
  // displays, that.
  F32 refresh_hz;
  // What the system rounds the window's corners to; 0 where it leaves them
  // square or doesn't say.
  F32 corner_radius;
  // How far the system's own title-bar buttons reach over the client area,
  // and whether we draw such buttons ourselves.
  F32 title_bar_left_padding;
  B32 draw_title_bar_controls;
  B32 focused; // has the keyboard
  // Both can hold at once on macOS.
  B32 fullscreen;
  B32 maximized;
  B32 minimized; // never under Wayland, which doesn't tell a client
  B32 shown;     // has been put on screen and not hidden
  // Some part may be seen: not while the window is covered, or the screen is
  // locked or asleep, where the system says so (docs/design/remote-terminals.md).
  B32 visible;
  B32 live_resize;
};

////////////////////////////////
//~ rjf: Cursor Types

typedef enum WM_Cursor
{
  WM_Cursor_Pointer,
  WM_Cursor_IBar,
  WM_Cursor_LeftRight,
  WM_Cursor_UpDown,
  WM_Cursor_DownRight,
  WM_Cursor_UpRight,
  WM_Cursor_UpDownLeftRight,
  WM_Cursor_HandPoint,
  WM_Cursor_Disabled,
  WM_Cursor_COUNT,
}
WM_Cursor;

////////////////////////////////
//~ rjf: Generated Code

#include "window_manager/generated/window_manager.meta.h"

////////////////////////////////
//~ rjf: Event Types

typedef enum WM_EventKind
{
  WM_EventKind_Null,
  WM_EventKind_Press,
  WM_EventKind_Release,
  WM_EventKind_MouseMove,
  WM_EventKind_Text,
  WM_EventKind_Scroll,
  WM_EventKind_WindowLoseFocus,
  WM_EventKind_WindowClose,
  WM_EventKind_FileDrop,
  WM_EventKind_Wakeup,
  WM_EventKind_MenuCommand,
  WM_EventKind_MenuOpen,
  // A pinch on a trackpad: `delta.x` is how much it grew (0.1 is a tenth
  // bigger), at `pos`. macOS only for now.
  WM_EventKind_Magnify,
  // The modifiers held changed by a key that sends no press of its own
  // (macOS's Command): `modifiers` is what is held now.
  WM_EventKind_ModifiersChange,
  // A finger on a screen: `touch_phase`, `finger` and `pos`. macOS only for
  // now. Cancel ends every finger's touch.
  WM_EventKind_Touch,
  WM_EventKind_PopupDismissed, // the compositor dismissed the owner's popup menu
  WM_EventKind_COUNT
}
WM_EventKind;

typedef enum WM_TouchPhase
{
  WM_TouchPhase_Begin,
  WM_TouchPhase_Move,
  WM_TouchPhase_End,
  WM_TouchPhase_Cancel,
}
WM_TouchPhase;

typedef U32 WM_Modifiers;
enum
{
  WM_Modifier_Ctrl  = (1<<0),
  WM_Modifier_Shift = (1<<1),
  WM_Modifier_Alt   = (1<<2),
  WM_Modifier_Super = (1<<3),
};

#if OS_MAC
# define WM_Modifier_Accel WM_Modifier_Super
#else
# define WM_Modifier_Accel WM_Modifier_Ctrl
#endif

typedef enum WM_MenuItemKind
{
  WM_MenuItemKind_Null,
  WM_MenuItemKind_Command,
  WM_MenuItemKind_Separator,
}
WM_MenuItemKind;

typedef struct WM_MenuItem WM_MenuItem;
struct WM_MenuItem
{
  WM_MenuItemKind kind;
  String8 label;
  String8 command_name;
  WM_Key shortcut_key;
  WM_Modifiers shortcut_modifiers;
  B32 disabled;
};

typedef struct WM_Menu WM_Menu;
struct WM_Menu
{
  String8 label;
  U64 item_count;
  WM_MenuItem *items;
};

typedef struct WM_MenuArray WM_MenuArray;
struct WM_MenuArray
{
  U64 count;
  WM_Menu *menus;
};

typedef struct WM_Event WM_Event;
struct WM_Event
{
  WM_Event *next;
  WM_Event *prev;
  U64 timestamp_us;
  WM_Window window;
  WM_EventKind kind;
  WM_Modifiers modifiers;
  WM_Key key;
  B32 is_repeat;
  B32 right_sided;
  U32 character;
  WM_Key source_key; // physical source of text; Null for composition/synthetic text
  U32 repeat_count;
  String8 string;
  Vec2F32 pos;
  Vec2F32 delta;
  B32 scroll_is_precise;
  WM_TouchPhase touch_phase;
  U64 finger; // names it while it is down
  String8List strings;
};

// Something the system's text input writes in: a text field's text, or a
// terminal's cursor. The system asks and writes whenever it pumps events, not
// only during a frame. Offsets count UTF-16 units; a range whose min is
// max_U64 is none, and an empty text has a count of 0. Rects and points are in
// the window's client coordinates.
typedef struct WM_TextInputState WM_TextInputState;
struct WM_TextInputState
{
  U64 count;
  Rng1U64 selected;
  Rng1U64 marked; // half-typed text
};

typedef struct WM_TextInput WM_TextInput;
struct WM_TextInput
{
  void *user; // names it: another user is another input
  Rng2F32 caret; // as last drawn
  WM_TextInputState (*state)(void *user);
  // The text of what there is of `range`, which `actual` says; good until the
  // input next changes.
  String8 (*text)(void *user, Rng1U64 range, Rng1U64 *actual);
  // The first line of `range`, and how much of it that is.
  Rng2F32 (*rect)(void *user, Rng1U64 range, Rng1U64 *actual);
  U64 (*index_at)(void *user, Vec2F32 pos);
  // Finished text, over `replace`, else over the marked text, else over the
  // selection.
  void (*insert)(void *user, String8 text, Rng1U64 replace);
  // Half-typed text, over the same. `selected`, and the `clause` being
  // converted, are within `text`; empty text ends it.
  void (*mark)(void *user, String8 text, Rng1U64 selected, Rng1U64 clause, Rng1U64 replace);
  // Keeps the marked text as it stands.
  void (*finish)(void *user);
};

typedef struct WM_EventList WM_EventList;
struct WM_EventList
{
  U64 count;
  WM_Event *first;
  WM_Event *last;
  U64 wait_time_us; // blocking native event wait, where measured (currently macOS)
  B32 frame_ready; // presentation wake only; does not dirty other windows
};

// What a frame that isn't ready to build answers: when to call it again.
typedef enum WM_WaitKind
{
  WM_WaitKind_Now,   // with the events there are, without waiting for one
  WM_WaitKind_Event, // when there is an event, a wake or a display's frame
  WM_WaitKind_Time,  // the same, or at until_us if that comes first
  WM_WaitKind_Stop,  // never: the app is done
}
WM_WaitKind;

typedef struct WM_Wait WM_Wait;
struct WM_Wait
{
  WM_WaitKind kind;
  U64 until_us; // on now_time_us's clock
};

////////////////////////////////
//~ rjf: Application-Defined Frame Hook Forward Declaration

// The app's loop, as far as its next built frame: whether it is done.
internal B32 frame(void);
// A frame the window manager needs before its event wait returns, through
// update_live.
internal void frame_live(void);

////////////////////////////////
//~ rjf: Handle Type Helpers

internal WM_Window wm_window_zero(void);
internal B32 wm_window_match(WM_Window a, WM_Window b);
internal B32 wm_monitor_match(WM_Monitor a, WM_Monitor b);
// One fact alone, for code that asks for no other.
internal B32 wm_window_is_focused(WM_Window window);
internal Rng2F32 wm_client_rect_from_window(WM_Window window);
internal F32 wm_layout_scale_from_window(WM_Window window);

////////////////////////////////
//~ rjf: Event Functions (Helpers, Implemented Once)

internal String8 wm_string_from_event_kind(WM_EventKind kind);
// The answer to a wm_request_*. A wake comes with it.
typedef struct WM_RequestResult WM_RequestResult;
struct WM_RequestResult
{
  WM_RequestResult *next;
  U64 id;
  B32 accepted;
  String8 path; // the file picked
};

// Main thread only. The next answer, if there is one.
internal B32 wm_take_request_result(Arena *arena, WM_RequestResult *out);
// For a system's layer: a new request's id, and its answer.
internal U64 wm_request_begin(void);
internal void wm_request_end(U64 id, B32 accepted, String8 path);
// Takes the system's events as an answer asked: the one place that waits.
internal WM_EventList wm_next_events(Arena *arena, WM_Wait wait);
internal void wm_set_wait_deadline(U64 until_us);
internal U64 wm_take_wait_timeout_us(void);
internal void wm_count_wakeup(void);
internal U64 wm_wakeups_sent(void);
internal String8List wm_string_list_from_modifiers(Arena *arena, WM_Modifiers flags);
internal String8 wm_string_from_modifiers_key(Arena *arena, WM_Modifiers modifiers, WM_Key key);
internal U32 wm_codepoint_from_modifiers_and_key(WM_Modifiers flags, WM_Key key);
internal void wm_eat_event(WM_EventList *events, WM_Event *event);
internal B32 wm_key_press(WM_EventList *events, WM_Window window, WM_Modifiers modifiers, WM_Key key);
internal B32 wm_key_release(WM_EventList *events, WM_Window window, WM_Modifiers modifiers, WM_Key key);
internal B32 wm_text(WM_EventList *events, WM_Window window, U32 character);
internal WM_EventList wm_event_list_copy(Arena *arena, WM_EventList *src);
internal void wm_event_list_concat_in_place(WM_EventList *dst, WM_EventList *to_push);
internal WM_Event *wm_event_list_push_new(Arena *arena, WM_EventList *evts, WM_EventKind kind);

////////////////////////////////
//~ rjf: @os_hooks Main Initialization API (Implemented Per-OS)

// Returns 0 if this window manager cannot start here (no display, no
// compositor). Where several are built in, it chooses one: see
// window_manager_inc.c.
internal B32 wm_init(CmdLine *cmdln);

////////////////////////////////
//~ rjf: @os_hooks Graphics System Info (Implemented Per-OS)

internal WM_SystemInfo *wm_get_system_info(void);

////////////////////////////////
//~ rjf: @os_hooks Clipboards (Implemented Per-OS)

// Application effects: destination 0 = standard, 1 = selection; clear is explicit.
// Return false for unsupported destinations or native write failures. No reads.
internal B32     wm_apply_clipboard_write(U32 destination, B32 clear, String8 text);
typedef struct WM_ClipboardIO WM_ClipboardIO;
struct WM_ClipboardIO
{
  void *user;
  void (*write)(void *user, String8 text);
  String8 (*read)(void *user, Arena *arena);
  // Optional: rich writes; without it, write gets their plain text.
  void (*write_rich)(void *user, String8 text, String8 html);
};
global WM_ClipboardIO wm_clipboard_io; // optional OS-boundary override for diagnostics
// html empty: plain text only.
internal void wm_set_clipboard_text_impl(String8 string, String8 html);
internal String8 wm_get_clipboard_text_impl(Arena *arena);
internal void    wm_set_clipboard_text(String8 string);
// Plain text, and HTML for apps that paste rich text.
internal void    wm_set_clipboard_rich_text(String8 text, String8 html);
// Windows' "HTML Format": an HTML fragment in the envelope whose header gives
// its byte offsets.
internal String8 wm_cf_html_from_fragment(Arena *arena, String8 fragment);
internal String8 wm_get_clipboard_text(Arena *arena);
// Selection ("primary") buffer, distinct from the standard clipboard: set on
// text selection, pasted by middle-click. On macOS this is the shared named
// pasteboard `com.mitchellh.ghostty.selection` so selections interoperate with
// Ghostty and cmux.
internal void    wm_set_selection_text(String8 string);
internal String8 wm_get_selection_text(Arena *arena);

////////////////////////////////
//~ rjf: @os_hooks Windows (Implemented Per-OS)

// Hooks that ask the system for something return whether this system can do
// it, here and in the sections below: 0 is "it has no such thing", not "it
// was refused". A caller that has no other way to do it may ignore that.

internal WM_Window      wm_window_open(Rng2F32 rect, WM_WindowFlags flags, String8 title);
internal void           wm_window_close(WM_Window window);
internal void           wm_window_set_title(WM_Window window, String8 title);
// Window managers that take the icon from the window, rather than from a bundle or resource, get these RGBA8 pixels.
internal B32            wm_set_application_icon(Vec2S32 dim, U8 *rgba);
internal void           wm_window_first_paint(WM_Window window);
internal B32            wm_window_focus(WM_Window window);
internal B32            wm_window_set_fullscreen(WM_Window window, B32 fullscreen);
internal B32            wm_window_set_maximized(WM_Window window, B32 maximized);
internal B32            wm_window_set_minimized(WM_Window window, B32 minimized);
internal B32            wm_window_set_monitor(WM_Window window, WM_Monitor monitor);
internal void           wm_window_clear_custom_border_data(WM_Window handle);
internal void           wm_window_push_custom_title_bar(WM_Window handle, F32 thickness);
internal void           wm_window_push_custom_edges(WM_Window handle, F32 thickness);
internal void           wm_window_push_custom_title_bar_client_area(WM_Window handle, Rng2F32 rect);
// Never 0; wm_window_facts_nil for a zero window.
internal WM_WindowFacts *wm_window_facts(WM_Window window);
// For a zero window, the connection alone: kind and display, as a render
// backend needs before the first window opens.
internal WM_NativeSurface wm_native_surface(WM_Window window);
// The frame loop calls this after r_window_end_frame has handed a frame to
// the window: the window manager may now tell the compositor the frame for
// its last configure exists (X11: the _NET_WM_SYNC_REQUEST counter).
internal void           wm_window_presented(WM_Window window);
// Frame admission for render backends whose display opportunities come from
// the surface rather than the swap chain (Wayland's frame callbacks), with
// r_window_frame_ready's and r_window_frame_pending's meanings. Window
// managers without such a signal are always ready and never pending.
internal B32            wm_window_frame_ready(WM_Window window);
internal B32            wm_window_frame_pending(WM_Window window);
// A window's popups: ephemeral, borderless windows that show parts of the
// owner's UI past the owner's edges (menus, tooltips, cards). They never take
// focus; their input arrives as the owner's events, in owner coordinates. An
// owner may have several; each closes with wm_window_close or with its owner.
// Zero where the window manager has no popups.
// Closing a popup or its owner invalidates the popup handle. Unequip the
// renderer before closing the popup and discard the handle after close.
// `layer` orders them and says how they behave (WM_PopupLayer).
typedef enum WM_PopupLayer
{
  WM_PopupLayer_Card,    // above the owner only; stays while the app is inactive
  WM_PopupLayer_Menu,    // above other windows; hides while the app is inactive
  WM_PopupLayer_Tooltip, // above menus
}
WM_PopupLayer;
internal WM_Window      wm_window_popup_open(WM_Window owner, U32 layer);
// How a window manager that places popups itself may move one that would
// not fit (xdg_positioner's constraint adjustments).
typedef enum WM_PopupAdjust
{
  WM_PopupAdjust_SlideX = (1<<0),
  WM_PopupAdjust_SlideY = (1<<1),
  WM_PopupAdjust_FlipX  = (1<<2),
  WM_PopupAdjust_FlipY  = (1<<3),
}
WM_PopupAdjust;
// Shows a popup at `rect`, in its owner's client coordinates, or hides it.
// `anchor` is what it belongs to (the button a menu opened from; empty: the
// rect itself), which flips mirror around. Where wm_window_popup_bounds is
// known the UI has already fitted the rect and it is used as is; elsewhere
// the window manager fits it with `adjust` (WM_PopupAdjust).
internal B32            wm_window_popup_place(WM_Window popup, B32 shown, Rng2F32 rect, Rng2F32 anchor, U32 adjust);
// Where the popup really is, in owner client coordinates. It may differ from
// the rect asked for, and lag it, where the window manager fits popups
// itself; the UI then moves what it shows to match. Empty while unknown.
// Empty until the first configure on an asynchronous backend.
internal Rng2F32        wm_window_popup_rect(WM_Window popup);
// Blurs what lies behind `rect` (owner client coordinates, rounded by
// `radius`), seen through the popup at `opacity`; an empty rect blurs nothing.
// `dark` is what is drawn over it, where the system tints its blur to suit.
internal B32            wm_window_popup_blur(WM_Window popup, Rng2F32 rect, F32 radius, F32 opacity, B32 dark);
// Where the popup takes the pointer: its parts' rects, in the coordinates of
// the rect last placed. Elsewhere (the margin its parts' shadows draw in)
// clicks go to whatever lies below. No rects: the whole popup. A tooltip
// takes no input wherever its rects are. Window managers without input
// regions keep the whole popup.
internal B32            wm_window_popup_input(WM_Window popup, Rng2F32 *rects, U64 count);
// Where a popup may go, in the owner's client coordinates: the usable part of
// the owner's screen, or the owner's client rect without popups. Where the
// window manager won't say where the owner is (Wayland), a rect far past the
// owner: the UI then places popups without fitting them, and the window
// manager fits them with their adjustments (wm_window_popup_place).
internal Rng2F32        wm_window_popup_bounds(WM_Window owner);
// Gives the window's keys to `input`, or with 0 takes them from it. Called
// every frame. An input that loses them is told to finish, so it must still
// be there; one that is going takes itself away first. Window managers with no
// text input of this kind ignore it and type with WM_EventKind_Text.
internal void           wm_window_set_text_input(WM_Window window, WM_TextInput *input);
// Opens the system's own menu at `pos` once events are next pumped, for text
// that was right-clicked. What is chosen comes as WM_EventKind_MenuCommand.
// Window managers without one open nothing.
internal void           wm_window_open_text_menu(WM_Window window, WM_Menu *menu, Vec2F32 pos);

////////////////////////////////
//~ One System's Own Entries

// What only one system has, called under its #if. Everything else outside the
// window managers goes through the hooks; diagnostics that stand in for the
// system's input use the lists in mac_wm_test.h, win32_wm_test.h and
// linux_wm_test.h.
#if OS_LINUX && !WM_STUB
// X11 visuals: popups can only use an ARGB visual that the active renderer
// can present to, and only the renderer knows which.
internal B32 wm_x11_has_argb_visual(U64 visual_id);
internal void wm_x11_set_popup_visual(U64 visual_id);
#endif
#if OS_WINDOWS && !WM_STUB
// WM_GETOBJECT must be answered inside the window procedure, by the
// accessibility layer (docs/accessibility.md): whether it did, with its
// result. Unset, or not answered, DefWindowProc does.
typedef B32 WM_Win32GetObject(HWND hwnd, WPARAM wparam, LPARAM lparam, LRESULT *result);
internal void wm_win32_set_get_object(WM_Win32GetObject *answer);
#endif

////////////////////////////////
//~ rjf: @os_hooks Monitors (Implemented Per-OS)

internal WM_MonitorArray wm_push_monitors_array(Arena *arena);
internal WM_Monitor      wm_primary_monitor(void);
internal String8         wm_name_from_monitor(Arena *arena, WM_Monitor monitor);
internal Vec2F32         wm_dim_from_monitor(WM_Monitor monitor);
internal F32             wm_dpi_from_monitor(WM_Monitor monitor);

////////////////////////////////
//~ rjf: @os_hooks Events (Implemented Per-OS)

internal void           wm_send_wakeup_event(void);
// The renderer's: the display is ready for this window's next frame. Ends a
// wait with an event list's frame_ready, and dirties nothing. During a live
// resize the frame is built inside the call.
internal B32            wm_send_frame_ready_event(WM_Window window);
internal WM_EventList   wm_get_events(Arena *arena, B32 wait);
internal WM_Modifiers   wm_get_modifiers(void);
internal B32            wm_key_is_down(WM_Key key);
internal Vec2F32        wm_mouse_from_window(WM_Window window);

////////////////////////////////
//~ Application menu policy (shared, also exercised without AppKit)

internal U32 wm_menu_codepoint_from_key(WM_Key key);
internal U64 wm_menu_hash(WM_MenuArray menus, B32 native);
internal B32 wm_key_event_is_shell_owned(B32 native_menu_tracking);
internal B32 wm_events_cancel_key_recording(WM_EventList *events);

//~ @os_hooks Application Menu (Implemented Per-OS)

internal B32            wm_set_main_menu(WM_MenuArray menu_array);
internal B32            wm_application_menu_bar_is_native(void);
internal B32            wm_set_preferred_window_decorations(B32 enabled);
internal B32            wm_set_preferred_native_menu_bar(B32 enabled);

////////////////////////////////
//~ rjf: @os_hooks Cursors (Implemented Per-OS)

internal void           wm_set_cursor(WM_Cursor cursor);

////////////////////////////////
//~ rjf: @os_hooks Native User-Facing Graphical Messages (Implemented Per-OS)

// Holds up the program until it is read: only for one about to end.
internal void           wm_graphical_message(B32 error, String8 title, String8 message);
// Ask the person through the system's own dialog, over `window`, which takes
// no input until they answer. Each returns at once, with an id for the answer
// (wm_take_request_result), or 0 where the system can't ask.
internal U64            wm_request_message(WM_Window window, B32 error, String8 title, String8 message);
internal U64            wm_request_file(WM_Window window, String8 initial_path);

////////////////////////////////
//~ rjf: @os_hooks Shell Operations

internal B32            wm_show_in_filesystem_ui(String8 path);
internal B32            wm_open_in_browser(String8 url);
// Exit's teardown is done: agrees to a quit the system asked for (logout,
// shutdown, Quit from the Dock), which waits for this answer.
internal B32            wm_quit_finished(void);
// The system asks for less motion (macOS Reduce Motion, Windows client
// area animations off); animations that move things should cut instead.
internal B32            wm_reduce_motion(void);
// The system asks for less transparency (macOS Reduce Transparency, Windows
// transparency effects off), or for more contrast (macOS Increase Contrast,
// Windows high contrast); glass is capped for them (shell_glass.h).
internal B32            wm_reduce_transparency(void);
internal B32            wm_increase_contrast(void);
// The machine runs on its battery: what moves only to be looked at holds still.
// From the first call on, a change wakes the event loop.
internal B32            wm_on_battery(void);

#endif // WINDOW_MANAGER_H
