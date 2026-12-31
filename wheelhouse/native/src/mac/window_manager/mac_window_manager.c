// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

@implementation MAC_WM_WindowDelegate
- (void)macLiveResizeStopDisplayLink
{
  if(live_resize_display_link != 0)
  {
    [live_resize_display_link invalidate];
    live_resize_display_link = 0;
  }
}
- (void)macLiveResizeTick:(CADisplayLink *)display_link
{
  if(window != 0 && !live_resize_update_in_progress &&
     !(mac_wm_state != 0 && mac_wm_state->suppress_reentrant_frame))
  {
    live_resize_update_in_progress = 1;
    mac_wm_read_facts();
    update_live();
    live_resize_update_in_progress = 0;
  }
}
- (void)windowWillStartLiveResize:(NSNotification *)notification
{
  if(window != 0 && live_resize_display_link == 0)
  {
    live_resize_display_link = [window->ns_window displayLinkWithTarget:self selector:@selector(macLiveResizeTick:)];
    [live_resize_display_link addToRunLoop:[NSRunLoop mainRunLoop] forMode:NSRunLoopCommonModes];
  }
}
- (void)windowDidResize:(NSNotification *)notification
{
  if(window != 0 && ![window->ns_window inLiveResize])
  {
    wm_send_wakeup_event();
  }
}
- (void)windowDidChangeOcclusionState:(NSNotification *)notification
{
  if(window != 0) { wm_send_wakeup_event(); }
}
- (void)windowDidMiniaturize:(NSNotification *)notification
{
  if(window != 0) { wm_send_wakeup_event(); }
}
- (void)windowDidDeminiaturize:(NSNotification *)notification
{
  if(window != 0) { wm_send_wakeup_event(); }
}
- (void)windowDidChangeScreen:(NSNotification *)notification
{
  if(window != 0) { wm_send_wakeup_event(); }
}
- (void)windowDidEndLiveResize:(NSNotification *)notification
{
  [self macLiveResizeStopDisplayLink];
  if(window != 0 && !(mac_wm_state != 0 && mac_wm_state->suppress_reentrant_frame))
  {
    mac_wm_read_facts();
    update_live();
  }
}
- (BOOL)windowShouldClose:(id)sender
{
  if(window != 0 && mac_wm_state != 0)
  {
    U64 live_window_count = 0;
    for(MAC_WM_Window *w = mac_wm_state->first_window; w != 0; w = w->next)
    {
      live_window_count += 1;
    }
    if(live_window_count > 1)
    {
      mac_wm_activate_window(window);
      mac_wm_push_menu_command_for_window_at_pos(window, str8_lit("window_close_menu"), mac_wm_close_menu_pos_from_window(window));
    }
    else
    {
      mac_wm_push_menu_command_for_window(window, str8_lit("exit"));
    }
  }
  return NO;
}
- (void)windowDidResignKey:(NSNotification *)notification
{
  if(window != 0)
  {
    mac_wm_text_input_finish(window);
    window->lose_focus_requested = 1;
  }
}
- (void)windowDidBecomeKey:(NSNotification *)notification
{
  mac_wm_set_focused_window(window);
}
- (void)dealloc
{
  [self macLiveResizeStopDisplayLink];
  [super dealloc];
}
@end

@implementation MAC_WM_NSWindow
// AppKit keeps keyboard focus on the window, so a tool asks it: the content
// view (AccessKit's) says which node has focus. AccessKit names none when
// focus is the tree's root, the window, so then the window answers itself.
- (id)accessibilityFocusedUIElement
{
  id element = [[self contentView] accessibilityFocusedUIElement];
  return element != 0 ? element : self;
}
@end

@implementation MAC_WM_ContentView
- (NSDragOperation)draggingEntered:(id<NSDraggingInfo>)sender
{
  NSDragOperation result = NSDragOperationNone;
  NSPasteboard *pasteboard = [sender draggingPasteboard];
  if(window != 0 && mac_wm_pasteboard_has_file_paths(pasteboard))
  {
    result = NSDragOperationCopy;
  }
  return result;
}
- (NSDragOperation)draggingUpdated:(id<NSDraggingInfo>)sender
{
  return [self draggingEntered:sender];
}
- (BOOL)performDragOperation:(id<NSDraggingInfo>)sender
{
  BOOL result = NO;
  if(window != 0)
  {
    NSPasteboard *pasteboard = [sender draggingPasteboard];
    if(mac_wm_pasteboard_has_file_paths(pasteboard))
    {
      Vec2F32 pos = mac_wm_client_pos_from_ns_point(window, [sender draggingLocation]);
      mac_wm_push_file_drop(window, pos, pasteboard);
      result = YES;
    }
  }
  return result;
}
@end

@implementation MAC_WM_MenuTarget
- (void)menuWillOpen:(NSMenu *)menu
{
  if(!mac_wm_state->menu_invoking_window) { mac_wm_state->menu_invoking_window = mac_wm_menu_command_target_window(); }
  mac_wm_state->menu_opened = 1;
}
- (void)menuDidBeginTracking:(NSNotification *)notification
{
  if([notification object] == [NSApp mainMenu] || [notification object] == mac_wm_state->text_menu)
  {
    if(!mac_wm_state->menu_tracking) { mac_wm_state->menu_invoking_window = mac_wm_menu_command_target_window(); }
    mac_wm_state->menu_opened = 1;
    mac_wm_state->menu_tracking = 1;
  }
}
- (void)finishMenuTracking
{
  mac_wm_state->menu_tracking = 0;
  mac_wm_state->menu_invoking_window = 0;
  if(mac_wm_state->pending_main_menu != 0)
  {
    [NSApp setMainMenu:mac_wm_state->pending_main_menu];
    [mac_wm_state->pending_main_menu release];
    mac_wm_state->pending_main_menu = 0;
  }
  wm_send_wakeup_event();
}
- (void)menuDidEndTracking:(NSNotification *)notification
{
  // AppKit posts this for the root menu, even when no action was sent.
  // It does not depend on balancing submenu delegate callbacks.
  if([notification object] == [NSApp mainMenu] || [notification object] == mac_wm_state->text_menu) { [self finishMenuTracking]; }
}
// Quit from the Dock, logout and shutdown send the quit Apple Event, whose
// default handler calls -terminate:. That would exit() without the app's
// teardown (its connectors left running), cancelling it tells the system that
// Wheelhouse refused a logout, and NSTerminateLater waits in a nested run loop
// that never runs Wheelhouse's frames, so Exit could not finish. Instead the
// event is left unanswered while Exit tears down, as the Quit menu item does,
// and answered once teardown is done (wm_quit_finished). The system waits
// for that answer and sees Wheelhouse agree to quit.
- (void)handleQuitEvent:(NSAppleEventDescriptor *)event withReplyEvent:(NSAppleEventDescriptor *)reply
{
  // Already quitting: answer this one now; the first is answered when done.
  if(mac_wm_state->quit_suspension != 0) { return; }
  MAC_WM_Window *window = mac_wm_menu_command_target_window();
  if(window == 0) { window = mac_wm_state->first_window; }
  if(window == 0) { [NSApp terminate:self]; return; }
  mac_wm_state->quit_suspension = [[NSAppleEventManager sharedAppleEventManager] suspendCurrentAppleEvent];
  mac_wm_push_menu_command_for_window(window, str8_lit("exit"));
}
// Anything else that calls -terminate: quits as the Quit menu item does.
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender
{
  MAC_WM_Window *window = mac_wm_menu_command_target_window();
  if(window == 0 && mac_wm_state != 0) { window = mac_wm_state->first_window; }
  if(window == 0) { return NSTerminateNow; }
  mac_wm_push_menu_command_for_window(window, str8_lit("exit"));
  return NSTerminateCancel;
}
- (void)applicationDidResignActive:(NSNotification *)notification
{
  [self finishMenuTracking];
  MemoryZeroArray(mac_wm_state->menu_key_held);
}
- (void)screenDidLock:(NSNotification *)notification          { mac_wm_state->screen_locked = 1; wm_send_wakeup_event(); }
- (void)screenDidUnlock:(NSNotification *)notification        { mac_wm_state->screen_locked = 0; wm_send_wakeup_event(); }
- (void)screensDidSleep:(NSNotification *)notification        { mac_wm_state->screens_asleep = 1; wm_send_wakeup_event(); }
- (void)screensDidWake:(NSNotification *)notification         { mac_wm_state->screens_asleep = 0; wm_send_wakeup_event(); }
- (void)sessionDidResignActive:(NSNotification *)notification { mac_wm_state->session_inactive = 1; wm_send_wakeup_event(); }
- (void)sessionDidBecomeActive:(NSNotification *)notification { mac_wm_state->session_inactive = 0; wm_send_wakeup_event(); }
- (void)menuItemSelected:(id)sender
{
  if(![sender isEnabled]) { return; }
  // The menus are the app's, which a sheet's window can't use.
  if([[NSApp keyWindow] isSheet]) { NSBeep(); return; }
  NSString *command = [sender representedObject];
  if(command != 0)
  {
    char const *utf8 = [command UTF8String];
    mac_wm_push_menu_command(str8_cstring((char *)utf8));
  }
}
@end

internal WM_Window
mac_wm_handle_from_window(MAC_WM_Window *window)
{
  WM_Window result = {(U64)window};
  return result;
}

internal MAC_WM_Window *
mac_wm_window_from_handle(WM_Window handle)
{
  MAC_WM_Window *result = (MAC_WM_Window *)handle.u64[0];
  return result;
}

internal MAC_WM_Window *
mac_wm_window_from_ns_window(NSWindow *ns_window)
{
  MAC_WM_Window *result = 0;
  if(ns_window == 0)
  {
    ns_window = [NSApp keyWindow];
  }
  if(ns_window != 0)
  {
    for(MAC_WM_Window *window = mac_wm_state->first_window; window != 0; window = window->next)
    {
      if(window->ns_window == ns_window)
      {
        result = window;
        break;
      }
      for(MAC_WM_Window *popup = window->first_popup; popup != 0; popup = popup->next_popup)
      {
        if(popup->ns_window == ns_window) { result = window; break; }
      }
      if(result != 0) { break; }
    }
  }
  return result;
}

internal B32
mac_wm_window_is_live(MAC_WM_Window *window)
{
  B32 result = 0;
  if(mac_wm_state != 0 && window != 0)
  {
    for(MAC_WM_Window *w = mac_wm_state->first_window; w != 0; w = w->next)
    {
      if(w == window)
      {
        result = 1;
        break;
      }
    }
  }
  return result;
}

internal B32
mac_wm_window_is_fullscreen(MAC_WM_Window *window)
{
  return !!([window->ns_window styleMask] & NSWindowStyleMaskFullScreen);
}

internal B32
mac_wm_window_in_live_resize(MAC_WM_Window *window)
{
  return window != 0 && window->delegate != 0 && window->delegate->live_resize_display_link != 0;
}

// The radius macOS rounds the window's corners to, in points; 0 when its
// corners are square (full screen) or AppKit doesn't say. AppKit keeps it
// private (`_cornerRadius`; 16 on macOS 26 for a titled window), so ask
// only if the window answers.
internal F32
mac_wm_window_corner_radius(MAC_WM_Window *window)
{
  if(mac_wm_window_is_fullscreen(window)) { return 0.f; }
  SEL selector = NSSelectorFromString(@"_cornerRadius");
  if(![window->ns_window respondsToSelector:selector]) { return 0.f; }
  CGFloat (*corner_radius)(id, SEL) = (CGFloat (*)(id, SEL))objc_msgSend;
  CGFloat radius = corner_radius(window->ns_window, selector);
  return (radius > 0 && radius < 64) ? (F32)radius : 0.f;
}

internal F32
mac_wm_window_title_bar_left_padding(MAC_WM_Window *window)
{
  F32 result = 0;
  if(window->custom_border &&
     window->chrome_mode == MAC_WM_ChromeMode_Integrated &&
     !mac_wm_window_is_fullscreen(window))
  {
    NSButton *close_button = [window->ns_window standardWindowButton:NSWindowCloseButton];
    NSButton *zoom_button = [window->ns_window standardWindowButton:NSWindowZoomButton];
    if(close_button != 0 && zoom_button != 0)
    {
      result = (F32)Max(NSMaxX([close_button frame]), NSMaxX([zoom_button frame])) + 16.f;
    }
    result = Max(result, 88.f);
  }
  return result;
}

internal void
mac_wm_read_window_facts(MAC_WM_Window *window)
{
  NSWindow *ns_window = window->ns_window;
  NSScreen *screen = [ns_window screen];
  WM_WindowFacts *facts = &window->facts;
  facts->client_rect = mac_wm_rect_from_ns_rect([[ns_window contentView] bounds]);
  facts->window_rect = mac_wm_rect_from_ns_rect([ns_window frame]);
  facts->layout_scale = 1.f;
  facts->backing_scale = ClampBot(1.f, (F32)[ns_window backingScaleFactor]);
  facts->monitor.u64[0] = (U64)screen;
  facts->refresh_hz = (F32)[screen maximumFramesPerSecond];
  facts->draw_title_bar_controls = !(window->custom_border && mac_wm_chrome_mode_has_native_controls(window->chrome_mode));
  facts->focused = [ns_window isKeyWindow];
  facts->minimized = [ns_window isMiniaturized];
  facts->shown = [ns_window isVisible];
  // The occlusion state can still say visible once the screen has locked.
  facts->visible = !!([ns_window occlusionState] & NSWindowOcclusionStateVisible) &&
                   !mac_wm_state->screen_locked && !mac_wm_state->screens_asleep && !mac_wm_state->session_inactive;
  if(window->owner == 0)
  {
    facts->corner_radius = mac_wm_window_corner_radius(window);
    facts->title_bar_left_padding = mac_wm_window_title_bar_left_padding(window);
    facts->fullscreen = mac_wm_window_is_fullscreen(window);
    facts->maximized = [ns_window isZoomed];
    facts->live_resize = mac_wm_window_in_live_resize(window);
  }
}

internal void
mac_wm_read_facts(void)
{
  if(mac_wm_state == 0) { return; }
  for(MAC_WM_Window *window = mac_wm_state->first_window; window != 0; window = window->next)
  {
    mac_wm_read_window_facts(window);
    for(MAC_WM_Window *popup = window->first_popup; popup != 0; popup = popup->next_popup) { mac_wm_read_window_facts(popup); }
  }
}

internal void
mac_wm_set_focused_window(MAC_WM_Window *window)
{
  if(mac_wm_state != 0 && (window == 0 || mac_wm_window_is_live(window)))
  {
    mac_wm_state->focused_window = window;
  }
}

internal MAC_WM_Window *
mac_wm_menu_command_target_window(void)
{
  MAC_WM_Window *result = 0;
  if(mac_wm_state != 0)
  {
    if(mac_wm_state->menu_invoking_window)
    {
      // Tracking retains the invoking window; a closed target has no fallback.
      return mac_wm_window_is_live(mac_wm_state->menu_invoking_window) ? mac_wm_state->menu_invoking_window : 0;
    }
    result = mac_wm_state->focused_window;
    if(!mac_wm_window_is_live(result))
    {
      result = mac_wm_window_from_ns_window([NSApp keyWindow]);
    }
    if(result == 0)
    {
      result = mac_wm_window_from_ns_window([NSApp mainWindow]);
    }
  }
  return result;
}

internal B32
mac_wm_event_type_should_activate_window(NSEventType type)
{
  B32 result = (type == NSEventTypeLeftMouseDown ||
                type == NSEventTypeRightMouseDown ||
                type == NSEventTypeOtherMouseDown);
  return result;
}

internal void
mac_wm_activate_window(MAC_WM_Window *window)
{
  if(window != 0 && window->ns_window != 0)
  {
    mac_wm_set_focused_window(window);
    [window->ns_window makeKeyAndOrderFront:0];
  }
}

internal MAC_WM_Window *
mac_wm_window_to_focus_after_close(MAC_WM_Window *window)
{
  MAC_WM_Window *result = 0;
  if(window != 0)
  {
    result = window->next;
    if(result == 0)
    {
      result = window->prev;
    }
  }
  return result;
}

internal Vec2F32
mac_wm_close_menu_pos_from_window(MAC_WM_Window *window)
{
  Vec2F32 result = {0.f, 28.f};
  if(window != 0 && window->ns_window != 0)
  {
    F32 title_bar_height = Max(window->custom_border_title_thickness, 28.f);
    result = v2f32(0.f, title_bar_height);
  }
  return result;
}

internal MAC_WM_ChromeMode
mac_wm_chrome_mode_from_window_decorations(B32 enabled)
{
  MAC_WM_ChromeMode result = enabled ? MAC_WM_ChromeMode_Integrated : MAC_WM_ChromeMode_Custom;
  return result;
}

internal MAC_WM_MenuMode
mac_wm_menu_mode_from_native_menu_bar(B32 enabled)
{
  MAC_WM_MenuMode result = enabled ? MAC_WM_MenuMode_Native : MAC_WM_MenuMode_PerWindow;
  return result;
}

internal B32
mac_wm_chrome_mode_has_native_controls(MAC_WM_ChromeMode mode)
{
  B32 result = (mode == MAC_WM_ChromeMode_Integrated);
  return result;
}

internal void
mac_wm_apply_chrome_mode_to_window(MAC_WM_Window *window, MAC_WM_ChromeMode mode)
{
  if(window != 0 && window->ns_window != 0)
  {
    window->chrome_mode = mode;
    NSUInteger style_mask = [window->ns_window styleMask];
    if(window->custom_border)
    {
      style_mask |= NSWindowStyleMaskFullSizeContentView;
    }
    else
    {
      style_mask &= ~NSWindowStyleMaskFullSizeContentView;
    }
    [window->ns_window setStyleMask:style_mask];

    if(window->custom_border)
    {
      [window->ns_window setTitleVisibility:NSWindowTitleHidden];
      [window->ns_window setTitlebarAppearsTransparent:YES];
    }
    else
    {
      [window->ns_window setTitleVisibility:NSWindowTitleVisible];
      [window->ns_window setTitlebarAppearsTransparent:NO];
    }

    B32 native_buttons_hidden = (window->custom_border && mode == MAC_WM_ChromeMode_Custom);
    [[window->ns_window standardWindowButton:NSWindowCloseButton] setHidden:native_buttons_hidden];
    [[window->ns_window standardWindowButton:NSWindowMiniaturizeButton] setHidden:native_buttons_hidden];
    [[window->ns_window standardWindowButton:NSWindowZoomButton] setHidden:native_buttons_hidden];
  }
}

internal void
mac_wm_push_menu_command_for_window_at_pos(MAC_WM_Window *window, String8 command_name, Vec2F32 pos)
{
  if(mac_wm_state != 0 && window != 0)
  {
    MAC_WM_MenuCommandNode *node = mac_wm_state->free_menu_command_node;
    if(node != 0)
    {
      SLLStackPop(mac_wm_state->free_menu_command_node);
      MemoryZeroStruct(node);
    }
    else
    {
      node = push_array(mac_wm_state->arena, MAC_WM_MenuCommandNode, 1);
    }
    node->command_name = push_str8_copy(mac_wm_state->arena, command_name);
    node->window = mac_wm_handle_from_window(window);
    node->pos = pos;
    SLLQueuePush(mac_wm_state->first_pending_menu_command, mac_wm_state->last_pending_menu_command, node);
    wm_send_wakeup_event();
  }
}

internal void
mac_wm_push_menu_command_for_window(MAC_WM_Window *window, String8 command_name)
{
  mac_wm_push_menu_command_for_window_at_pos(window, command_name, v2f32(0, 0));
}

internal void
mac_wm_push_menu_command(String8 command_name)
{
  mac_wm_push_menu_command_for_window(mac_wm_menu_command_target_window(), command_name);
}

internal B32
mac_wm_pasteboard_has_file_paths(NSPasteboard *pasteboard)
{
  B32 result = 0;
  if(pasteboard != 0)
  {
    result = ([pasteboard canReadObjectForClasses:@[[NSURL class]]
                                      options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}] ||
              [pasteboard availableTypeFromArray:@[NSPasteboardTypeFileURL, NSURLPboardType, NSFilenamesPboardType]] != 0);
  }
  return result;
}

internal void
mac_wm_push_file_drop(MAC_WM_Window *window, Vec2F32 pos, NSPasteboard *pasteboard)
{
  if(mac_wm_state != 0 && window != 0 && pasteboard != 0)
  {
    MAC_WM_FileDropNode *node = mac_wm_state->free_file_drop_node;
    if(node != 0)
    {
      SLLStackPop(mac_wm_state->free_file_drop_node);
      MemoryZeroStruct(node);
    }
    else
    {
      node = push_array(mac_wm_state->arena, MAC_WM_FileDropNode, 1);
    }

    node->window = mac_wm_handle_from_window(window);
    node->pos = pos;
    NSArray *urls = [pasteboard readObjectsForClasses:@[[NSURL class]]
                                              options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}];
    for(NSURL *url in urls)
    {
      if([url isFileURL])
      {
        NSString *path = [url path];
        char const *utf8 = [path UTF8String];
        if(utf8 != 0)
        {
          String8 path_string = str8_cstring((char *)utf8);
          String8 path_string__normalized = path_normalized_from_string(mac_wm_state->file_drop_arena, path_string);
          str8_list_push(mac_wm_state->file_drop_arena, &node->paths, path_string__normalized);
        }
      }
    }
    if(node->paths.node_count == 0)
    {
      NSArray *paths = [pasteboard propertyListForType:NSFilenamesPboardType];
      for(NSString *path in paths)
      {
        char const *utf8 = [path UTF8String];
        if(utf8 != 0)
        {
          String8 path_string = str8_cstring((char *)utf8);
          String8 path_string__normalized = path_normalized_from_string(mac_wm_state->file_drop_arena, path_string);
          str8_list_push(mac_wm_state->file_drop_arena, &node->paths, path_string__normalized);
        }
      }
    }

    if(node->paths.node_count != 0)
    {
      SLLQueuePush(mac_wm_state->first_pending_file_drop, mac_wm_state->last_pending_file_drop, node);
      wm_send_wakeup_event();
    }
    else
    {
      SLLStackPush(mac_wm_state->free_file_drop_node, node);
    }
  }
}

internal B32
mac_wm_window_pos_is_native_title_bar_control_area(MAC_WM_Window *window, Vec2F32 pos)
{
  B32 result = 0;
  if(window != 0 &&
     window->custom_border &&
     window->chrome_mode == MAC_WM_ChromeMode_Integrated &&
     !mac_wm_window_is_fullscreen(window) &&
     0 <= pos.y && pos.y <= window->custom_border_title_thickness)
  {
    F32 width = 88.f;
    NSButton *close_button = [window->ns_window standardWindowButton:NSWindowCloseButton];
    NSButton *zoom_button = [window->ns_window standardWindowButton:NSWindowZoomButton];
    if(close_button != 0 && zoom_button != 0)
    {
      width = Max(width, (F32)Max(NSMaxX([close_button frame]), NSMaxX([zoom_button frame])) + 16.f);
    }
    result = (0 <= pos.x && pos.x < width);
  }
  return result;
}

internal B32
mac_wm_window_pos_is_title_bar_client_area(MAC_WM_Window *window, Vec2F32 pos)
{
  B32 result = 0;
  if(window != 0)
  {
    for(U64 idx = 0; idx < window->title_bar_client_area_count; idx += 1)
    {
      Rng2F32 rect = window->title_bar_client_areas[idx];
      if(rect.x0 <= pos.x && pos.x < rect.x1 &&
         rect.y0 <= pos.y && pos.y < rect.y1)
      {
        result = 1;
        break;
      }
    }
  }
  return result;
}

internal Rng2F32
mac_wm_rect_from_ns_rect(NSRect rect)
{
  Rng2F32 result = r2f32p((F32)rect.origin.x,
                          (F32)rect.origin.y,
                          (F32)(rect.origin.x + rect.size.width),
                          (F32)(rect.origin.y + rect.size.height));
  return result;
}

internal Vec2F32
mac_wm_client_pos_from_ns_point(MAC_WM_Window *window, NSPoint point)
{
  Vec2F32 result = {0};
  if(window != 0)
  {
    NSView *content_view = [window->ns_window contentView];
    NSRect bounds = [content_view bounds];
    result = v2f32((F32)point.x, (F32)(bounds.size.height - point.y));
  }
  return result;
}

// An event's position in `window`'s client coordinates, also when the event
// went to another window (the owner's popup).
internal Vec2F32
mac_wm_client_pos_from_event(MAC_WM_Window *window, NSEvent *event)
{
  NSPoint point = [event locationInWindow];
  NSWindow *source = [event window];
  if(window != 0 && source != 0 && source != window->ns_window)
  {
    point = [source convertPointToScreen:point];
    point = [window->ns_window convertPointFromScreen:point];
  }
  return mac_wm_client_pos_from_ns_point(window, point);
}

internal NSString *
mac_wm_ns_string_from_string8(Arena *arena, String8 string)
{
  String8 copy = push_str8_copy(arena, string);
  NSString *result = [[NSString alloc] initWithBytes:copy.str length:copy.size encoding:NSUTF8StringEncoding];
  return result;
}

internal WM_Modifiers
mac_wm_modifiers_from_ns_flags(NSEventModifierFlags flags)
{
  WM_Modifiers result = 0;
  if(flags & NSEventModifierFlagControl) { result |= WM_Modifier_Ctrl; }
  if(flags & NSEventModifierFlagShift) { result |= WM_Modifier_Shift; }
  if(flags & NSEventModifierFlagOption) { result |= WM_Modifier_Alt; }
  if(flags & NSEventModifierFlagCommand) { result |= WM_Modifier_Super; }
  return result;
}

internal WM_Key
mac_wm_key_from_key_code(unsigned short key_code, B32 *right_sided_out)
{
  WM_Key result = WM_Key_Null;
  B32 right_sided = 0;
  switch(key_code)
  {
    default:{}break;
    case 0:{result = WM_Key_A;}break;
    case 1:{result = WM_Key_S;}break;
    case 2:{result = WM_Key_D;}break;
    case 3:{result = WM_Key_F;}break;
    case 4:{result = WM_Key_H;}break;
    case 5:{result = WM_Key_G;}break;
    case 6:{result = WM_Key_Z;}break;
    case 7:{result = WM_Key_X;}break;
    case 8:{result = WM_Key_C;}break;
    case 9:{result = WM_Key_V;}break;
    case 11:{result = WM_Key_B;}break;
    case 12:{result = WM_Key_Q;}break;
    case 13:{result = WM_Key_W;}break;
    case 14:{result = WM_Key_E;}break;
    case 15:{result = WM_Key_R;}break;
    case 16:{result = WM_Key_Y;}break;
    case 17:{result = WM_Key_T;}break;
    case 18:{result = WM_Key_1;}break;
    case 19:{result = WM_Key_2;}break;
    case 20:{result = WM_Key_3;}break;
    case 21:{result = WM_Key_4;}break;
    case 22:{result = WM_Key_6;}break;
    case 23:{result = WM_Key_5;}break;
    case 24:{result = WM_Key_Equal;}break;
    case 25:{result = WM_Key_9;}break;
    case 26:{result = WM_Key_7;}break;
    case 27:{result = WM_Key_Minus;}break;
    case 28:{result = WM_Key_8;}break;
    case 29:{result = WM_Key_0;}break;
    case 30:{result = WM_Key_RightBracket;}break;
    case 31:{result = WM_Key_O;}break;
    case 32:{result = WM_Key_U;}break;
    case 33:{result = WM_Key_LeftBracket;}break;
    case 34:{result = WM_Key_I;}break;
    case 35:{result = WM_Key_P;}break;
    case 36:{result = WM_Key_Return;}break;
    case 37:{result = WM_Key_L;}break;
    case 38:{result = WM_Key_J;}break;
    case 39:{result = WM_Key_Quote;}break;
    case 40:{result = WM_Key_K;}break;
    case 41:{result = WM_Key_Semicolon;}break;
    case 42:{result = WM_Key_BackSlash;}break;
    case 43:{result = WM_Key_Comma;}break;
    case 44:{result = WM_Key_Slash;}break;
    case 45:{result = WM_Key_N;}break;
    case 46:{result = WM_Key_M;}break;
    case 47:{result = WM_Key_Period;}break;
    case 48:{result = WM_Key_Tab;}break;
    case 49:{result = WM_Key_Space;}break;
    case 50:{result = WM_Key_Tick;}break;
    case 51:{result = WM_Key_Backspace;}break;
    case 53:{result = WM_Key_Esc;}break;
    case 54:{result = WM_Key_Ctrl; right_sided = 1;}break;
    case 55:{result = WM_Key_Ctrl;}break;
    case 56:{result = WM_Key_Shift;}break;
    case 57:{result = WM_Key_CapsLock;}break;
    case 58:{result = WM_Key_Alt;}break;
    case 59:{result = WM_Key_Ctrl;}break;
    case 60:{result = WM_Key_Shift; right_sided = 1;}break;
    case 61:{result = WM_Key_Alt; right_sided = 1;}break;
    case 62:{result = WM_Key_Ctrl; right_sided = 1;}break;
    case 65:{result = WM_Key_NumPeriod;}break;
    case 67:{result = WM_Key_NumStar;}break;
    case 69:{result = WM_Key_NumPlus;}break;
    case 71:{result = WM_Key_NumLock;}break;
    case 75:{result = WM_Key_NumSlash;}break;
    case 76:{result = WM_Key_Return;}break;
    case 78:{result = WM_Key_NumMinus;}break;
    case 82:{result = WM_Key_Num0;}break;
    case 83:{result = WM_Key_Num1;}break;
    case 84:{result = WM_Key_Num2;}break;
    case 85:{result = WM_Key_Num3;}break;
    case 86:{result = WM_Key_Num4;}break;
    case 87:{result = WM_Key_Num5;}break;
    case 88:{result = WM_Key_Num6;}break;
    case 89:{result = WM_Key_Num7;}break;
    case 91:{result = WM_Key_Num8;}break;
    case 92:{result = WM_Key_Num9;}break;
    case 96:{result = WM_Key_F5;}break;
    case 97:{result = WM_Key_F6;}break;
    case 98:{result = WM_Key_F7;}break;
    case 99:{result = WM_Key_F3;}break;
    case 100:{result = WM_Key_F8;}break;
    case 101:{result = WM_Key_F9;}break;
    case 103:{result = WM_Key_F11;}break;
    case 105:{result = WM_Key_F13;}break;
    case 106:{result = WM_Key_F16;}break;
    case 107:{result = WM_Key_F14;}break;
    case 109:{result = WM_Key_F10;}break;
    case 111:{result = WM_Key_F12;}break;
    case 113:{result = WM_Key_F15;}break;
    case 114:{result = WM_Key_Insert;}break;
    case 115:{result = WM_Key_Home;}break;
    case 116:{result = WM_Key_PageUp;}break;
    case 117:{result = WM_Key_Delete;}break;
    case 118:{result = WM_Key_F4;}break;
    case 119:{result = WM_Key_End;}break;
    case 120:{result = WM_Key_F2;}break;
    case 121:{result = WM_Key_PageDown;}break;
    case 122:{result = WM_Key_F1;}break;
    case 123:{result = WM_Key_Left;}break;
    case 124:{result = WM_Key_Right;}break;
    case 125:{result = WM_Key_Down;}break;
    case 126:{result = WM_Key_Up;}break;
  }
  if(right_sided_out != 0)
  {
    *right_sided_out = right_sided;
  }
  return result;
}

internal B32
mac_wm_event_type_should_send_to_nsapp_after_translation(NSEventType type)
{
  B32 result = 1;
  switch(type)
  {
    default:{}break;
    // Not the modifiers: AppKit starts dictation from them (Fn twice).
    case NSEventTypeKeyDown:
    case NSEventTypeKeyUp:
    {
      result = 0;
    }break;
  }
  return result;
}

internal void
mac_wm_push_text_events_from_ns_string(Arena *arena, WM_EventList *events, MAC_WM_Window *window, NSString *string)
{
  if(window != 0 && string != 0)
  {
    char const *utf8 = [string UTF8String];
    if(utf8 != 0)
    {
      String8 text = str8_cstring((char *)utf8);
      for(U64 off = 0; off < text.size;)
      {
        UnicodeDecode decode = utf8_decode(text.str + off, text.size - off);
        if(decode.inc == 0)
        {
          break;
        }
        if(decode.codepoint >= 32 &&
           decode.codepoint != 127 &&
           !(0xf700 <= decode.codepoint && decode.codepoint <= 0xf8ff))
        {
          WM_Event *event = wm_event_list_push_new(arena, events, WM_EventKind_Text);
          event->window = mac_wm_handle_from_window(window);
          event->modifiers = wm_get_modifiers();
          event->character = decode.codepoint;
        }
        off += decode.inc;
      }
    }
  }
}

internal WM_Event *
mac_wm_push_event(Arena *arena, WM_EventList *events, WM_EventKind kind, MAC_WM_Window *window)
{
  WM_Event *event = wm_event_list_push_new(arena, events, kind);
  event->window = mac_wm_handle_from_window(window);
  event->modifiers = wm_get_modifiers();
  return event;
}

internal MAC_WM_Window *
mac_wm_window_alloc(void)
{
  MAC_WM_Window *result = mac_wm_state->free_window;
  if(result != 0)
  {
    SLLStackPop(mac_wm_state->free_window);
  }
  else
  {
    result = push_array_no_zero(mac_wm_state->arena, MAC_WM_Window, 1);
  }
  MemoryZeroStruct(result);
  DLLPushBack(mac_wm_state->first_window, mac_wm_state->last_window, result);
  return result;
}

internal void
mac_wm_popup_release(MAC_WM_Window *popup)
{
  MAC_WM_Window *owner = popup->owner;
  for(MAC_WM_Window **p = &owner->first_popup; *p != 0; p = &(*p)->next_popup)
  {
    if(*p == popup) { *p = popup->next_popup; break; }
  }
  [owner->ns_window removeChildWindow:popup->ns_window];
  popup->popup_view->window = 0;
  [popup->ns_window close];
  [popup->ns_window release];
  popup->ns_window = 0;
  popup->owner = 0;
  popup->facts = wm_window_facts_nil;
  SLLStackPush(mac_wm_state->free_window, popup);
}

internal void
mac_wm_window_release(MAC_WM_Window *window)
{
  while(window->first_popup != 0) { mac_wm_popup_release(window->first_popup); }
  MAC_WM_Window *focus_after_close = 0;
  if(mac_wm_state->focused_window == window)
  {
    focus_after_close = mac_wm_window_to_focus_after_close(window);
  }
  MAC_WM_ContentView *content_view = (MAC_WM_ContentView *)[window->ns_window contentView];
  content_view->window = 0;
  window->text_input = (WM_TextInput){0};
  DLLRemove(mac_wm_state->first_window, mac_wm_state->last_window, window);
  if(mac_wm_state->focused_window == window)
  {
    mac_wm_state->focused_window = 0;
  }
  [window->delegate macLiveResizeStopDisplayLink];
  // Answers what it was asking, as cancelled.
  if([window->ns_window attachedSheet] != 0)
  { [window->ns_window endSheet:[window->ns_window attachedSheet] returnCode:NSModalResponseCancel]; }
  [window->ns_window setDelegate:0];
  [window->ns_window close];
  window->ns_window = 0;
  window->delegate = 0;
  window->facts = wm_window_facts_nil;
  SLLStackPush(mac_wm_state->free_window, window);
  mac_wm_activate_window(focus_after_close);
  mac_wm_read_facts();
}

////////////////////////////////
//~ @os_hooks Main Initialization API (Implemented Per-OS)

internal B32
wm_init(CmdLine *cmdln)
{
  Arena *arena = arena_alloc();
  mac_wm_state = push_array(arena, MAC_WM_State, 1);
  mac_wm_state->arena = arena;
  mac_wm_state->gfx_info.double_click_time = 0.5f;
  mac_wm_state->gfx_info.caret_blink_time = 0.5f;
  mac_wm_state->gfx_info.default_refresh_rate = 60.f;
  mac_wm_state->gfx_info.scroll_bars_always_shown = [NSScroller preferredScrollerStyle] == NSScrollerStyleLegacy;
  mac_wm_state->chrome_mode = mac_wm_chrome_mode_from_window_decorations(1);
  mac_wm_state->menu_mode = mac_wm_menu_mode_from_native_menu_bar(0);
  mac_wm_state->menu_target = [MAC_WM_MenuTarget new];
  mac_wm_state->file_drop_arena = arena_alloc();

  [NSApplication sharedApplication];
  [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
  NSNotificationCenter *notifications = [NSNotificationCenter defaultCenter];
  [notifications addObserver:mac_wm_state->menu_target selector:@selector(menuDidBeginTracking:)
                        name:NSMenuDidBeginTrackingNotification object:0];
  [notifications addObserver:mac_wm_state->menu_target selector:@selector(menuDidEndTracking:)
                        name:NSMenuDidEndTrackingNotification object:0];
  [notifications addObserver:mac_wm_state->menu_target selector:@selector(applicationDidResignActive:)
                        name:NSApplicationDidResignActiveNotification object:NSApp];
  // AppKit holds distributed notifications back from an app that isn't active,
  // as none is behind the lock screen.
  NSDistributedNotificationCenter *distributed = [NSDistributedNotificationCenter defaultCenter];
  [distributed addObserver:mac_wm_state->menu_target selector:@selector(screenDidLock:)
                      name:@"com.apple.screenIsLocked" object:0
        suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];
  [distributed addObserver:mac_wm_state->menu_target selector:@selector(screenDidUnlock:)
                      name:@"com.apple.screenIsUnlocked" object:0
        suspensionBehavior:NSNotificationSuspensionBehaviorDeliverImmediately];
  NSNotificationCenter *workspace = [[NSWorkspace sharedWorkspace] notificationCenter];
  [workspace addObserver:mac_wm_state->menu_target selector:@selector(screensDidSleep:)
                    name:NSWorkspaceScreensDidSleepNotification object:0];
  [workspace addObserver:mac_wm_state->menu_target selector:@selector(screensDidWake:)
                    name:NSWorkspaceScreensDidWakeNotification object:0];
  [workspace addObserver:mac_wm_state->menu_target selector:@selector(sessionDidResignActive:)
                    name:NSWorkspaceSessionDidResignActiveNotification object:0];
  [workspace addObserver:mac_wm_state->menu_target selector:@selector(sessionDidBecomeActive:)
                    name:NSWorkspaceSessionDidBecomeActiveNotification object:0];
  [NSApp setDelegate:mac_wm_state->menu_target];
  [NSApp finishLaunching];
  // After finishLaunching, which installs AppKit's own handler for it.
  [[NSAppleEventManager sharedAppleEventManager] setEventHandler:mac_wm_state->menu_target
                                                     andSelector:@selector(handleQuitEvent:withReplyEvent:)
                                                   forEventClass:kCoreEventClass
                                                      andEventID:kAEQuitApplication];
  mac_wm_apply_menu_mode(mac_wm_state->menu_mode);
  return 1;
}

////////////////////////////////
//~ @os_hooks Graphics System Info (Implemented Per-OS)

internal WM_SystemInfo *
wm_get_system_info(void)
{
  return &mac_wm_state->gfx_info;
}

////////////////////////////////
//~ @os_hooks Clipboards (Implemented Per-OS)

internal void
wm_set_clipboard_text_impl(String8 string, String8 html)
{
  Temp scratch = scratch_begin(0, 0);
  NSString *ns_string = mac_wm_ns_string_from_string8(scratch.arena, string);
  NSPasteboard *pasteboard = [NSPasteboard generalPasteboard];
  [pasteboard clearContents];
  [pasteboard setString:ns_string forType:NSPasteboardTypeString];
  if(html.size != 0)
  {
    [pasteboard setString:mac_wm_ns_string_from_string8(scratch.arena, html) forType:NSPasteboardTypeHTML];
  }
  scratch_end(scratch);
}

internal String8
wm_get_clipboard_text_impl(Arena *arena)
{
  NSPasteboard *pasteboard = [NSPasteboard generalPasteboard];
  NSString *ns_string = [pasteboard stringForType:NSPasteboardTypeString];
  String8 result = {0};
  if(ns_string != 0)
  {
    char const *utf8 = [ns_string UTF8String];
    result = push_str8_copy(arena, str8_cstring((char *)utf8));
  }
  return result;
}

// Shared selection pasteboard, interoperable with Ghostty and cmux (which use
// this same named pasteboard on macOS for the middle-click selection buffer).
internal NSPasteboard *
mac_wm_selection_pasteboard(void)
{
  return [NSPasteboard pasteboardWithName:@"com.mitchellh.ghostty.selection"];
}

internal void
wm_set_selection_text(String8 string)
{
  Temp scratch = scratch_begin(0, 0);
  NSString *ns_string = mac_wm_ns_string_from_string8(scratch.arena, string);
  NSPasteboard *pasteboard = mac_wm_selection_pasteboard();
  [pasteboard clearContents];
  [pasteboard setString:ns_string forType:NSPasteboardTypeString];
  scratch_end(scratch);
}

internal String8
wm_get_selection_text(Arena *arena)
{
  NSPasteboard *pasteboard = mac_wm_selection_pasteboard();
  NSString *ns_string = [pasteboard stringForType:NSPasteboardTypeString];
  String8 result = {0};
  if(ns_string != 0)
  {
    char const *utf8 = [ns_string UTF8String];
    result = push_str8_copy(arena, str8_cstring((char *)utf8));
  }
  return result;
}

// Validated application writes use explicit destinations; no selection UI changes.
internal B32
wm_apply_clipboard_write(U32 destination, B32 clear, String8 text)
{
  if(destination > 1) { return 0; }
  NSPasteboard *pasteboard = destination == 0 ? [NSPasteboard generalPasteboard] : mac_wm_selection_pasteboard();
  NSString *string = clear ? NULL : [[NSString alloc] initWithBytes:text.str length:text.size encoding:NSUTF8StringEncoding];
  if(!clear && string == NULL) { return 0; }
  [pasteboard clearContents];
  B32 result = clear || [pasteboard setString:string forType:NSPasteboardTypeString];
  [string release];
  return result;
}

////////////////////////////////
//~ @os_hooks Windows (Implemented Per-OS)

internal WM_Window
wm_window_open(Rng2F32 rect, WM_WindowFlags flags, String8 title)
{
  MAC_WM_Window *window = mac_wm_window_alloc();
  Vec2F32 dim = dim_2f32(rect);
  NSRect ns_rect = NSMakeRect(rect.x0, rect.y0, dim.x, dim.y);
  B32 custom_border = !!(flags & WM_WindowFlag_CustomBorder);
  MAC_WM_ChromeMode chrome_mode = mac_wm_state->chrome_mode;
  NSUInteger style_mask = (NSWindowStyleMaskTitled |
                           NSWindowStyleMaskClosable |
                           NSWindowStyleMaskMiniaturizable |
                           NSWindowStyleMaskResizable);
  if(custom_border)
  {
    style_mask |= NSWindowStyleMaskFullSizeContentView;
  }
  window->ns_window = [[MAC_WM_NSWindow alloc] initWithContentRect:ns_rect
                                                           styleMask:style_mask
                                                             backing:NSBackingStoreBuffered
                                                               defer:NO];
  window->chrome_mode = chrome_mode;
  window->custom_border = custom_border;
  window->delegate = [MAC_WM_WindowDelegate new];
  window->delegate->window = window;
  MAC_WM_ContentView *content_view = [[MAC_WM_ContentView alloc] initWithFrame:[[window->ns_window contentView] frame]];
  content_view->window = window;
  [window->ns_window setContentView:content_view];
  [content_view registerForDraggedTypes:@[NSPasteboardTypeFileURL, NSURLPboardType, NSFilenamesPboardType]];
  [content_view release];
  mac_wm_add_touch_recognizer(window->ns_window);
  [window->ns_window setDelegate:window->delegate];
  [window->ns_window setReleasedWhenClosed:NO];
  [window->ns_window setAcceptsMouseMovedEvents:YES];
  if(custom_border)
  {
    // non-movable so the OS never auto-moves on a titlebar-region drag (which
    // steals drags from in-window tab strips); we drag bare title-bar areas
    // ourselves (see the mouse handlers).
    [window->ns_window setMovable:NO];
  }
  mac_wm_apply_chrome_mode_to_window(window, chrome_mode);
  wm_window_set_title(mac_wm_handle_from_window(window), title);
  mac_wm_read_window_facts(window);
  return mac_wm_handle_from_window(window);
}

internal void
wm_window_close(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0 && window->owner != 0)
  {
    mac_wm_popup_release(window);
  }
  else if(window != 0)
  {
    mac_wm_window_release(window);
  }
}

internal void
wm_window_set_title(WM_Window handle, String8 title)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    Temp scratch = scratch_begin(0, 0);
    NSString *ns_title = mac_wm_ns_string_from_string8(scratch.arena, title);
    [window->ns_window setTitle:ns_title];
    scratch_end(scratch);
  }
}

internal void
wm_window_first_paint(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    mac_wm_set_focused_window(window);
    [window->ns_window makeKeyAndOrderFront:0];
    [NSApp activateIgnoringOtherApps:YES];
    mac_wm_read_facts();
  }
}

internal B32
wm_window_focus(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    mac_wm_set_focused_window(window);
    [window->ns_window makeKeyAndOrderFront:0];
    mac_wm_read_facts();
  }
  return window != 0;
}

internal B32
wm_window_set_fullscreen(WM_Window handle, B32 fullscreen)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0 && mac_wm_window_is_fullscreen(window) != fullscreen)
  {
    // NOTE: -[NSWindow toggleFullScreen:] drives the enter/exit transition
    // synchronously and posts NSWindowDidEndLiveResizeNotification before it
    // returns. The window delegate handles that notification by re-entering the
    // application frame hook (update_live()). On the project-restoration path this
    // call originates from inside the frame hook itself, so the re-entry would
    // recurse back into window creation/fullscreen restoration without bound and
    // overflow the stack. Suppress re-entrant frame execution while the toggle
    // runs; the transition completes asynchronously and is serviced by the next
    // normal frame.
    B32 prev_suppress = mac_wm_state->suppress_reentrant_frame;
    mac_wm_state->suppress_reentrant_frame = 1;
    [window->ns_window toggleFullScreen:0];
    mac_wm_state->suppress_reentrant_frame = prev_suppress;
    mac_wm_read_facts();
  }
  return window != 0;
}

internal B32
wm_window_set_maximized(WM_Window handle, B32 maximized)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0 && [window->ns_window isZoomed] != maximized)
  {
    [window->ns_window zoom:0];
    mac_wm_read_facts();
  }
  return window != 0;
}

internal B32
wm_window_set_minimized(WM_Window handle, B32 minimized)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    if(minimized) { [window->ns_window miniaturize:0]; }
    else { [window->ns_window deminiaturize:0]; }
    mac_wm_read_facts();
  }
  return window != 0;
}

internal B32
wm_window_set_monitor(WM_Window handle, WM_Monitor monitor)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  NSScreen *screen = (NSScreen *)monitor.u64[0];
  if(window != 0 && screen != 0)
  {
    Vec2F32 window_size = dim_2f32(mac_wm_rect_from_ns_rect([window->ns_window frame]));
    NSRect work_area = [screen visibleFrame];
    NSRect frame = NSMakeRect(work_area.origin.x + work_area.size.width/2 - window_size.x/2,
                              work_area.origin.y + work_area.size.height/2 - window_size.y/2,
                              window_size.x,
                              window_size.y);
    [window->ns_window setFrame:frame display:YES];
    mac_wm_read_facts();
  }
  return window != 0 && screen != 0;
}

internal void
wm_window_clear_custom_border_data(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    window->custom_border_title_thickness = 0;
    window->custom_border_edge_thickness = 0;
    window->title_bar_client_area_count = 0;
  }
}

internal void
wm_window_push_custom_title_bar(WM_Window handle, F32 thickness)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    window->custom_border_title_thickness = thickness;
  }
}

internal void
wm_window_push_custom_edges(WM_Window handle, F32 thickness)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    window->custom_border_edge_thickness = thickness;
  }
}

internal void
wm_window_push_custom_title_bar_client_area(WM_Window handle, Rng2F32 rect)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0 && window->title_bar_client_area_count < MAC_WM_TITLE_BAR_CLIENT_AREA_CAP)
  {
    window->title_bar_client_areas[window->title_bar_client_area_count] = rect;
    window->title_bar_client_area_count += 1;
  }
}

internal WM_WindowFacts *
wm_window_facts(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  return window != 0 ? &window->facts : &wm_window_facts_nil;
}

// A window's view is its content view, a MAC_WM_ContentView, which AccessKit
// subclasses to answer for the window (docs/accessibility.md). Nothing may
// observe the view with key-value observing before AccessKit subclasses it:
// its adapter panics on a view so observed, which aborts the app across the
// FFI.
internal WM_NativeSurface
wm_native_surface(WM_Window handle)
{
  WM_NativeSurface result = {WM_NativeSurfaceKind_Cocoa};
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window != 0)
  {
    result.cocoa.view = window->popup_view != 0 ? (void *)window->popup_view : (void *)[window->ns_window contentView];
    result.cocoa.popup = window->owner != 0;
  }
  return result;
}

// Nothing to tell the window manager once a frame is presented.
internal void
wm_window_presented(WM_Window handle)
{
}

// Masks the popup's blur view to its blurred shape, in the popup's own
// coordinates (AppKit's run up from the bottom).
internal void
mac_wm_popup_apply_blur(MAC_WM_Window *popup)
{
  Rng2F32 blur = popup->popup_blur_rect;
  Vec2F32 dim = dim_2f32(popup->popup_rect);
  if(blur.x1 <= blur.x0 || blur.y1 <= blur.y0 || dim.x <= 0 || dim.y <= 0)
  {
    [popup->popup_blur setMaskImage:0];
    [popup->popup_blur setHidden:YES];
    return;
  }
  NSRect shape = NSMakeRect(blur.x0 - popup->popup_rect.x0, popup->popup_rect.y1 - blur.y1,
                            blur.x1 - blur.x0, blur.y1 - blur.y0);
  CGFloat radius = popup->popup_blur_radius;
  NSImage *mask = [NSImage imageWithSize:NSMakeSize(dim.x, dim.y) flipped:NO drawingHandler:^BOOL(NSRect dst) {
    [[NSColor blackColor] setFill];
    [[NSBezierPath bezierPathWithRoundedRect:shape xRadius:radius yRadius:radius] fill];
    return YES;
  }];
  [popup->popup_blur setMaskImage:mask];
  [popup->popup_blur setHidden:NO];
}

internal B32
mac_wm_popup_takes_pointer_at(MAC_WM_Window *popup, NSPoint screen_point)
{
  if(popup == 0 || popup->owner == 0 || popup->popup_layer == WM_PopupLayer_Tooltip) { return 0; }
  if(popup->popup_input_count == 0) { return 1; }
  NSPoint in_owner = [popup->owner->ns_window convertPointFromScreen:screen_point];
  Vec2F32 pos = mac_wm_client_pos_from_ns_point(popup->owner, in_owner);
  B32 result = 0;
  for(U64 i = 0; i < popup->popup_input_count && !result; i++) { result = contains_2f32(popup->popup_input[i], pos); }
  return result;
}

// The window server passes a click through only where a window's pixels are
// fully transparent or it ignores mouse events. A part's shadow isn't, so a
// popup ignores mouse events while the pointer is off its parts, and takes
// them again once it is on one.
internal void
mac_wm_popup_follow_pointer(MAC_WM_Window *popup, NSPoint screen_point)
{
  B32 ignore = !mac_wm_popup_takes_pointer_at(popup, screen_point);
  if((B32)[popup->ns_window ignoresMouseEvents] != ignore) { [popup->ns_window setIgnoresMouseEvents:ignore ? YES : NO]; }
}

internal void
mac_wm_popups_follow_pointer(void)
{
  NSPoint at = [NSEvent mouseLocation];
  for(MAC_WM_Window *window = mac_wm_state->first_window; window != 0; window = window->next)
  {
    for(MAC_WM_Window *popup = window->first_popup; popup != 0; popup = popup->next_popup)
    {
      if(popup->popup_layer != WM_PopupLayer_Tooltip) { mac_wm_popup_follow_pointer(popup, at); }
    }
  }
}

internal WM_Window
wm_window_popup_open(WM_Window owner_handle, U32 layer)
{
  MAC_WM_Window *owner = mac_wm_window_from_handle(owner_handle);
  if(owner == 0 || owner->owner != 0) { return wm_window_zero(); }
  MAC_WM_Window *popup = mac_wm_state->free_window;
  if(popup != 0) { SLLStackPop(mac_wm_state->free_window); }
  else { popup = push_array_no_zero(mac_wm_state->arena, MAC_WM_Window, 1); }
  MemoryZeroStruct(popup);
  popup->owner = owner;
  popup->popup_layer = layer;
  popup->next_popup = owner->first_popup;
  owner->first_popup = popup;
  // Borderless panels never become key, so the owner keeps the keyboard.
  NSPanel *panel = [[NSPanel alloc] initWithContentRect:NSMakeRect(0, 0, 16, 16)
                                              styleMask:(NSWindowStyleMaskBorderless|NSWindowStyleMaskNonactivatingPanel)
                                                backing:NSBackingStoreBuffered
                                                  defer:NO];
  [panel setReleasedWhenClosed:NO];
  [panel setOpaque:NO];
  // Not clearColor: AppKit keeps repainting a window with that background.
  [panel setBackgroundColor:[NSColor colorWithCalibratedWhite:0 alpha:0.001]];
  [panel setHasShadow:NO];
  // A card is a child window at the owner's level: above the owner, below
  // other apps. Menus and tooltips float over everything while the app is
  // active, like the system's menus.
  if(layer == WM_PopupLayer_Card)
  {
    [panel setLevel:NSNormalWindowLevel];
    [panel setHidesOnDeactivate:NO];
  }
  else
  {
    [panel setLevel:NSPopUpMenuWindowLevel + (layer == WM_PopupLayer_Tooltip ? 1 : 0)];
    [panel setHidesOnDeactivate:YES];
  }
  [panel setAcceptsMouseMovedEvents:YES];
  // A tooltip takes no input. Its window sits under the pointer it follows,
  // and past the owner's edge it would keep clicks from the app below.
  if(layer == WM_PopupLayer_Tooltip) { [panel setIgnoresMouseEvents:YES]; }
  // Menus and cards follow the pointer wherever it is: over another app (the
  // global monitor) as well as over Wheelhouse (the local one). Moves only:
  // a drag stays with the window it started in.
  else if(!mac_wm_state->popup_pointer_monitored)
  {
    mac_wm_state->popup_pointer_monitored = 1;
    [[NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskMouseMoved handler:^NSEvent *(NSEvent *event) {
      mac_wm_popups_follow_pointer();
      return event;
    }] retain];
    [[NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskMouseMoved handler:^(NSEvent *event) {
      mac_wm_popups_follow_pointer();
    }] retain];
  }
  [panel setBecomesKeyOnlyIfNeeded:YES];
  // The blur view stays active although the popup is never key, as the
  // system's menus do; its mask keeps it to the blurred parts' shape.
  NSVisualEffectView *blur = [[NSVisualEffectView alloc] initWithFrame:NSMakeRect(0, 0, 16, 16)];
  [blur setMaterial:NSVisualEffectMaterialMenu];
  [blur setBlendingMode:NSVisualEffectBlendingModeBehindWindow];
  [blur setState:NSVisualEffectStateActive];
  [blur setAutoresizingMask:(NSViewWidthSizable|NSViewHeightSizable)];
  MAC_WM_ContentView *content_view = [[MAC_WM_ContentView alloc] initWithFrame:NSMakeRect(0, 0, 16, 16)];
  [content_view setAutoresizingMask:(NSViewWidthSizable|NSViewHeightSizable)];
  content_view->window = popup;
  // The view drawn into sits over the blur view, not inside it: the blur's
  // mask, fade and hiding would clip, fade and hide it too, shadows and all.
  NSView *container = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 16, 16)];
  [container setAutoresizesSubviews:YES];
  [container addSubview:blur];
  [container addSubview:content_view positioned:NSWindowAbove relativeTo:blur];
  [panel setContentView:container];
  mac_wm_add_touch_recognizer(panel);
  [container release];
  [content_view release];
  [blur release];
  popup->popup_blur = blur;
  popup->popup_view = content_view;
  popup->ns_window = panel;
  mac_wm_popup_apply_blur(popup);
  mac_wm_read_window_facts(popup);
  return mac_wm_handle_from_window(popup);
}

internal B32
wm_window_popup_place(WM_Window popup_handle, B32 shown, Rng2F32 rect, Rng2F32 anchor, U32 adjust)
{
  // The UI places popups inside wm_window_popup_bounds itself, so the rect
  // is taken as is: the anchor and adjustments are for window managers that
  // place popups themselves (Wayland).
  MAC_WM_Window *popup = mac_wm_window_from_handle(popup_handle);
  if(popup == 0 || popup->owner == 0) { return 0; }
  MAC_WM_Window *owner = popup->owner;
  NSWindow *ns_popup = popup->ns_window;
  if(shown)
  {
    // Client coordinates run down from the content view's top.
    NSView *owner_view = [owner->ns_window contentView];
    F32 owner_h = (F32)[owner_view bounds].size.height;
    Vec2F32 dim = dim_2f32(rect);
    NSRect in_window = NSMakeRect(rect.x0, owner_h - rect.y1, dim.x, dim.y);
    NSRect on_screen = [owner->ns_window convertRectToScreen:in_window];
    if(!NSEqualRects([ns_popup frame], on_screen)) { [ns_popup setFrame:on_screen display:NO]; }
    if(!NSEqualRects(NSMakeRect(popup->popup_rect.x0, popup->popup_rect.y0, dim_2f32(popup->popup_rect).x, dim_2f32(popup->popup_rect).y),
                     NSMakeRect(rect.x0, rect.y0, dim.x, dim.y)))
    {
      popup->popup_rect = rect;
      mac_wm_popup_apply_blur(popup);
    }
    if(![ns_popup isVisible] || [ns_popup parentWindow] != owner->ns_window)
    {
      [owner->ns_window addChildWindow:ns_popup ordered:NSWindowAbove];
      [ns_popup orderFront:0];
    }
  }
  else if([ns_popup isVisible])
  {
    [owner->ns_window removeChildWindow:ns_popup];
    [ns_popup orderOut:0];
  }
  mac_wm_read_window_facts(popup);
  return 1;
}

internal Rng2F32
wm_window_popup_rect(WM_Window popup_handle)
{
  MAC_WM_Window *popup = mac_wm_window_from_handle(popup_handle);
  return popup != 0 ? popup->popup_rect : r2f32p(0, 0, 0, 0);
}

internal B32
wm_window_popup_blur(WM_Window popup_handle, Rng2F32 rect, F32 radius, F32 opacity, B32 dark)
{
  MAC_WM_Window *popup = mac_wm_window_from_handle(popup_handle);
  if(popup == 0 || popup->owner == 0) { return 0; }
  if(popup->popup_blur_rect.x0 != rect.x0 || popup->popup_blur_rect.y0 != rect.y0 ||
     popup->popup_blur_rect.x1 != rect.x1 || popup->popup_blur_rect.y1 != rect.y1 ||
     popup->popup_blur_radius != radius)
  {
    popup->popup_blur_rect = rect;
    popup->popup_blur_radius = radius;
    mac_wm_popup_apply_blur(popup);
  }
  // The system's blur is tinted for its own dark or light mode, which the
  // theme needn't share.
  NSAppearanceName mode = dark ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua;
  if(![[[popup->popup_blur appearance] name] isEqualToString:mode]) { [popup->popup_blur setAppearance:[NSAppearance appearanceNamed:mode]]; }
  if([popup->popup_blur alphaValue] != opacity) { [popup->popup_blur setAlphaValue:opacity]; }
  return 1;
}

internal B32
wm_window_popup_input(WM_Window popup_handle, Rng2F32 *rects, U64 count)
{
  MAC_WM_Window *popup = mac_wm_window_from_handle(popup_handle);
  if(popup == 0 || popup->owner == 0) { return 0; }
  popup->popup_input_count = Min(count, (U64)MAC_WM_POPUP_INPUT_CAP);
  for(U64 i = 0; i < count; i++)
  {
    U64 slot = Min(i, (U64)MAC_WM_POPUP_INPUT_CAP-1);
    popup->popup_input[slot] = i > slot ? union_2f32(popup->popup_input[slot], rects[i]) : rects[i];
  }
  // The parts may have moved under a pointer that hasn't.
  if(popup->popup_layer != WM_PopupLayer_Tooltip) { mac_wm_popup_follow_pointer(popup, [NSEvent mouseLocation]); }
  return 1;
}

internal Rng2F32
wm_window_popup_bounds(WM_Window owner_handle)
{
  MAC_WM_Window *owner = mac_wm_window_from_handle(owner_handle);
  if(owner == 0) { return r2f32p(0, 0, 0, 0); }
  // The owner's screen only (the one holding most of it): a popup doesn't
  // reach onto a neighbouring display, as a system menu doesn't.
  NSScreen *screen = [owner->ns_window screen];
  if(screen == 0) { return mac_wm_rect_from_ns_rect([[owner->ns_window contentView] bounds]); }
  NSRect visible = [owner->ns_window convertRectFromScreen:[screen visibleFrame]];
  F32 owner_h = (F32)[[owner->ns_window contentView] bounds].size.height;
  Rng2F32 result = r2f32p((F32)visible.origin.x,
                          owner_h - (F32)(visible.origin.y + visible.size.height),
                          (F32)(visible.origin.x + visible.size.width),
                          owner_h - (F32)visible.origin.y);
  return result;
}

////////////////////////////////
//~ @os_hooks Monitors (Implemented Per-OS)

internal WM_MonitorArray
wm_push_monitors_array(Arena *arena)
{
  NSArray<NSScreen *> *screens = [NSScreen screens];
  WM_MonitorArray result = {0};
  result.count = (U64)[screens count];
  result.v = push_array(arena, WM_Monitor, result.count);
  for(U64 idx = 0; idx < result.count; idx += 1)
  {
    result.v[idx].u64[0] = (U64)[screens objectAtIndex:idx];
  }
  return result;
}

internal WM_Monitor
wm_primary_monitor(void)
{
  WM_Monitor result = {(U64)[NSScreen mainScreen]};
  return result;
}

internal String8
wm_name_from_monitor(Arena *arena, WM_Monitor monitor)
{
  NSScreen *screen = (NSScreen *)monitor.u64[0];
  NSString *name = screen.localizedName;
  char const *utf8 = [name UTF8String];
  String8 result = push_str8_copy(arena, str8_cstring((char *)utf8));
  return result;
}

internal Vec2F32
wm_dim_from_monitor(WM_Monitor monitor)
{
  NSScreen *screen = (NSScreen *)monitor.u64[0];
  NSRect frame = screen.frame;
  Vec2F32 result = v2f32(frame.size.width, frame.size.height);
  return result;
}

internal F32
wm_dpi_from_monitor(WM_Monitor monitor)
{
  NSScreen *screen = (NSScreen *)monitor.u64[0];
  F32 result = 96.f * (F32)screen.backingScaleFactor;
  return result;
}

////////////////////////////////
//~ @os_hooks Events (Implemented Per-OS)

// Separate presentation wakes from content/input wakes. Otherwise windows on
// different display clocks continually dirty one another, even while idle.
#define MAC_WM_FRAME_READY_SUBTYPE 1

internal B32
wm_send_frame_ready_event(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(mac_wm_window_in_live_resize(window))
  {
    [window->delegate macLiveResizeTick:0];
    return 1;
  }
  NSEvent *event = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                    location:NSZeroPoint modifierFlags:0 timestamp:0
                                windowNumber:0 context:0 subtype:MAC_WM_FRAME_READY_SUBTYPE
                                       data1:0 data2:0];
  [NSApp postEvent:event atStart:NO];
  return 1;
}

internal void
wm_send_wakeup_event(void)
{
  wm_count_wakeup();
  @autoreleasepool
  {
  NSEvent *event = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                      location:NSZeroPoint
                                 modifierFlags:0
                                     timestamp:0
                                  windowNumber:0
                                       context:0
                                       subtype:0
                                         data1:0
                                         data2:0];
  [NSApp postEvent:event atStart:NO];
  }
}

// set while a left-drag that began on a title-bar client area (tabs/buttons) is
// in progress, so its drag events aren't forwarded to AppKit (which would
// auto-move the movable window on a titlebar-region drag).
global B32 mac_wm_title_bar_client_drag = 0;

// manual window dragging for bare title-bar areas. the window is non-movable
// (so the OS never auto-moves it on a titlebar-region drag, which would steal
// drags from the in-window tab strip), so we move it ourselves here.
global B32 mac_wm_window_drag_active = 0;
global MAC_WM_Window *mac_wm_window_drag_window = 0;
global NSPoint mac_wm_window_drag_start_mouse = {0};
global NSPoint mac_wm_window_drag_start_origin = {0};

// Shared with native AppKit diagnostics; retain per-event precision/modifiers.
internal void
mac_wm_scroll_fields(WM_Event *out, NSEvent *event)
{
  out->modifiers = mac_wm_modifiers_from_ns_flags([event modifierFlags]);
  out->delta = v2f32(-(F32)[event scrollingDeltaX], -(F32)[event scrollingDeltaY]);
  out->scroll_is_precise = [event hasPreciseScrollingDeltas];
}

internal B32
mac_wm_event_is_for_sheet(NSEvent *event)
{
  NSWindow *target = [event window];
  if(target == 0) { target = [NSApp keyWindow]; }
  if([target attachedSheet] != 0) { return 1; }
  // What a panel opens over itself (a menu, a sheet of its own) counts too.
  for(NSWindow *w = target; w != 0; w = [w parentWindow]) { if([w isSheet]) { return 1; } }
  return 0;
}

internal WM_EventList
wm_get_events(Arena *arena, B32 wait)
{
  WM_EventList result = {0};
  // Read per event pump, on the main thread: it changes with the setting
  // and as a mouse comes and goes.
  mac_wm_state->gfx_info.scroll_bars_always_shown = [NSScroller preferredScrollerStyle] == NSScrollerStyleLegacy;
  U64 timeout_us = wait ? wm_take_wait_timeout_us() : 0;
  NSDate *limit = !wait ? [NSDate distantPast] :
                  timeout_us == max_U64 ? [NSDate distantFuture] :
                  [NSDate dateWithTimeIntervalSinceNow:(F64)timeout_us/1000000.0];
  B32 blocking = wait;
  if(!mac_wm_state->pumping) { mac_wm_open_text_menu(); }
  B32 was_pumping = mac_wm_state->pumping;
  mac_wm_state->pumping = 1;
  for(;;)
  {
    U64 wait_begin_us = blocking ? now_time_us() : 0;
    NSEventMask mask = !mac_wm_state->keys_held_for_frame ? NSEventMaskAny :
                       NSEventMaskAny & ~(NSEventMaskKeyDown|NSEventMaskKeyUp|NSEventMaskFlagsChanged|
                                          NSEventMaskLeftMouseDown|NSEventMaskLeftMouseUp|NSEventMaskLeftMouseDragged|
                                          NSEventMaskRightMouseDown|NSEventMaskRightMouseUp|NSEventMaskRightMouseDragged|
                                          NSEventMaskOtherMouseDown|NSEventMaskOtherMouseUp|NSEventMaskOtherMouseDragged);
    NSEvent *event = [NSApp nextEventMatchingMask:mask
                                        untilDate:limit
                                           inMode:NSDefaultRunLoopMode
                                          dequeue:YES];
    if(blocking) { result.wait_time_us += now_time_us()-wait_begin_us; blocking = 0; }
    if(event == 0)
    {
      break;
    }
    // A sheet's input is its own, and its window's goes nowhere.
    NSEventType type = [event type];
    if(type != NSEventTypeApplicationDefined && mac_wm_event_is_for_sheet(event))
    {
      [NSApp sendEvent:event];
      limit = [NSDate distantPast];
      continue;
    }
    MAC_WM_Window *window = mac_wm_window_from_ns_window([event window]);
    B32 send_to_nsapp = 1;
    if(mac_wm_event_type_should_activate_window(type))
    {
      mac_wm_activate_window(window);
    }
    // A fresh physical down recovers from a lost release after window focus or
    // lifecycle changes. Keep the latch through tracking end so its late key-up
    // cannot escape to a Kitty consumer.
    if(type == NSEventTypeKeyDown && ![event isARepeat])
    {
      B32 right = 0;
      WM_Key pressed = mac_wm_key_from_key_code([event keyCode], &right);
      if(pressed != WM_Key_Null) { mac_wm_state->menu_key_held[pressed] = 0; }
    }
    if(type == NSEventTypeKeyUp)
    {
      B32 right = 0;
      WM_Key released = mac_wm_key_from_key_code([event keyCode], &right);
      if(released != WM_Key_Null && mac_wm_state->menu_key_held[released])
      {
        mac_wm_state->menu_key_held[released] = 0;
        mac_wm_state->key_is_down[released] = 0;
        limit = [NSDate distantPast];
        continue;
      }
    }
    // AppKit owns key equivalents during native tracking, including a nested
    // event pump. Outside tracking, preserve physical keys and the #112 text gate.
    if(!wm_key_event_is_shell_owned(mac_wm_state->menu_tracking) &&
       (type == NSEventTypeKeyDown || type == NSEventTypeKeyUp || type == NSEventTypeFlagsChanged))
    {
      // A reentrant pump is outside AppKit's own tracking-loop dispatch.
      // Offer the equivalent explicitly, and never forward a handled key twice.
      B32 handled = 0;
      if(type == NSEventTypeKeyDown)
      {
        B32 right = 0;
        WM_Key pressed = mac_wm_key_from_key_code([event keyCode], &right);
        if(pressed != WM_Key_Null)
        {
          if(mac_wm_state->menu_key_held[pressed]) { limit = [NSDate distantPast]; continue; }
          mac_wm_state->menu_key_held[pressed] = 1;
        }
        handled = [[NSApp mainMenu] performKeyEquivalent:event];
      }
      if(!handled) { [NSApp sendEvent:event]; }
      limit = [NSDate distantPast];
      continue;
    }
    switch(type)
    {
      default:{}break;
      case NSEventTypeApplicationDefined:
      {
        if([event subtype] == MAC_WM_FRAME_READY_SUBTYPE) { result.frame_ready = 1; }
        else { mac_wm_push_event(arena, &result, WM_EventKind_Wakeup, window); }
      }break;
      case NSEventTypeKeyDown:
      case NSEventTypeKeyUp:
      {
        send_to_nsapp = mac_wm_event_type_should_send_to_nsapp_after_translation(type);
        B32 is_release = (type == NSEventTypeKeyUp);
        B32 right_sided = 0;
        WM_Key key = mac_wm_key_from_key_code([event keyCode], &right_sided);
        B32 types = 1;
        if(is_release && mac_wm_state->text_input_key_held[key]) { mac_wm_state->text_input_key_held[key] = 0; break; }
        if(!is_release)
        {
          B32 taken = mac_wm_text_input_key(window, event, &types);
          if(key != WM_Key_Null) { mac_wm_state->text_input_key_held[key] = taken && !mac_wm_state->key_is_down[key]; }
          if(taken) { break; }
          mac_wm_state->keys_held_for_frame = mac_wm_text_input(window) != 0;
        }
        WM_Event *wm_event = mac_wm_push_event(arena, &result, is_release ? WM_EventKind_Release : WM_EventKind_Press, window);
        wm_event->modifiers = mac_wm_modifiers_from_ns_flags([event modifierFlags]);
        wm_event->key = key;
        wm_event->right_sided = right_sided;
        wm_event->is_repeat = [event isARepeat];
        wm_event->repeat_count = 1;
        if(key != WM_Key_Null)
        {
          mac_wm_state->key_is_down[key] = !is_release;
        }
        if(key == WM_Key_Alt   && (wm_event->modifiers & WM_Modifier_Alt))   { wm_event->modifiers &= ~WM_Modifier_Alt; }
        if(key == WM_Key_Ctrl  && (wm_event->modifiers & WM_Modifier_Ctrl))  { wm_event->modifiers &= ~WM_Modifier_Ctrl; }
        if(key == WM_Key_Shift && (wm_event->modifiers & WM_Modifier_Shift)) { wm_event->modifiers &= ~WM_Modifier_Shift; }
        // Shortcut key presses must not also insert text into newly focused inputs.
        if(type == NSEventTypeKeyDown && types &&
           !([event modifierFlags] & (NSEventModifierFlagCommand|NSEventModifierFlagControl)))
        {
          WM_Event *before_text = result.last;
          mac_wm_push_text_events_from_ns_string(arena, &result, window, [event characters]);
          for(WM_Event *text = before_text ? before_text->next : result.first; text; text = text->next)
          { text->source_key = key; text->modifiers = wm_event->modifiers; }
        }
      }break;
      case NSEventTypeFlagsChanged:
      {
        send_to_nsapp = mac_wm_event_type_should_send_to_nsapp_after_translation(type);
        B32 right_sided = 0;
        WM_Key key = mac_wm_key_from_key_code([event keyCode], &right_sided);
        if([event keyCode] == 54 || [event keyCode] == 55)
        {
          WM_Event *wm_event = mac_wm_push_event(arena, &result, WM_EventKind_ModifiersChange, window);
          wm_event->modifiers = mac_wm_modifiers_from_ns_flags([event modifierFlags]);
        }
        else if(key != WM_Key_Null)
        {
          WM_Modifiers modifiers = mac_wm_modifiers_from_ns_flags([event modifierFlags]);
          B32 is_down = 0;
          if(key == WM_Key_Shift) { is_down = !!(modifiers & WM_Modifier_Shift); }
          else if(key == WM_Key_Alt) { is_down = !!(modifiers & WM_Modifier_Alt); }
          else if(key == WM_Key_Ctrl) { is_down = !!(modifiers & WM_Modifier_Ctrl); }
          if(mac_wm_state->key_is_down[key] != is_down)
          {
            WM_Event *wm_event = mac_wm_push_event(arena, &result, is_down ? WM_EventKind_Press : WM_EventKind_Release, window);
            wm_event->modifiers = modifiers;
            wm_event->key = key;
            wm_event->right_sided = right_sided;
            mac_wm_state->key_is_down[key] = is_down;
          }
        }
      }break;
      case NSEventTypeLeftMouseDown:
      case NSEventTypeLeftMouseUp:
      case NSEventTypeRightMouseDown:
      case NSEventTypeRightMouseUp:
      case NSEventTypeOtherMouseDown:
      case NSEventTypeOtherMouseUp:
      {
        B32 is_release = (type == NSEventTypeLeftMouseUp ||
                          type == NSEventTypeRightMouseUp ||
                          type == NSEventTypeOtherMouseUp);
        WM_Key key = WM_Key_Null;
        if(type == NSEventTypeLeftMouseDown || type == NSEventTypeLeftMouseUp)
        {
          key = WM_Key_LeftMouseButton;
        }
        else if(type == NSEventTypeRightMouseDown || type == NSEventTypeRightMouseUp)
        {
          key = WM_Key_RightMouseButton;
        }
        else
        {
          key = WM_Key_MiddleMouseButton;
        }
        Vec2F32 pos = mac_wm_client_pos_from_event(window, event);
        // A press on the popup is the menu's, wherever it lies over the title bar.
        B32 from_popup = (window != 0 && [event window] != 0 && [event window] != window->ns_window);
        B32 handled_by_native_title_bar_control = (window != 0 && !from_popup &&
                                                   mac_wm_window_pos_is_native_title_bar_control_area(window, pos));
        B32 handled_by_chrome = 0;
        if(window != 0 && !from_popup &&
           window->custom_border &&
           type == NSEventTypeLeftMouseDown &&
           pos.y <= window->custom_border_title_thickness &&
           !mac_wm_window_pos_is_native_title_bar_control_area(window, pos) &&
           !mac_wm_window_pos_is_title_bar_client_area(window, pos))
        {
          // bare title-bar area: start a manual window drag (window is
          // non-movable so performWindowDrag/OS auto-move won't work).
          mac_wm_window_drag_active = 1;
          mac_wm_window_drag_window = window;
          mac_wm_window_drag_start_mouse = [NSEvent mouseLocation];
          mac_wm_window_drag_start_origin = [window->ns_window frame].origin;
          handled_by_chrome = 1;
          send_to_nsapp = 0;
        }
        else if(window != 0 && !from_popup &&
                window->custom_border &&
                (type == NSEventTypeLeftMouseDown || type == NSEventTypeRightMouseDown || type == NSEventTypeOtherMouseDown) &&
                pos.y <= window->custom_border_title_thickness &&
                !mac_wm_window_pos_is_native_title_bar_control_area(window, pos) &&
                mac_wm_window_pos_is_title_bar_client_area(window, pos))
        {
          // interactive title-bar UI (tabs in the title bar, chrome buttons):
          // the in-process UI handles this via the WM_Event pushed below — do
          // NOT forward to AppKit, which would auto-move the (movable) window on
          // a titlebar-region press/drag. handled_by_chrome stays 0 so the
          // WM_Event is still pushed. mark the drag so its drag events are
          // suppressed too (the press alone isn't enough — AppKit moves on the
          // forwarded LeftMouseDragged events).
          send_to_nsapp = 0;
          if(type == NSEventTypeLeftMouseDown) { mac_wm_title_bar_client_drag = 1; }
        }
        if(type == NSEventTypeLeftMouseUp)
        {
          mac_wm_title_bar_client_drag = 0;
          mac_wm_window_drag_active = 0;
          mac_wm_window_drag_window = 0;
        }
        if(!handled_by_chrome && !handled_by_native_title_bar_control)
        {
          WM_Event *wm_event = mac_wm_push_event(arena, &result, is_release ? WM_EventKind_Release : WM_EventKind_Press, window);
          wm_event->modifiers = mac_wm_modifiers_from_ns_flags([event modifierFlags]);
          wm_event->key = key;
          wm_event->pos = pos;
          mac_wm_state->key_is_down[key] = !is_release;
          mac_wm_state->keys_held_for_frame |= !is_release && mac_wm_text_input(window) != 0;
        }
      }break;
      case NSEventTypeMouseMoved:
      case NSEventTypeLeftMouseDragged:
      case NSEventTypeRightMouseDragged:
      case NSEventTypeOtherMouseDragged:
      {
        // manual window drag (window is non-movable; we move it ourselves for
        // bare title-bar drags). consumes the event — no WM_Event, no forward.
        if(type == NSEventTypeLeftMouseDragged && mac_wm_window_drag_active && mac_wm_window_drag_window != 0)
        {
          NSPoint cur = [NSEvent mouseLocation];
          NSPoint o = mac_wm_window_drag_start_origin;
          o.x += cur.x - mac_wm_window_drag_start_mouse.x;
          o.y += cur.y - mac_wm_window_drag_start_mouse.y;
          [mac_wm_window_drag_window->ns_window setFrameOrigin:o];
          send_to_nsapp = 0;
        }
        else
        {
          WM_Event *wm_event = mac_wm_push_event(arena, &result, WM_EventKind_MouseMove, window);
          wm_event->modifiers = mac_wm_modifiers_from_ns_flags([event modifierFlags]);
          wm_event->pos = mac_wm_client_pos_from_event(window, event);
          // a drag that began on a title-bar client area is the UI's (tab
          // reorder etc.) — don't forward to AppKit.
          if(type == NSEventTypeLeftMouseDragged && mac_wm_title_bar_client_drag)
          {
            send_to_nsapp = 0;
          }
        }
      }break;
      case NSEventTypeScrollWheel:
      {
        WM_Event *wm_event = mac_wm_push_event(arena, &result, WM_EventKind_Scroll, window);
        mac_wm_scroll_fields(wm_event, event);
        wm_event->pos = mac_wm_client_pos_from_event(window, event);
      }break;
      case NSEventTypeMagnify:
      {
        WM_Event *wm_event = mac_wm_push_event(arena, &result, WM_EventKind_Magnify, window);
        wm_event->modifiers = mac_wm_modifiers_from_ns_flags([event modifierFlags]);
        wm_event->delta = v2f32((F32)[event magnification], 0);
        wm_event->pos = mac_wm_client_pos_from_event(window, event);
      }break;
    }
    if(send_to_nsapp)
    {
      [NSApp sendEvent:event];
    }
    limit = [NSDate distantPast];
  }
  mac_wm_state->pumping = was_pumping;
  mac_wm_take_touches(arena, &result);
  for(MAC_WM_Window *window = mac_wm_state->first_window; window != 0; window = window->next)
  {
    if(window->close_requested)
    {
      window->close_requested = 0;
      WM_Event *event = wm_event_list_push_new(arena, &result, WM_EventKind_WindowClose);
      event->window = mac_wm_handle_from_window(window);
    }
    if(window->lose_focus_requested)
    {
      window->lose_focus_requested = 0;
      WM_Event *event = wm_event_list_push_new(arena, &result, WM_EventKind_WindowLoseFocus);
      event->window = mac_wm_handle_from_window(window);
    }
  }
  // Queue cancellation before any command selected by the tracking loop.
  if(mac_wm_state->menu_opened)
  {
    mac_wm_state->menu_opened = 0;
    wm_event_list_push_new(arena, &result, WM_EventKind_MenuOpen);
  }
  for(MAC_WM_MenuCommandNode *node = mac_wm_state->first_pending_menu_command, *next = 0;
      node != 0;
      node = next)
  {
    next = node->next;
    WM_Event *event = wm_event_list_push_new(arena, &result, WM_EventKind_MenuCommand);
    event->window = node->window;
    event->string = push_str8_copy(arena, node->command_name);
    event->pos = node->pos;
    mac_wm_state->keys_held_for_frame |= mac_wm_text_input(mac_wm_window_from_handle(node->window)) != 0;
    SLLStackPush(mac_wm_state->free_menu_command_node, node);
  }
  mac_wm_state->first_pending_menu_command = 0;
  mac_wm_state->last_pending_menu_command = 0;
  for(MAC_WM_FileDropNode *node = mac_wm_state->first_pending_file_drop, *next = 0;
      node != 0;
      node = next)
  {
    next = node->next;
    WM_Event *event = wm_event_list_push_new(arena, &result, WM_EventKind_FileDrop);
    event->window = node->window;
    event->pos = node->pos;
    event->strings = str8_list_copy(arena, &node->paths);
    SLLStackPush(mac_wm_state->free_file_drop_node, node);
  }
  mac_wm_state->first_pending_file_drop = 0;
  mac_wm_state->last_pending_file_drop = 0;
  arena_clear(mac_wm_state->file_drop_arena);
  mac_wm_read_facts();
  return result;
}

internal WM_Modifiers
wm_get_modifiers(void)
{
  NSEventModifierFlags flags = [NSEvent modifierFlags];
  WM_Modifiers result = mac_wm_modifiers_from_ns_flags(flags);
  return result;
}

internal B32
wm_key_is_down(WM_Key key)
{
  B32 result = 0;
  if(key < WM_Key_COUNT)
  {
    result = mac_wm_state->key_is_down[key];
  }
  return result;
}

internal Vec2F32
wm_mouse_from_window(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  Vec2F32 result = {0};
  if(window != 0)
  {
    NSPoint point = [window->ns_window mouseLocationOutsideOfEventStream];
    result = mac_wm_client_pos_from_ns_point(window, point);
  }
  return result;
}

////////////////////////////////
//~ @os_hooks Application Menu (Implemented Per-OS)

internal NSString *
mac_wm_persistent_ns_string_from_string8(String8 string)
{
  NSString *result = [[NSString alloc] initWithBytes:string.str length:string.size encoding:NSUTF8StringEncoding];
  return result;
}

internal NSString *
mac_wm_app_menu_title(void)
{
  NSString *result = [mac_wm_persistent_ns_string_from_string8(str8_lit(BUILD_TITLE)) autorelease];
  return result;
}

internal void
mac_wm_set_minimal_main_menu(void)
{
  WM_MenuArray menus = {0};
  wm_set_main_menu(menus);
}

internal void
mac_wm_apply_menu_mode(MAC_WM_MenuMode mode)
{
  if(mac_wm_state != 0)
  {
    mac_wm_state->menu_mode = mode;
    if(mode == MAC_WM_MenuMode_PerWindow)
    {
      mac_wm_set_minimal_main_menu();
    }
  }
}

// Adapted from RAD c4895d6a, reviewed at bfbefb3c (MIT).
internal NSMenuItem *
mac_wm_menu_item(WM_MenuItem *item)
{
  U32 codepoint = wm_menu_codepoint_from_key(item->shortcut_key);
  Assert(codepoint <= 0xffff);
  // Canonicalize shifted ASCII letters. AppKit can advertise lowercase+Shift,
  // but queued key-equivalent matching needs the uppercase equivalent instead.
  B32 shifted_letter = ((item->shortcut_modifiers & WM_Modifier_Shift) &&
                        'a' <= codepoint && codepoint <= 'z');
  if(shifted_letter) { codepoint += 'A' - 'a'; }
  unichar character = (unichar)codepoint;
  NSString *equivalent = codepoint ? [NSString stringWithCharacters:&character length:1] : @"";
  NSString *label = [mac_wm_persistent_ns_string_from_string8(item->label) autorelease];
  NSString *command = [mac_wm_persistent_ns_string_from_string8(item->command_name) autorelease];
  NSMenuItem *result = [[[NSMenuItem alloc] initWithTitle:label action:@selector(menuItemSelected:)
                                         keyEquivalent:equivalent] autorelease];
  NSEventModifierFlags modifiers = 0;
  if(item->shortcut_modifiers & WM_Modifier_Ctrl)  {modifiers |= NSEventModifierFlagControl;}
  if(item->shortcut_modifiers & WM_Modifier_Super)   {modifiers |= NSEventModifierFlagCommand;}
  if((item->shortcut_modifiers & WM_Modifier_Shift) && !shifted_letter) {modifiers |= NSEventModifierFlagShift;}
  if(item->shortcut_modifiers & WM_Modifier_Alt)   {modifiers |= NSEventModifierFlagOption;}
  [result setKeyEquivalentModifierMask:modifiers];
  [result setTarget:mac_wm_state->menu_target];
  [result setRepresentedObject:command];
  [result setEnabled:!item->disabled];
  return result;
}

internal B32
wm_set_main_menu(WM_MenuArray menu_array)
{
  @autoreleasepool
  {
    // Wheelhouse's binding configuration also supplies the native menu equivalents.
    [NSMenuItem setUsesUserKeyEquivalents:NO];
    NSMenu *main_menu = [[[NSMenu alloc] initWithTitle:@""] autorelease];
    [main_menu setAutoenablesItems:NO];
    NSMenuItem *app_menu_item = [[[NSMenuItem alloc] initWithTitle:@"" action:0 keyEquivalent:@""] autorelease];
    NSMenu *app_menu = [[[NSMenu alloc] initWithTitle:mac_wm_app_menu_title()] autorelease];
    [app_menu setDelegate:mac_wm_state->menu_target];
    WM_MenuItem quit = {WM_MenuItemKind_Command, str8_lit("Quit " BUILD_TITLE), str8_lit("exit")};
    for(U64 menu_idx = 0; menu_idx < menu_array.count; menu_idx += 1)
    {
      WM_Menu *menu = &menu_array.menus[menu_idx];
      for(U64 item_idx = 0; item_idx < menu->item_count; item_idx += 1)
      {
        WM_MenuItem *item = &menu->items[item_idx];
        if(str8_match(item->command_name, quit.command_name, 0))
        {
          quit.shortcut_key = item->shortcut_key;
          quit.shortcut_modifiers = item->shortcut_modifiers;
        }
      }
    }
    [app_menu addItem:mac_wm_menu_item(&quit)];
    [main_menu addItem:app_menu_item];
    [main_menu setSubmenu:app_menu forItem:app_menu_item];
    if(mac_wm_state->menu_mode == MAC_WM_MenuMode_Native)
    {
      for(U64 menu_idx = 0; menu_idx < menu_array.count; menu_idx += 1)
      {
        WM_Menu *menu = &menu_array.menus[menu_idx];
        NSString *menu_label = [mac_wm_persistent_ns_string_from_string8(menu->label) autorelease];
        NSMenuItem *menu_item = [[[NSMenuItem alloc] initWithTitle:menu_label action:0 keyEquivalent:@""] autorelease];
        NSMenu *submenu = [[[NSMenu alloc] initWithTitle:menu_label] autorelease];
        [submenu setDelegate:mac_wm_state->menu_target];
        [submenu setAutoenablesItems:NO];
        [main_menu addItem:menu_item];
        [main_menu setSubmenu:submenu forItem:menu_item];

        for(U64 item_idx = 0; item_idx < menu->item_count; item_idx += 1)
        {
          WM_MenuItem *item = &menu->items[item_idx];
          switch(item->kind)
          {
            default:{}break;
            case WM_MenuItemKind_Separator:
            {
              [submenu addItem:[NSMenuItem separatorItem]];
            }break;
            case WM_MenuItemKind_Command:
            {
              if(!str8_match(item->command_name, quit.command_name, 0))
              {
                [submenu addItem:mac_wm_menu_item(item)];
              }
            }break;
          }
        }
      }

    }
    if(mac_wm_state->menu_tracking)
    {
      // Keep the installed menu stable through AppKit's tracking loop. The most
      // recent config snapshot replaces any earlier deferred snapshot.
      [mac_wm_state->pending_main_menu release];
      mac_wm_state->pending_main_menu = [main_menu retain];
    }
    else
    {
      [NSApp setMainMenu:main_menu];
    }
  }
  return 1;
}

internal B32
wm_application_menu_bar_is_native(void)
{
  B32 result = (mac_wm_state->menu_mode == MAC_WM_MenuMode_Native);
  return result;
}

internal B32
wm_set_application_icon(Vec2S32 dim, U8 *rgba)
{
  return 0;
}

internal B32
wm_set_preferred_window_decorations(B32 enabled)
{
  if(mac_wm_state != 0)
  {
    MAC_WM_ChromeMode mode = mac_wm_chrome_mode_from_window_decorations(enabled);
    if(mac_wm_state->chrome_mode != mode)
    {
      mac_wm_state->chrome_mode = mode;
      for(MAC_WM_Window *window = mac_wm_state->first_window; window != 0; window = window->next)
      {
        mac_wm_apply_chrome_mode_to_window(window, mode);
      }
      mac_wm_read_facts();
    }
  }
  return 1;
}

internal B32
wm_set_preferred_native_menu_bar(B32 enabled)
{
  if(mac_wm_state != 0)
  {
    MAC_WM_MenuMode mode = mac_wm_menu_mode_from_native_menu_bar(enabled);
    if(mac_wm_state->menu_mode != mode)
    {
      mac_wm_apply_menu_mode(mode);
    }
  }
  return 1;
}

////////////////////////////////
//~ @os_hooks Cursors (Implemented Per-OS)

internal void
wm_set_cursor(WM_Cursor cursor)
{
  NSCursor *ns_cursor = [NSCursor arrowCursor];
  switch(cursor)
  {
    default:{}break;
    case WM_Cursor_Pointer:{ns_cursor = [NSCursor arrowCursor];}break;
    case WM_Cursor_IBar:{ns_cursor = [NSCursor IBeamCursor];}break;
    case WM_Cursor_LeftRight:{ns_cursor = [NSCursor resizeLeftRightCursor];}break;
    case WM_Cursor_UpDown:{ns_cursor = [NSCursor resizeUpDownCursor];}break;
    case WM_Cursor_HandPoint:{ns_cursor = [NSCursor pointingHandCursor];}break;
    case WM_Cursor_Disabled:{ns_cursor = [NSCursor operationNotAllowedCursor];}break;
    case WM_Cursor_DownRight:
    case WM_Cursor_UpRight:
    case WM_Cursor_UpDownLeftRight:{ns_cursor = [NSCursor arrowCursor];}break;
  }
  [ns_cursor set];
}

////////////////////////////////
//~ @os_hooks Native User-Facing Graphical Messages (Implemented Per-OS)

internal void
wm_graphical_message(B32 error, String8 title, String8 message)
{
  Temp scratch = scratch_begin(0, 0);
  NSAlert *alert = [NSAlert new];
  [alert setMessageText:mac_wm_ns_string_from_string8(scratch.arena, title)];
  [alert setInformativeText:mac_wm_ns_string_from_string8(scratch.arena, message)];
  [alert runModal];
  mac_wm_read_facts();
  scratch_end(scratch);
}

// A sheet, so its window takes no input until it is answered. A window holds
// one at a time; without a window there is nothing to hang it from.
internal NSWindow *
mac_wm_sheet_parent(WM_Window handle)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  NSWindow *result = window != 0 ? window->ns_window : 0;
  return [result attachedSheet] == 0 ? result : 0;
}

internal U64
wm_request_message(WM_Window window, B32 error, String8 title, String8 message)
{
  NSWindow *parent = mac_wm_sheet_parent(window);
  if(parent == 0) { return 0; }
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
wm_request_file(WM_Window window, String8 initial_path)
{
  NSWindow *parent = mac_wm_sheet_parent(window);
  if(parent == 0) { return 0; }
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

////////////////////////////////
//~ @os_hooks Shell Operations

internal B32
wm_show_in_filesystem_ui(String8 path)
{
  Temp scratch = scratch_begin(0, 0);
  NSString *ns_path = mac_wm_ns_string_from_string8(scratch.arena, path);
  NSURL *url = [NSURL fileURLWithPath:ns_path];
  [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[url]];
  scratch_end(scratch);
  return 1;
}

internal B32
wm_open_in_browser(String8 url)
{
  Temp scratch = scratch_begin(0, 0);
  NSString *ns_url = mac_wm_ns_string_from_string8(scratch.arena, url);
  NSURL *destination = [NSURL URLWithString:ns_url];
  if(destination != 0) { [[NSWorkspace sharedWorkspace] openURL:destination]; }
  scratch_end(scratch);
  return 1;
}

internal void
mac_wm_share_text(WM_Window handle, String8 text)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(window == 0) { return; }
  Temp scratch = scratch_begin(0, 0);
  NSView *view = [window->ns_window contentView];
  NSPoint at = [view convertPoint:[window->ns_window mouseLocationOutsideOfEventStream] fromView:nil];
  NSString *shared = mac_wm_ns_string_from_string8(scratch.arena, text);
  // Its menu stays open after this returns.
  local_persist NSSharingServicePicker *picker = 0;
  [picker release];
  picker = [[NSSharingServicePicker alloc] initWithItems:@[shared]];
  [shared release];
  [picker showRelativeToRect:NSMakeRect(at.x, at.y, 1, 1) ofView:view preferredEdge:NSRectEdgeMinY];
  scratch_end(scratch);
}

internal B32
wm_quit_finished(void)
{
  if(mac_wm_state != 0 && mac_wm_state->quit_suspension != 0)
  {
    // Sends the suspended quit event's reply now; no event pump is needed.
    [[NSAppleEventManager sharedAppleEventManager] resumeWithSuspensionID:mac_wm_state->quit_suspension];
    mac_wm_state->quit_suspension = 0;
  }
  return 1;
}

internal B32
wm_reduce_motion(void)
{
  return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceMotion];
}

internal B32
wm_reduce_transparency(void)
{
  return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldReduceTransparency];
}

internal B32
wm_increase_contrast(void)
{
  return [[NSWorkspace sharedWorkspace] accessibilityDisplayShouldIncreaseContrast];
}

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
  if(now == mac_wm_state->on_battery) { return; }
  mac_wm_state->on_battery = now;
  wm_send_wakeup_event();
}

internal B32
wm_on_battery(void)
{
  if(!mac_wm_state->power_watched)
  {
    mac_wm_state->power_watched = 1;
    mac_wm_state->on_battery = mac_wm_battery_read();
    CFRunLoopSourceRef source = IOPSNotificationCreateRunLoopSource(mac_wm_power_changed, 0);
    if(source != 0)
    {
      CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
      CFRelease(source);
    }
  }
  return mac_wm_state->on_battery;
}
