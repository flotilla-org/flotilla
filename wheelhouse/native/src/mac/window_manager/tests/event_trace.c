// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Prints the events this run's window manager gives for made-up AppKit input,
// step by step. tools/compare-mac-window-managers.py compares the two layers'.
#define BUILD_CONSOLE_INTERFACE 1
#include "base/base_inc.h"
#include "window_manager/window_manager_inc.h"
#include "base/base_inc.c"
#include "window_manager/window_manager_inc.c"

global WM_Window trace_windows[2];
global NSMutableString *trace_text;
global NSRange trace_marked;

// Which window has the keyboard, in the system's place: the trace never takes it.
global NSWindow *trace_key_window;
internal BOOL trace_is_key(NSWindow *self, SEL _cmd) { return self == trace_key_window; }
internal NSWindow *trace_get_key(NSApplication *self, SEL _cmd) { return trace_key_window; }

internal void
trace_focus(U64 index)
{
  NSWindow *old = trace_key_window;
  trace_key_window = mac_wm_test_ns_window(trace_windows[index]);
  if(old != 0) { [[old delegate] windowDidResignKey:[NSNotification notificationWithName:NSWindowDidResignKeyNotification object:old]]; }
  mac_wm_test_focus(trace_windows[index]);
}

// An event of the trace's own marks the end of what came before it. The window
// managers are told there is nothing more when it is reached.
#define trace_end_subtype 0x7472
global B32 trace_ended;
global U64 trace_events_taken;
global U64 trace_events_left = UINT64_MAX;
global NSEvent *(*trace_ns_next_event)(NSApplication *, SEL, NSEventMask, NSDate *, NSRunLoopMode, BOOL);

internal NSEvent *
trace_next_event(NSApplication *self, SEL _cmd, NSEventMask mask, NSDate *limit, NSRunLoopMode mode, BOOL dequeue)
{
  if(trace_events_left == 0) { return 0; }
  NSEvent *event = trace_ns_next_event(self, _cmd, mask, limit, mode, dequeue);
  trace_events_left -= 1;
  if([event type] != NSEventTypeApplicationDefined || [event subtype] != trace_end_subtype)
  {
    trace_events_taken += event != 0;
    return event;
  }
  trace_ended = 1;
  return 0;
}

// All there is up to now.
internal WM_EventList
trace_take(Arena *arena)
{
  // A wake is a run loop source, which posts its event when it runs.
  while(CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0, 1) == kCFRunLoopRunHandledSource) {}
  [NSApp postEvent:[NSEvent otherEventWithType:NSEventTypeApplicationDefined location:NSZeroPoint modifierFlags:0 timestamp:0
    windowNumber:0 context:0 subtype:trace_end_subtype data1:0 data2:0] atStart:NO];
  trace_ended = 0;
  WM_EventList result = {0};
  while(!trace_ended)
  {
    WM_EventList events = wm_get_events(arena, 0);
    if(events.count == 0) { continue; }
    if(result.last != 0) { result.last->next = events.first; events.first->prev = result.last; result.last = events.last; result.count += events.count; }
    else { result = events; }
  }
  return result;
}

internal WM_TextInputState
trace_state(void *user)
{
  U64 at = [trace_text length];
  Rng1U64 marked = trace_marked.location == NSNotFound ? r1u64(max_U64, max_U64) : r1u64(trace_marked.location, NSMaxRange(trace_marked));
  return (WM_TextInputState){at, r1u64(at, at), marked};
}

internal String8 trace_get(void *user, Rng1U64 range, Rng1U64 *actual) { *actual = r1u64(0, 0); return str8_zero(); }
internal Rng2F32 trace_rect(void *user, Rng1U64 range, Rng1U64 *actual) { *actual = range; return r2f32p(20, 30, 30, 50); }
internal U64 trace_index(void *user, Vec2F32 pos) { return 0; }

internal void
trace_write(String8 text, B32 marked)
{
  if(trace_marked.location != NSNotFound) { [trace_text deleteCharactersInRange:trace_marked]; }
  NSString *string = [[[NSString alloc] initWithBytes:text.str length:text.size encoding:NSUTF8StringEncoding] autorelease];
  trace_marked = marked ? NSMakeRange([trace_text length], [string length]) : NSMakeRange(NSNotFound, 0);
  [trace_text appendString:string];
}

internal void trace_insert(void *user, String8 text, Rng1U64 over) { trace_write(text, 0); }
internal void trace_mark(void *user, String8 text, Rng1U64 selected, Rng1U64 clause, Rng1U64 over) { trace_write(text, 1); }
internal void trace_finish(void *user) { trace_marked = NSMakeRange(NSNotFound, 0); }

internal void
trace_step(char *name)
{
  Temp scratch = scratch_begin(0, 0);
  printf("- %s\n", name);
  // What is taken can ask for more, and keys wait for an earlier one's frame.
  for(U64 taken = max_U64; taken != trace_events_taken;)
  {
    taken = trace_events_taken;
    WM_EventList events = trace_take(scratch.arena);
    for(WM_Event *e = events.first; e != 0; e = e->next)
    {
      char window = wm_window_match(e->window, wm_window_zero()) ? '-' : wm_window_match(e->window, trace_windows[0]) ? 'A' : 'B';
      String8 kind = wm_string_from_event_kind(e->kind);
      printf("  %.*s %c key=%.*s mods=%x repeat=%d/%u right=%d char=%x source=%.*s pos=%.0f,%.0f delta=%.0f,%.0f precise=%d", str8_varg(kind),
             window, str8_varg(wm_key_display_name_table[e->key]), e->modifiers, e->is_repeat, e->repeat_count, e->right_sided, e->character,
             str8_varg(wm_key_display_name_table[e->source_key]), e->pos.x, e->pos.y, e->delta.x, e->delta.y, e->scroll_is_precise);
      printf(" string=%.*s", str8_varg(e->string));
      for(String8Node *n = e->strings.first; n != 0; n = n->next) { printf(" file=%.*s", str8_varg(n->string)); }
      printf("\n");
    }
  }
  printf("  down:");
  for(WM_Key key = 1; key < WM_Key_COUNT; key += 1) { if(wm_key_is_down(key)) { printf(" %.*s", str8_varg(wm_key_display_name_table[key])); } }
  printf("\n");
  scratch_end(scratch);
}

internal void
trace_facts(char *name, WM_Window window)
{
  WM_WindowFacts *f = wm_window_facts(window);
  printf("  facts %s client=%.1f,%.1f,%.1f,%.1f window=%.1f,%.1f,%.1f,%.1f scale=%.2f/%.2f monitor=%d hz=%.0f radius=%.1f padding=%.1f controls=%d "
         "focused=%d minimized=%d maximized=%d fullscreen=%d shown=%d resize=%d\n", name, f->client_rect.x0, f->client_rect.y0, f->client_rect.x1, f->client_rect.y1,
         f->window_rect.x0, f->window_rect.y0, f->window_rect.x1, f->window_rect.y1, f->layout_scale, f->backing_scale, f->monitor.u64[0] != 0, f->refresh_hz,
         f->corner_radius, f->title_bar_left_padding, f->draw_title_bar_controls, f->focused, f->minimized, f->maximized, f->fullscreen, f->shown, f->live_resize);
}

internal void
trace_system(Arena *arena)
{
  WM_MonitorArray monitors = wm_push_monitors_array(arena);
  for(U64 i = 0; i < monitors.count; i += 1)
  {
    Vec2F32 dim = wm_dim_from_monitor(monitors.v[i]);
    printf("  monitor %.*s %.0fx%.0f dpi=%.0f\n", str8_varg(wm_name_from_monitor(arena, monitors.v[i])), dim.x, dim.y, wm_dpi_from_monitor(monitors.v[i]));
  }
  WM_SystemInfo *info = wm_get_system_info();
  printf("  system hz=%.0f blink=%.2f scroll_bars=%d motion=%d transparency=%d contrast=%d\n", info->default_refresh_rate, info->caret_blink_time,
         info->scroll_bars_always_shown, wm_reduce_motion(), wm_reduce_transparency(), wm_increase_contrast());
  wm_set_clipboard_text(str8_lit("copied \xce\xbb"));
  wm_set_selection_text(str8_lit("selected"));
  printf("  clipboard %.*s, selection %.*s\n", str8_varg(wm_get_clipboard_text(arena)), str8_varg(wm_get_selection_text(arena)));
  B32 bad = wm_apply_clipboard_write(0, 0, str8_lit("\xff")), nowhere = wm_apply_clipboard_write(2, 0, str8_lit("x")), clear = wm_apply_clipboard_write(0, 1, str8_zero());
  printf("  writes bad=%d nowhere=%d clear=%d, then clipboard \"%.*s\"\n", bad, nowhere, clear, str8_varg(wm_get_clipboard_text(arena)));
}

// The move it posts is the only event there is: the Mac's own mouse counts too,
// and someone may be moving it.
internal B32
trace_popup_takes(WM_Window popup, F64 x, F64 y)
{
  trace_events_left = 1;
  B32 result = !!mac_wm_test_popup_pointer(popup, NSMakePoint(x, y));
  trace_events_left = UINT64_MAX;
  return result;
}

internal void
trace_popup(void)
{
  WM_Window popup = wm_window_popup_open(trace_windows[0], WM_PopupLayer_Menu);
  Rng2F32 rect = r2f32p(500, 100, 800, 300), input = r2f32p(520, 120, 780, 280);
  B32 placed = wm_window_popup_place(popup, 1, rect, rect, 0);
  wm_window_popup_input(popup, &input, 1);
  trace_facts("popup", popup);
  NSRect at = [mac_wm_test_ns_window(popup) frame], owner = [mac_wm_test_ns_window(trace_windows[0]) frame];
  printf("  popup placed=%d at %.0f,%.0f %.0fx%.0f of its owner, takes the pointer inside %d and on its edge %d\n", placed,
         at.origin.x - owner.origin.x, at.origin.y - owner.origin.y, at.size.width, at.size.height,
         trace_popup_takes(popup, NSMidX(at), NSMidY(at)), trace_popup_takes(popup, at.origin.x + 5, NSMidY(at)));
  wm_window_popup_place(popup, 0, rect, rect, 0);
  trace_facts("popup hidden", popup);
  wm_window_close(popup);
}

internal void
trace_key(U64 window, NSEventType type, NSString *characters, U16 code, NSEventModifierFlags flags, B32 repeat)
{
  [NSApp postEvent:[NSEvent keyEventWithType:type location:NSZeroPoint modifierFlags:flags timestamp:[[NSProcessInfo processInfo] systemUptime]
    windowNumber:[mac_wm_test_ns_window(trace_windows[window]) windowNumber] context:0 characters:characters charactersIgnoringModifiers:characters
    isARepeat:repeat keyCode:code] atStart:NO];
}

internal void
trace_mouse(U64 window, NSEventType type, F64 x, F64 y, NSEventModifierFlags flags)
{
  NSWindow *ns_window = mac_wm_test_ns_window(trace_windows[window]);
  [NSApp postEvent:[NSEvent mouseEventWithType:type location:NSMakePoint(x, [[ns_window contentView] bounds].size.height - y) modifierFlags:flags
    timestamp:[[NSProcessInfo processInfo] systemUptime] windowNumber:[ns_window windowNumber] context:0 eventNumber:0 clickCount:1 pressure:1] atStart:NO];
}

internal void
trace_scroll(S32 y, B32 precise)
{
  CGEventRef cg = CGEventCreateScrollWheelEvent(0, precise ? kCGScrollEventUnitPixel : kCGScrollEventUnitLine, 2, y, 0);
  CGEventSetFlags(cg, 0); // not the keyboard's own Shift
  CGEventSetIntegerValueField(cg, mac_wm_test_window_field, [mac_wm_test_ns_window(trace_windows[0]) windowNumber]);
  [NSApp postEvent:[NSEvent eventWithCGEvent:cg] atStart:NO];
  CFRelease(cg);
}

internal void
entry_point(CmdLine *cmdline)
{
  @autoreleasepool
  {
    method_setImplementation(class_getInstanceMethod([NSWindow class], @selector(isKeyWindow)), (IMP)trace_is_key);
    method_setImplementation(class_getInstanceMethod([NSApplication class], @selector(keyWindow)), (IMP)trace_get_key);
    trace_ns_next_event = (void *)method_setImplementation(class_getInstanceMethod([NSApplication class], @selector(nextEventMatchingMask:untilDate:inMode:dequeue:)), (IMP)trace_next_event);
    trace_windows[0] = wm_window_open(r2f32p(200, 200, 840, 600), WM_WindowFlag_CustomBorder, str8_lit("Trace A"));
    trace_windows[1] = wm_window_open(r2f32p(260, 160, 900, 560), WM_WindowFlag_CustomBorder, str8_lit("Trace B"));
    for EachElement(i, trace_windows)
    {
      wm_window_clear_custom_border_data(trace_windows[i]);
      wm_window_push_custom_title_bar(trace_windows[i], 30);
      wm_window_push_custom_title_bar_client_area(trace_windows[i], r2f32p(300, 0, 400, 30));
    }
    for EachElement(i, trace_windows) { wm_window_first_paint(trace_windows[i]); }
    NSWindow *a = mac_wm_test_ns_window(trace_windows[0]);
    Temp scratch = scratch_begin(0, 0);
    trace_take(scratch.arena);
    scratch_end(scratch);
    WM_Window framed = wm_window_open(r2f32p(300, 300, 700, 600), 0, str8_lit("Framed"));
    trace_facts("framed", framed);
    wm_window_close(framed);
    trace_facts("A", trace_windows[0]);
    trace_facts("closed", framed);
    trace_focus(0);
    trace_step("A has the keyboard");
    scratch = scratch_begin(0, 0);
    trace_system(scratch.arena);
    trace_popup();
    trace_take(scratch.arena);
    scratch_end(scratch);
    trace_focus(1);
    trace_step("then B");
    trace_focus(0);
    trace_step("then A again");

    // Every key the Mac has a number for.
    for(U16 code = 0; code < 128; code += 1)
    {
      if(53 < code && code < 64) { continue; } // the modifiers' own
      trace_key(0, NSEventTypeKeyDown, @"x", code, 0, 0);
      trace_key(0, NSEventTypeKeyUp, @"x", code, 0, 0);
    }
    trace_step("every key");
    trace_key(0, NSEventTypeFlagsChanged, @"", 56, NSEventModifierFlagShift, 0);
    trace_key(0, NSEventTypeKeyDown, @"A", 0, NSEventModifierFlagShift, 0);
    trace_key(0, NSEventTypeKeyDown, @"A", 0, NSEventModifierFlagShift, 1);
    trace_key(0, NSEventTypeFlagsChanged, @"", 60, NSEventModifierFlagShift, 0);
    trace_step("Shift, a held A, then the other Shift");
    trace_key(0, NSEventTypeFlagsChanged, @"", 56, NSEventModifierFlagShift, 0);
    trace_key(0, NSEventTypeKeyUp, @"A", 0, NSEventModifierFlagShift, 0);
    trace_key(0, NSEventTypeFlagsChanged, @"", 60, 0, 0);
    trace_step("let go");
    trace_key(0, NSEventTypeFlagsChanged, @"", 62, NSEventModifierFlagControl, 0);
    trace_key(0, NSEventTypeFlagsChanged, @"", 58, NSEventModifierFlagControl|NSEventModifierFlagOption, 0);
    trace_key(0, NSEventTypeFlagsChanged, @"", 62, NSEventModifierFlagOption, 0);
    trace_key(0, NSEventTypeFlagsChanged, @"", 58, 0, 0);
    trace_step("right Control and Option");
    trace_key(0, NSEventTypeFlagsChanged, @"", 55, NSEventModifierFlagCommand, 0);
    trace_key(0, NSEventTypeKeyDown, @"p", 35, NSEventModifierFlagCommand, 0);
    trace_key(0, NSEventTypeKeyUp, @"p", 35, NSEventModifierFlagCommand, 0);
    trace_key(0, NSEventTypeFlagsChanged, @"", 55, 0, 0);
    trace_step("Command-P");
    trace_key(1, NSEventTypeKeyDown, @"e\u0301\U0001F600", 14, 0, 0);
    trace_key(1, NSEventTypeKeyUp, @"e", 14, 0, 0);
    trace_step("several characters from one key, in B");

    trace_mouse(0, NSEventTypeMouseMoved, 100, 100, 0);
    trace_mouse(0, NSEventTypeLeftMouseDown, 100, 100, NSEventModifierFlagShift);
    trace_mouse(0, NSEventTypeLeftMouseDragged, 150, 120, 0);
    trace_mouse(0, NSEventTypeLeftMouseDragged, 160, 500, 0);
    trace_mouse(0, NSEventTypeLeftMouseUp, 160, 500, 0);
    trace_mouse(0, NSEventTypeRightMouseDown, 90, 90, 0);
    trace_mouse(0, NSEventTypeRightMouseUp, 90, 90, 0);
    trace_mouse(0, NSEventTypeOtherMouseDown, 91, 91, 0);
    trace_mouse(0, NSEventTypeOtherMouseUp, 91, 91, 0);
    trace_step("moves, a drag out of the window, right and middle buttons");
    trace_mouse(0, NSEventTypeLeftMouseDown, 350, 10, 0);
    trace_mouse(0, NSEventTypeLeftMouseUp, 350, 10, 0);
    trace_step("a button in the title bar");
    trace_mouse(0, NSEventTypeLeftMouseDown, 200, 10, 0);
    trace_mouse(0, NSEventTypeLeftMouseUp, 200, 10, 0);
    trace_step("the bare title bar");
    trace_mouse(0, NSEventTypeLeftMouseDown, 100, 100, 0);
    trace_mouse(1, NSEventTypeLeftMouseUp, 100, 100, 0);
    trace_step("pressed in A, let go in B");
    trace_scroll(3, 0);
    trace_scroll(-40, 1);
    trace_step("scrolls");

    wm_send_wakeup_event();
    trace_step("a wake");
    trace_key(0, NSEventTypeKeyDown, @"a", 0, 0, 0);
    trace_key(0, NSEventTypeKeyUp, @"a", 0, 0, 0);
    wm_send_wakeup_event();
    trace_step("a key, then a wake");
    mac_wm_test_set_content_size(trace_windows[0], 660, 420);
    trace_step("resized");
    trace_facts("A", trace_windows[0]);
    NSNotificationCenter *workspace = [[NSWorkspace sharedWorkspace] notificationCenter];
    [workspace postNotificationName:NSWorkspaceScreensDidSleepNotification object:0];
    trace_step("the screens sleep");
    printf("  visible=%d\n", wm_window_facts(trace_windows[0])->visible);
    [workspace postNotificationName:NSWorkspaceScreensDidWakeNotification object:0];
    trace_step("and wake");
    [[a delegate] windowShouldClose:a];
    trace_step("A's close button, with two windows");
    [[NSApp delegate] applicationShouldTerminate:NSApp];
    trace_step("asked to quit");

    WM_MenuItem items[] =
    {
      {WM_MenuItemKind_Command, str8_lit("Palette"), str8_lit("open_palette"), WM_Key_P, WM_Modifier_Super|WM_Modifier_Shift},
      {WM_MenuItemKind_Separator},
      {WM_MenuItemKind_Command, str8_lit("Exit"), str8_lit("exit"), WM_Key_Q, WM_Modifier_Super},
    };
    WM_Menu menu = {str8_lit("File"), ArrayCount(items), items};
    wm_set_preferred_native_menu_bar(1);
    wm_set_main_menu((WM_MenuArray){1, &menu});
    NSMenu *file = [[[NSApp mainMenu] itemAtIndex:1] submenu];
    for(NSMenuItem *top in [[NSApp mainMenu] itemArray])
    {
      for(NSMenuItem *item in [[top submenu] itemArray])
      {
        printf("  menu %s / %s key=%x mods=%lx enabled=%d separator=%d\n", [[[top submenu] title] UTF8String], [[item title] UTF8String],
               [[item keyEquivalent] length] ? [[item keyEquivalent] characterAtIndex:0] : 0, [[item keyEquivalent] length] ? (unsigned long)[item keyEquivalentModifierMask] : 0,
               [item isEnabled], [item isSeparatorItem]);
      }
    }
    trace_mouse(0, NSEventTypeLeftMouseDown, 100, 100, 0);
    trace_step("a press");
    [[NSNotificationCenter defaultCenter] postNotificationName:NSMenuDidBeginTrackingNotification object:[NSApp mainMenu]];
    mac_wm_test_menu_will_open(file);
    [file performActionForItemAtIndex:0];
    [[NSNotificationCenter defaultCenter] postNotificationName:NSMenuDidEndTrackingNotification object:[NSApp mainMenu]];
    trace_step("a menu's command, over a held press");
    trace_mouse(0, NSEventTypeLeftMouseUp, 100, 100, 0);
    trace_step("which ends");
    // After the last of the mouse: what is posted goes by the window server's
    // idea of where the window is, which follows a little later.
    [a setFrameOrigin:NSMakePoint([a frame].origin.x + 10, [a frame].origin.y)];
    trace_step("moved");
    trace_facts("A", trace_windows[0]);

    trace_text = [NSMutableString new];
    trace_marked = NSMakeRange(NSNotFound, 0);
    WM_TextInput input = {trace_text, r2f32p(20, 30, 21, 50), trace_state, trace_get, trace_rect, trace_index, trace_insert, trace_mark, trace_finish};
    wm_window_set_text_input(trace_windows[0], &input);
    trace_key(0, NSEventTypeKeyDown, @"a", 0, 0, 0);
    trace_key(0, NSEventTypeKeyUp, @"a", 0, 0, 0);
    trace_step("a letter for a text input");
    trace_key(0, NSEventTypeKeyDown, @"\r", 36, 0, 0);
    trace_key(0, NSEventTypeKeyUp, @"\r", 36, 0, 0);
    trace_key(0, NSEventTypeKeyDown, @"b", 11, 0, 0);
    trace_key(0, NSEventTypeKeyUp, @"b", 11, 0, 0);
    trace_step("Return then a letter, which waits");
    wm_window_set_text_input(trace_windows[0], &input);
    trace_step("once the Return is acted on");
    [(NSView<NSTextInputClient> *)wm_native_surface(trace_windows[0]).cocoa.view setMarkedText:@"x" selectedRange:NSMakeRange(1, 0) replacementRange:NSMakeRange(NSNotFound, 0)];
    trace_step("half-typed text");
    trace_focus(1);
    trace_step("finished by another window's focus");
    trace_focus(0);
    trace_step("back");
    printf("  text: %s\n", [trace_text UTF8String]);
    wm_window_set_text_input(trace_windows[0], 0);

    wm_window_close(trace_windows[1]);
    trace_windows[1] = wm_window_zero();
    trace_step("B closed");
    [[a delegate] windowShouldClose:a];
    trace_step("the last window's close button");
    wm_window_close(trace_windows[0]);
  }
  exit(0);
}
