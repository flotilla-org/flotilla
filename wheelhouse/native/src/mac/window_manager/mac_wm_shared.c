// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

#include <objc/runtime.h>

internal NSString *
mac_wm_ns_string_from_string8(Arena *arena, String8 string)
{
  String8 copy = push_str8_copy(arena, string);
  NSString *result = [[NSString alloc] initWithBytes:copy.str length:copy.size encoding:NSUTF8StringEncoding];
  return result;
}

internal void
mac_graphical_message(String8 title, String8 message)
{
  Temp scratch = scratch_begin(0, 0);
  NSAlert *alert = [NSAlert new];
  [alert setMessageText:mac_wm_ns_string_from_string8(scratch.arena, title)];
  [alert setInformativeText:mac_wm_ns_string_from_string8(scratch.arena, message)];
  [alert runModal];
  scratch_end(scratch);
}

// A sheet, so its window takes no input until it is answered. A window holds
// one at a time; without a window there is nothing to hang it from.
internal U64
mac_request_message(NSWindow *parent, String8 title, String8 message)
{
  if(parent == 0 || [parent attachedSheet] != 0) { return 0; }
  U64 id = wm_request_begin();
  Temp scratch = scratch_begin(0, 0);
  NSAlert *alert = [[NSAlert new] autorelease];
  [alert setMessageText:mac_wm_ns_string_from_string8(scratch.arena, title)];
  [alert setInformativeText:mac_wm_ns_string_from_string8(scratch.arena, message)];
  [alert beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response)
  { wm_request_end(id, 1, str8_zero()); }];
  scratch_end(scratch);
  return id;
}

internal U64
mac_request_file(NSWindow *parent, String8 initial_path)
{
  if(parent == 0 || [parent attachedSheet] != 0) { return 0; }
  U64 id = wm_request_begin();
  Temp scratch = scratch_begin(0, 0);
  NSOpenPanel *panel = [NSOpenPanel openPanel];
  [panel setCanChooseFiles:YES];
  [panel setCanChooseDirectories:NO];
  [panel setAllowsMultipleSelection:NO];
  if(initial_path.size != 0)
  {
    NSString *ns_path = mac_wm_ns_string_from_string8(scratch.arena, initial_path);
    [panel setDirectoryURL:[NSURL fileURLWithPath:ns_path]];
  }
  [panel beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response)
  {
    char const *utf8 = response == NSModalResponseOK ? [[[panel URL] path] UTF8String] : 0;
    wm_request_end(id, utf8 != 0, utf8 != 0 ? str8_cstring((char *)utf8) : str8_zero());
  }];
  scratch_end(scratch);
  return id;
}

internal B32
mac_show_in_filesystem_ui(String8 path)
{
  Temp scratch = scratch_begin(0, 0);
  NSString *ns_path = mac_wm_ns_string_from_string8(scratch.arena, path);
  NSURL *url = [NSURL fileURLWithPath:ns_path];
  [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[url]];
  scratch_end(scratch);
  return 1;
}

internal B32
mac_open_in_browser(String8 url)
{
  Temp scratch = scratch_begin(0, 0);
  NSString *ns_url = mac_wm_ns_string_from_string8(scratch.arena, url);
  NSURL *destination = [NSURL URLWithString:ns_url];
  if(destination != 0) { [[NSWorkspace sharedWorkspace] openURL:destination]; }
  scratch_end(scratch);
  return 1;
}

////////////////////////////////
//~ Screen and Battery

// Each keeps every window from being seen. A window's occlusion state can still
// say visible once the screen has locked.
global B32 mac_wm_screen_locked, mac_wm_screens_asleep, mac_wm_session_inactive;
global VoidProc *mac_wm_screen_wake;

internal void
mac_wm_screen_lock_changed(CFNotificationCenterRef center, void *observer, CFNotificationName name, void const *object, CFDictionaryRef info)
{
  mac_wm_screen_locked = CFEqual(name, CFSTR("com.apple.screenIsLocked"));
  mac_wm_screen_wake();
}

internal void
mac_wm_watch_screen(VoidProc *wake)
{
  mac_wm_screen_wake = wake;
  // Distributed notifications are held back from an app that isn't active, as
  // none is behind the lock screen.
  CFNotificationCenterRef distributed = CFNotificationCenterGetDistributedCenter();
  CFStringRef locks[] = {CFSTR("com.apple.screenIsLocked"), CFSTR("com.apple.screenIsUnlocked")};
  for EachElement(i, locks)
  { CFNotificationCenterAddObserver(distributed, 0, mac_wm_screen_lock_changed, locks[i], 0, CFNotificationSuspensionBehaviorDeliverImmediately); }
  struct { NSNotificationName name; B32 *flag; B32 to; } changes[] =
  {
    {NSWorkspaceScreensDidSleepNotification, &mac_wm_screens_asleep, 1},
    {NSWorkspaceScreensDidWakeNotification, &mac_wm_screens_asleep, 0},
    {NSWorkspaceSessionDidResignActiveNotification, &mac_wm_session_inactive, 1},
    {NSWorkspaceSessionDidBecomeActiveNotification, &mac_wm_session_inactive, 0},
  };
  for EachElement(i, changes)
  {
    B32 *flag = changes[i].flag, to = changes[i].to;
    [[[NSWorkspace sharedWorkspace] notificationCenter] addObserverForName:changes[i].name object:0 queue:0
                                                                usingBlock:^(NSNotification *note) { *flag = to; mac_wm_screen_wake(); }];
  }
}

internal B32 mac_wm_screen_is_seen(void) { return !mac_wm_screen_locked && !mac_wm_screens_asleep && !mac_wm_session_inactive; }

global B32 mac_wm_battery;
global VoidProc *mac_wm_battery_wake;

internal B32
mac_wm_battery_read(void)
{
  CFTypeRef info = IOPSCopyPowerSourcesInfo();
  if(info == 0) { return 0; }
  CFStringRef source = IOPSGetProvidingPowerSourceType(info);
  B32 result = source != 0 && CFStringCompare(source, CFSTR(kIOPMBatteryPowerKey), 0) == kCFCompareEqualTo;
  CFRelease(info);
  return result;
}

internal void
mac_wm_power_changed(void *user_data)
{
  B32 now = mac_wm_battery_read();
  if(now == mac_wm_battery) { return; }
  mac_wm_battery = now;
  mac_wm_battery_wake();
}

internal B32
mac_wm_on_battery(VoidProc *wake)
{
  if(mac_wm_battery_wake == 0)
  {
    mac_wm_battery_wake = wake;
    mac_wm_battery = mac_wm_battery_read();
    CFRunLoopSourceRef source = IOPSNotificationCreateRunLoopSource(mac_wm_power_changed, 0);
    if(source != 0)
    {
      CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
      CFRelease(source);
    }
  }
  return mac_wm_battery;
}

////////////////////////////////
//~ Background Runs

global NSPoint mac_wm_background_at;
global IMP mac_wm_ns_window_init, mac_wm_ns_set_level, mac_wm_ns_bring, mac_wm_ns_set_policy;

internal void
mac_wm_background_set_level(NSWindow *self, SEL _cmd, NSWindowLevel level)
{
  ((void (*)(NSWindow *, SEL, NSWindowLevel))mac_wm_ns_set_level)(self, _cmd, NSNormalWindowLevel - 1);
}

internal NSWindow *
mac_wm_background_window_init(NSWindow *self, SEL _cmd, NSRect rect, NSWindowStyleMask style, NSBackingStoreType backing, BOOL defer)
{
  self = ((NSWindow *(*)(NSWindow *, SEL, NSRect, NSWindowStyleMask, NSBackingStoreType, BOOL))mac_wm_ns_window_init)(self, _cmd, rect, style, backing, defer);
  [self setLevel:NSNormalWindowLevel];
  return self;
}

internal void
mac_wm_background_bring(NSWindow *self, SEL _cmd, id sender)
{
  // A fresh profile's window fills a screen, and all of it would be covered.
  NSSize size = [self frame].size;
  if(![self isVisible])
  { [self setFrame:NSMakeRect(mac_wm_background_at.x, mac_wm_background_at.y, Min(size.width, 900), Min(size.height, 760)) display:NO]; }
  ((void (*)(NSWindow *, SEL, id))mac_wm_ns_bring)(self, _cmd, sender);
}

internal BOOL
mac_wm_background_set_policy(NSApplication *self, SEL _cmd, NSApplicationActivationPolicy policy)
{
  return ((BOOL (*)(NSApplication *, SEL, NSApplicationActivationPolicy))mac_wm_ns_set_policy)(self, _cmd, NSApplicationActivationPolicyProhibited);
}

internal void mac_wm_background_activate(NSApplication *self, SEL _cmd, BOOL others) {}

internal NSPasteboard *
mac_wm_background_pasteboard(Class self, SEL _cmd)
{
  local_persist NSPasteboard *board = 0;
  if(board == 0) { board = [[NSPasteboard pasteboardWithUniqueName] retain]; }
  return board;
}

internal BOOL
mac_wm_background_open_menu(NSMenu *self, SEL _cmd, NSMenuItem *item, NSPoint at, NSView *view)
{
  // An open menu gets everything typed on the Mac, whoever is in front.
  [[NSNotificationCenter defaultCenter] postNotificationName:NSMenuDidBeginTrackingNotification object:self];
  NSDate *soon = [NSDate dateWithTimeIntervalSinceNow:0.05];
  while([soon timeIntervalSinceNow] > 0) { [[NSRunLoop currentRunLoop] runMode:NSEventTrackingRunLoopMode beforeDate:soon]; }
  [[NSNotificationCenter defaultCenter] postNotificationName:NSMenuDidEndTrackingNotification object:self];
  return YES;
}

internal void
mac_wm_stay_in_background_if_asked(void)
{
  char *value = getenv("WHEELHOUSE_WINDOW_BACKGROUND");
  if(value == 0 || sscanf(value, "%lf,%lf", &mac_wm_background_at.x, &mac_wm_background_at.y) != 2) { return; }
  Class window = [NSWindow class], app = [NSApplication class];
#define Replace(class, name, with) method_setImplementation(class_getInstanceMethod(class, @selector(name)), (IMP)(with))
  mac_wm_ns_set_level = Replace(window, setLevel:, mac_wm_background_set_level);
  mac_wm_ns_window_init = Replace(window, initWithContentRect:styleMask:backing:defer:, mac_wm_background_window_init);
  mac_wm_ns_bring = Replace(window, makeKeyAndOrderFront:, mac_wm_background_bring);
  mac_wm_ns_set_policy = Replace(app, setActivationPolicy:, mac_wm_background_set_policy);
  Replace([NSMenu class], popUpMenuPositioningItem:atLocation:inView:, mac_wm_background_open_menu);
  Replace(app, activateIgnoringOtherApps:, mac_wm_background_activate);
#undef Replace
  method_setImplementation(class_getClassMethod([NSPasteboard class], @selector(generalPasteboard)), (IMP)mac_wm_background_pasteboard);
}
