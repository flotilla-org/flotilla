// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#ifndef MAC_WINDOW_MANAGER_H
#define MAC_WINDOW_MANAGER_H

#pragma push_macro("internal")
#pragma push_macro("global")
#pragma push_macro("FileInfo")
#undef internal
#undef global
#define FileInfo MACOS_SDK_FileInfo
#import <Foundation/NSArray.h>
#import <Foundation/NSDate.h>
#import <Foundation/NSString.h>
#import <Foundation/NSRunLoop.h>
#import <Foundation/NSURL.h>
#import <AppKit/NSAccessibility.h>
#import <AppKit/NSAlert.h>
#import <AppKit/NSApplication.h>
#import <AppKit/NSColor.h>
#import <AppKit/NSCursor.h>
#import <AppKit/NSDragging.h>
#import <AppKit/NSEvent.h>
#import <AppKit/NSGestureRecognizer.h>
#import <AppKit/NSTouch.h>
#import <AppKit/NSScroller.h>
#import <AppKit/NSMenu.h>
#import <AppKit/NSMenuItem.h>
#import <AppKit/NSOpenPanel.h>
#import <AppKit/NSPanel.h>
#import <AppKit/NSPasteboard.h>
#import <AppKit/NSScreen.h>
#import <AppKit/NSView.h>
#import <AppKit/NSVisualEffectView.h>
#import <AppKit/NSImage.h>
#import <AppKit/NSBezierPath.h>
#import <AppKit/NSWindow.h>
#import <AppKit/NSWorkspace.h>
#import <QuartzCore/CADisplayLink.h>
#import <objc/message.h>
#undef FileInfo
#pragma pop_macro("FileInfo")
#pragma pop_macro("global")
#pragma pop_macro("internal")
#if defined(nil)
# undef nil
#endif

typedef struct MAC_WM_Window MAC_WM_Window;

typedef enum MAC_WM_ChromeMode
{
  MAC_WM_ChromeMode_Integrated,
  MAC_WM_ChromeMode_Custom,
}
MAC_WM_ChromeMode;

typedef enum MAC_WM_MenuMode
{
  MAC_WM_MenuMode_PerWindow,
  MAC_WM_MenuMode_Native,
}
MAC_WM_MenuMode;

typedef struct MAC_WM_MenuCommandNode MAC_WM_MenuCommandNode;
struct MAC_WM_MenuCommandNode
{
  MAC_WM_MenuCommandNode *next;
  WM_Window window;
  String8 command_name;
  Vec2F32 pos;
};

typedef struct MAC_WM_FileDropNode MAC_WM_FileDropNode;
struct MAC_WM_FileDropNode
{
  MAC_WM_FileDropNode *next;
  WM_Window window;
  Vec2F32 pos;
  String8List paths;
};

typedef struct MAC_WM_TouchNode MAC_WM_TouchNode;
struct MAC_WM_TouchNode
{
  MAC_WM_TouchNode *next;
  WM_Window window;
  WM_TouchPhase phase;
  U64 finger;
  Vec2F32 pos;
  U64 timestamp_us;
};

// A window's fingers (mac_touch.c).
typedef struct MAC_WM_Finger MAC_WM_Finger;
struct MAC_WM_Finger
{
  id identity; // AppKit's, only while it is down
  U64 id;
};

@interface MAC_WM_TouchRecognizer : NSGestureRecognizer<NSGestureRecognizerDelegate>
{
  MAC_WM_Finger fingers[10];
  U64 dragging_window; // the finger that moves the window, or 0
  NSPoint drag_offset;
}
@end

@interface MAC_WM_WindowDelegate : NSObject<NSWindowDelegate>
{
@public
  MAC_WM_Window *window;
  CADisplayLink *live_resize_display_link;
  B32 live_resize_update_in_progress;
}
- (void)macLiveResizeStopDisplayLink;
@end

// Wheelhouse's own window class: it asks its content view which
// accessibility element has focus, as keyboard focus stays on the window.
@interface MAC_WM_NSWindow : NSWindow
@end

@interface MAC_WM_ContentView : NSView<NSDraggingDestination>
{
@public
  MAC_WM_Window *window;
}
@end

@interface MAC_WM_MenuTarget : NSObject<NSMenuDelegate, NSApplicationDelegate>
- (void)menuItemSelected:(id)sender;
- (void)finishMenuTracking;
- (void)handleQuitEvent:(NSAppleEventDescriptor *)event withReplyEvent:(NSAppleEventDescriptor *)reply;
@end

#define MAC_WM_TITLE_BAR_CLIENT_AREA_CAP 128
#define MAC_WM_POPUP_INPUT_CAP 16

struct MAC_WM_Window
{
  MAC_WM_Window *next;
  MAC_WM_Window *prev;
  NSWindow *ns_window;
  MAC_WM_WindowDelegate *delegate;
  MAC_WM_ChromeMode chrome_mode;
  B32 custom_border;
  F32 custom_border_title_thickness;
  F32 custom_border_edge_thickness;
  U64 title_bar_client_area_count;
  Rng2F32 title_bar_client_areas[MAC_WM_TITLE_BAR_CLIENT_AREA_CAP];
  B32 close_requested;
  B32 lose_focus_requested;
  // Popups (wm_window_popup_open) are not in the window list: their events
  // and lookups resolve to their owner.
  MAC_WM_Window *first_popup;
  MAC_WM_Window *next_popup;
  MAC_WM_Window *owner;
  U32 popup_layer;
  // A popup's content view holds a system blur view (shown under blurred
  // parts) and, over it, the view it draws into.
  NSVisualEffectView *popup_blur;
  MAC_WM_ContentView *popup_view;
  Rng2F32 popup_rect, popup_blur_rect;
  F32 popup_blur_radius;
  // wm_window_popup_input's rects, in owner client coordinates. Past the
  // cap the last one grows to hold the rest.
  Rng2F32 popup_input[MAC_WM_POPUP_INPUT_CAP];
  U64 popup_input_count;
};

typedef struct MAC_WM_State MAC_WM_State;
struct MAC_WM_State
{
  Arena *arena;
  WM_SystemInfo gfx_info;
  MAC_WM_Window *first_window;
  MAC_WM_Window *last_window;
  MAC_WM_Window *free_window;
  MAC_WM_Window *focused_window;
  MAC_WM_ChromeMode chrome_mode;
  MAC_WM_MenuMode menu_mode;
  MAC_WM_MenuTarget *menu_target;
  B32 menu_opened;
  B32 menu_tracking;
  MAC_WM_Window *menu_invoking_window;
  B32 menu_key_held[WM_Key_COUNT];
  NSMenu *pending_main_menu;
  MAC_WM_MenuCommandNode *first_pending_menu_command;
  MAC_WM_MenuCommandNode *last_pending_menu_command;
  MAC_WM_MenuCommandNode *free_menu_command_node;
  Arena *file_drop_arena;
  MAC_WM_FileDropNode *first_pending_file_drop;
  MAC_WM_FileDropNode *last_pending_file_drop;
  MAC_WM_FileDropNode *free_file_drop_node;
  MAC_WM_TouchNode *first_pending_touch;
  MAC_WM_TouchNode *last_pending_touch;
  MAC_WM_TouchNode *free_touch_node;
  U64 touch_count;
  B32 pumping; // in wm_get_events
  B32 key_is_down[WM_Key_COUNT];
  B32 suppress_reentrant_frame; // set during toggleFullScreen: - its synchronous notifications must not re-enter the frame hook
  NSAppleEventManagerSuspensionID quit_suspension; // the quit Apple Event, answered once teardown is done
  B32 popup_pointer_monitored;
};

global MAC_WM_State *mac_wm_state = 0;

internal WM_Window mac_wm_handle_from_window(MAC_WM_Window *window);
internal MAC_WM_Window *mac_wm_window_from_handle(WM_Window handle);
internal MAC_WM_Window *mac_wm_window_from_ns_window(NSWindow *ns_window);
internal B32 mac_wm_window_is_live(MAC_WM_Window *window);
internal B32 mac_wm_window_in_live_resize(WM_Window handle);
internal F32 mac_wm_window_corner_radius(WM_Window handle);
internal void mac_wm_set_focused_window(MAC_WM_Window *window);
internal MAC_WM_Window *mac_wm_menu_command_target_window(void);
internal B32 mac_wm_event_type_should_activate_window(NSEventType type);
internal void mac_wm_activate_window(MAC_WM_Window *window);
internal MAC_WM_Window *mac_wm_window_to_focus_after_close(MAC_WM_Window *window);
internal Vec2F32 mac_wm_close_menu_pos_from_window(MAC_WM_Window *window);
internal void mac_wm_push_menu_command_for_window_at_pos(MAC_WM_Window *window, String8 command_name, Vec2F32 pos);
internal void mac_wm_push_menu_command_for_window(MAC_WM_Window *window, String8 command_name);
// Exit's teardown is done: agrees to a quit the system asked for (logout,
// shutdown, Quit from the Dock), which waits for this answer.
internal void mac_wm_quit_finished(void);
internal B32 mac_wm_pasteboard_has_file_paths(NSPasteboard *pasteboard);
internal void mac_wm_add_touch_recognizer(NSWindow *ns_window);
internal void mac_wm_take_touches(Arena *arena, WM_EventList *events);
internal void mac_wm_push_file_drop(MAC_WM_Window *window, Vec2F32 pos, NSPasteboard *pasteboard);
internal MAC_WM_ChromeMode mac_wm_chrome_mode_from_window_decorations(B32 enabled);
internal MAC_WM_MenuMode mac_wm_menu_mode_from_native_menu_bar(B32 enabled);
internal B32 mac_wm_chrome_mode_has_native_controls(MAC_WM_ChromeMode mode);
internal void mac_wm_apply_chrome_mode_to_window(MAC_WM_Window *window, MAC_WM_ChromeMode mode);
internal void mac_wm_apply_menu_mode(MAC_WM_MenuMode mode);
internal void mac_wm_push_menu_command(String8 command_name);
internal B32 mac_wm_window_pos_is_native_title_bar_control_area(MAC_WM_Window *window, Vec2F32 pos);
internal B32 mac_wm_window_pos_is_title_bar_client_area(MAC_WM_Window *window, Vec2F32 pos);
internal Rng2F32 mac_wm_rect_from_ns_rect(NSRect rect);
internal Vec2F32 mac_wm_client_pos_from_ns_point(MAC_WM_Window *window, NSPoint point);
internal Vec2F32 mac_wm_client_pos_from_event(MAC_WM_Window *window, NSEvent *event);
internal NSView *mac_wm_render_view(MAC_WM_Window *window);
internal void *mac_wm_content_view(WM_Window handle);
// Whether a popup takes the pointer at a point on the screen (AppKit's
// coordinates); where it doesn't, it ignores mouse events.
internal B32 mac_wm_popup_takes_pointer_at(MAC_WM_Window *popup, NSPoint screen_point);
internal void mac_wm_popup_follow_pointer(MAC_WM_Window *popup, NSPoint screen_point);
internal NSString *mac_wm_ns_string_from_string8(Arena *arena, String8 string);
internal WM_Modifiers mac_wm_modifiers_from_ns_flags(NSEventModifierFlags flags);
internal WM_Key mac_wm_key_from_key_code(unsigned short key_code, B32 *right_sided_out);
internal B32 mac_wm_event_type_should_send_to_nsapp_after_translation(NSEventType type);
internal void mac_wm_push_text_events_from_ns_string(Arena *arena, WM_EventList *events, MAC_WM_Window *window, NSString *string);
internal WM_Event *mac_wm_push_event(Arena *arena, WM_EventList *events, WM_EventKind kind, MAC_WM_Window *window);

#endif // MAC_WINDOW_MANAGER_H
