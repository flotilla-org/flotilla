// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// UIKit owns the process: UIApplicationMain never returns. Once the scene has
// its view, Wheelhouse's own loop runs on the main thread inside a run loop
// callout and pumps the run loop from wm_get_events, as it pumps AppKit's.

////////////////////////////////
//~ Helpers

internal IOS_WM_Window *
ios_wm_window_from_handle(WM_Window handle)
{
  return (IOS_WM_Window *)handle.u64[0];
}

internal B32
ios_wm_window_is_shown(WM_Window handle)
{
  IOS_WM_Window *window = ios_wm_window_from_handle(handle);
  return window != 0 && window->shown && !ios_wm_in_background;
}

internal WM_Event *
ios_wm_push_event(WM_EventKind kind)
{
  IOS_WM_EventNode *node = ios_wm_state->free_event;
  if(node != 0) { SLLStackPop(ios_wm_state->free_event); }
  else { node = push_array(ios_wm_state->arena, IOS_WM_EventNode, 1); }
  MemoryZeroStruct(node);
  node->event.kind = kind;
  node->event.window.u64[0] = (U64)ios_wm_state->first_window;
  node->event.modifiers = ios_wm_state->modifiers;
  node->event.timestamp_us = now_time_us();
  SLLQueuePush(ios_wm_state->first_event, ios_wm_state->last_event, node);
  return &node->event;
}

internal WM_Modifiers
ios_wm_modifiers_from_ui_flags(UIKeyModifierFlags flags)
{
  WM_Modifiers result = 0;
  if(flags & UIKeyModifierControl)   { result |= WM_Modifier_Ctrl; }
  if(flags & UIKeyModifierShift)     { result |= WM_Modifier_Shift; }
  if(flags & UIKeyModifierAlternate) { result |= WM_Modifier_Alt; }
  if(flags & UIKeyModifierCommand)   { result |= WM_Modifier_Super; }
  return result;
}

internal WM_Key
ios_wm_key_from_usage(UIKeyboardHIDUsage usage)
{
  read_only local_persist WM_Key letters[] =
  {
    WM_Key_A, WM_Key_B, WM_Key_C, WM_Key_D, WM_Key_E, WM_Key_F, WM_Key_G, WM_Key_H, WM_Key_I,
    WM_Key_J, WM_Key_K, WM_Key_L, WM_Key_M, WM_Key_N, WM_Key_O, WM_Key_P, WM_Key_Q, WM_Key_R,
    WM_Key_S, WM_Key_T, WM_Key_U, WM_Key_V, WM_Key_W, WM_Key_X, WM_Key_Y, WM_Key_Z,
  };
  if(UIKeyboardHIDUsageKeyboardA <= usage && usage <= UIKeyboardHIDUsageKeyboardZ) { return letters[usage - UIKeyboardHIDUsageKeyboardA]; }
  if(UIKeyboardHIDUsageKeyboard1 <= usage && usage <= UIKeyboardHIDUsageKeyboard9) { return (WM_Key)(WM_Key_1 + (usage - UIKeyboardHIDUsageKeyboard1)); }
  if(UIKeyboardHIDUsageKeyboardF1 <= usage && usage <= UIKeyboardHIDUsageKeyboardF12) { return (WM_Key)(WM_Key_F1 + (usage - UIKeyboardHIDUsageKeyboardF1)); }
  switch(usage)
  {
    default: return WM_Key_Null;
    case UIKeyboardHIDUsageKeyboard0: return WM_Key_0;
    case UIKeyboardHIDUsageKeyboardReturnOrEnter: return WM_Key_Return;
    case UIKeyboardHIDUsageKeyboardEscape: return WM_Key_Esc;
    case UIKeyboardHIDUsageKeyboardDeleteOrBackspace: return WM_Key_Backspace;
    case UIKeyboardHIDUsageKeyboardDeleteForward: return WM_Key_Delete;
    case UIKeyboardHIDUsageKeyboardTab: return WM_Key_Tab;
    case UIKeyboardHIDUsageKeyboardSpacebar: return WM_Key_Space;
    case UIKeyboardHIDUsageKeyboardHyphen: return WM_Key_Minus;
    case UIKeyboardHIDUsageKeyboardEqualSign: return WM_Key_Equal;
    case UIKeyboardHIDUsageKeyboardOpenBracket: return WM_Key_LeftBracket;
    case UIKeyboardHIDUsageKeyboardCloseBracket: return WM_Key_RightBracket;
    case UIKeyboardHIDUsageKeyboardBackslash: return WM_Key_BackSlash;
    case UIKeyboardHIDUsageKeyboardSemicolon: return WM_Key_Semicolon;
    case UIKeyboardHIDUsageKeyboardQuote: return WM_Key_Quote;
    case UIKeyboardHIDUsageKeyboardGraveAccentAndTilde: return WM_Key_Tick;
    case UIKeyboardHIDUsageKeyboardComma: return WM_Key_Comma;
    case UIKeyboardHIDUsageKeyboardPeriod: return WM_Key_Period;
    case UIKeyboardHIDUsageKeyboardSlash: return WM_Key_Slash;
    case UIKeyboardHIDUsageKeyboardHome: return WM_Key_Home;
    case UIKeyboardHIDUsageKeyboardEnd: return WM_Key_End;
    case UIKeyboardHIDUsageKeyboardPageUp: return WM_Key_PageUp;
    case UIKeyboardHIDUsageKeyboardPageDown: return WM_Key_PageDown;
    case UIKeyboardHIDUsageKeyboardLeftArrow: return WM_Key_Left;
    case UIKeyboardHIDUsageKeyboardRightArrow: return WM_Key_Right;
    case UIKeyboardHIDUsageKeyboardUpArrow: return WM_Key_Up;
    case UIKeyboardHIDUsageKeyboardDownArrow: return WM_Key_Down;
    case UIKeyboardHIDUsageKeyboardLeftControl:
    case UIKeyboardHIDUsageKeyboardRightControl: return WM_Key_Ctrl;
    case UIKeyboardHIDUsageKeyboardLeftShift:
    case UIKeyboardHIDUsageKeyboardRightShift: return WM_Key_Shift;
    case UIKeyboardHIDUsageKeyboardLeftAlt:
    case UIKeyboardHIDUsageKeyboardRightAlt: return WM_Key_Alt;
  }
}

////////////////////////////////
//~ The View

@implementation IOS_WM_View
+ (Class)layerClass { return [CAMetalLayer class]; }
- (BOOL)canBecomeFirstResponder { return YES; }

- (void)layoutSubviews
{
  [super layoutSubviews];
  // A bare wake builds no frame; the pointer moving does, at the new size.
  if(ios_wm_state != 0 && ios_wm_state->first_window != 0)
  {
    WM_Event *event = ios_wm_push_event(WM_EventKind_MouseMove);
    event->pos = v2f32(-10000, -10000);
  }
}

- (void)touches:(NSSet<UITouch *> *)touches as:(WM_TouchPhase)phase
{
  if(ios_wm_state == 0 || ios_wm_state->first_window == 0) { return; }
  for(UITouch *touch in touches)
  {
    IOS_WM_Finger *finger = 0;
    for EachElement(i, ios_wm_state->fingers)
    {
      IOS_WM_Finger *f = &ios_wm_state->fingers[i];
      if(f->touch == touch) { finger = f; break; }
      if(finger == 0 && f->touch == 0 && phase == WM_TouchPhase_Begin) { finger = f; }
    }
    if(finger == 0) { continue; }
    if(phase == WM_TouchPhase_Begin)
    {
      finger->touch = touch;
      finger->id = (ios_wm_state->touch_count += 1);
    }
    CGPoint at = [touch locationInView:self];
    F64 ago = [[NSProcessInfo processInfo] systemUptime] - [touch timestamp];
    WM_Event *event = ios_wm_push_event(WM_EventKind_Touch);
    event->pos = v2f32((F32)at.x, (F32)at.y);
    event->touch_phase = phase;
    event->finger = finger->id;
    event->timestamp_us = now_time_us() - (U64)(Clamp(0, ago, 1.0)*1000000.0);
    if(phase == WM_TouchPhase_End || phase == WM_TouchPhase_Cancel) { finger->touch = 0; }
  }
}
- (void)touchesBegan:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event { [self touches:touches as:WM_TouchPhase_Begin]; }
- (void)touchesMoved:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event { [self touches:touches as:WM_TouchPhase_Move]; }
- (void)touchesEnded:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event { [self touches:touches as:WM_TouchPhase_End]; }
- (void)touchesCancelled:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event { [self touches:touches as:WM_TouchPhase_Cancel]; }

// A hardware keyboard only. The one on screen needs text fields the system
// can read and edit, which the shell doesn't have yet.
- (void)presses:(NSSet<UIPress *> *)presses down:(B32)down
{
  if(ios_wm_state == 0 || ios_wm_state->first_window == 0) { return; }
  for(UIPress *press in presses)
  {
    UIKey *ui_key = [press key];
    if(ui_key == 0) { continue; }
    ios_wm_state->modifiers = ios_wm_modifiers_from_ui_flags([ui_key modifierFlags]);
    WM_Key key = ios_wm_key_from_usage([ui_key keyCode]);
    if(key != WM_Key_Null)
    {
      ios_wm_state->key_is_down[key] = down;
      ios_wm_push_event(down ? WM_EventKind_Press : WM_EventKind_Release)->key = key;
    }
    if(down && !(ios_wm_state->modifiers & (WM_Modifier_Super|WM_Modifier_Ctrl)))
    {
      NSString *text = [ui_key characters];
      for(NSUInteger i = 0; i < [text length]; i += 1)
      {
        UTF32Char c = [text characterAtIndex:i];
        if(CFStringIsSurrogateHighCharacter((UniChar)c) && i+1 < [text length])
        { c = CFStringGetLongCharacterForSurrogatePair((UniChar)c, [text characterAtIndex:(i += 1)]); }
        // Arrows and the like arrive named ("UIKeyInput…") or as controls.
        if(c < 0x20 || c == 0x7f || key == WM_Key_Up || key == WM_Key_Down || key == WM_Key_Left || key == WM_Key_Right || key == WM_Key_Esc) { break; }
        WM_Event *event = ios_wm_push_event(WM_EventKind_Text);
        event->character = c;
        event->source_key = key;
      }
    }
  }
}
- (void)pressesBegan:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event { [self presses:presses down:1]; }
- (void)pressesEnded:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event { [self presses:presses down:0]; }
- (void)pressesCancelled:(NSSet<UIPress *> *)presses withEvent:(UIPressesEvent *)event { [self presses:presses down:0]; }
@end

@implementation IOS_WM_ViewController
- (void)loadView
{
  UIView *root = [[UIView alloc] initWithFrame:CGRectZero];
  [root setBackgroundColor:[UIColor blackColor]];
  ios_wm_view = [[IOS_WM_View alloc] initWithFrame:CGRectZero];
  [ios_wm_view setMultipleTouchEnabled:YES];
  [ios_wm_view setTranslatesAutoresizingMaskIntoConstraints:NO];
  [root addSubview:ios_wm_view];
  UILayoutGuide *safe = [root safeAreaLayoutGuide];
  [NSLayoutConstraint activateConstraints:@[
    [[ios_wm_view topAnchor] constraintEqualToAnchor:[safe topAnchor]],
    [[ios_wm_view bottomAnchor] constraintEqualToAnchor:[safe bottomAnchor]],
    [[ios_wm_view leadingAnchor] constraintEqualToAnchor:[safe leadingAnchor]],
    [[ios_wm_view trailingAnchor] constraintEqualToAnchor:[safe trailingAnchor]],
  ]];
  [self setView:root];
  [root release];
}
- (UIStatusBarStyle)preferredStatusBarStyle { return UIStatusBarStyleLightContent; }
@end

////////////////////////////////
//~ Application and Scene

int mac_main(int argc, char **argv);
global int ios_wm_argc = 0;
global char **ios_wm_argv = 0;

@implementation IOS_WM_AppDelegate
- (BOOL)application:(UIApplication *)application didFinishLaunchingWithOptions:(NSDictionary *)options { return YES; }
@end

@implementation IOS_WM_SceneDelegate
- (void)scene:(UIScene *)scene willConnectToSession:(UISceneSession *)session options:(UISceneConnectionOptions *)options
{
  UIWindow *window = [[UIWindow alloc] initWithWindowScene:(UIWindowScene *)scene];
  IOS_WM_ViewController *controller = [[IOS_WM_ViewController alloc] init];
  [window setRootViewController:controller];
  [controller release];
  [self setWindow:window];
  [window makeKeyAndVisible];
  [window release];
  [ios_wm_view becomeFirstResponder];
  // From a timer, not a main-queue block: the loop never returns, and a block
  // that never returns would stop the main queue.
  [self performSelector:@selector(run) withObject:0 afterDelay:0];
}
- (void)run
{
  local_persist B32 running = 0;
  if(running) { return; }
  running = 1;
  exit(mac_main(ios_wm_argc, ios_wm_argv));
}
- (void)sceneDidEnterBackground:(UIScene *)scene
{
  // Drawing in the background ends the process.
  ios_wm_in_background = 1;
}
- (void)sceneWillEnterForeground:(UIScene *)scene
{
  ios_wm_in_background = 0;
  [ios_wm_view setNeedsLayout];
}
@end

int
main(int argc, char **argv)
{
  ios_wm_argc = argc;
  ios_wm_argv = argv;
  @autoreleasepool
  {
    return UIApplicationMain(argc, argv, 0, NSStringFromClass([IOS_WM_AppDelegate class]));
  }
}

////////////////////////////////
//~ @os_hooks Main Initialization, System Info (Implemented Per-OS)

internal void ios_wm_wake(void *info) {}

internal B32
wm_init(CmdLine *cmdln)
{
  Arena *arena = arena_alloc();
  ios_wm_state = push_array(arena, IOS_WM_State, 1);
  ios_wm_state->arena = arena;
  ios_wm_state->gfx_info.double_click_time = 0.5f;
  ios_wm_state->gfx_info.caret_blink_time = 0.5f;
  ios_wm_state->gfx_info.default_refresh_rate = 60.f;
  CFRunLoopSourceContext context = {0};
  context.perform = ios_wm_wake;
  ios_wm_state->wake_source = CFRunLoopSourceCreate(0, 0, &context);
  CFRunLoopAddSource(CFRunLoopGetMain(), ios_wm_state->wake_source, kCFRunLoopCommonModes);
  return ios_wm_view != 0;
}

internal WM_SystemInfo *wm_get_system_info(void) { return &ios_wm_state->gfx_info; }

////////////////////////////////
//~ @os_hooks Clipboards (Implemented Per-OS)

internal void
wm_set_clipboard_text_impl(String8 string, String8 html)
{
  NSString *text = [[NSString alloc] initWithBytes:string.str length:string.size encoding:NSUTF8StringEncoding];
  if(text != 0) { [[UIPasteboard generalPasteboard] setString:text]; }
  [text release];
}

internal String8
wm_get_clipboard_text_impl(Arena *arena)
{
  NSString *text = [[UIPasteboard generalPasteboard] string];
  return text != 0 ? push_str8_copy(arena, str8_cstring((char *)[text UTF8String])) : str8_zero();
}

internal void wm_set_selection_text(String8 string) {}
internal String8 wm_get_selection_text(Arena *arena) { return str8_zero(); }

internal B32
wm_apply_clipboard_write(U32 destination, B32 clear, String8 text)
{
  if(destination != 0) { return 0; }
  wm_set_clipboard_text_impl(clear ? str8_zero() : text, str8_zero());
  return 1;
}

////////////////////////////////
//~ @os_hooks Windows (Implemented Per-OS)

internal WM_Window
wm_window_open(Rng2F32 rect, WM_WindowFlags flags, String8 title)
{
  IOS_WM_Window *window = push_array(ios_wm_state->arena, IOS_WM_Window, 1);
  window->shown = ios_wm_state->first_window == 0;
  if(window->shown) { ios_wm_state->first_window = window; }
  WM_Window result = {(U64)window};
  return result;
}

internal void wm_window_close(WM_Window handle) {}
internal void wm_window_set_title(WM_Window handle, String8 title) {}
internal void wm_set_application_icon(Vec2S32 dim, U8 *rgba) {}
internal void wm_window_first_paint(WM_Window handle) {}
internal void wm_window_focus(WM_Window handle) {}
internal B32  wm_window_is_focused(WM_Window handle) { return ios_wm_window_is_shown(handle); }
internal B32  wm_window_is_fullscreen(WM_Window handle) { return 1; }
internal void wm_window_set_fullscreen(WM_Window handle, B32 fullscreen) {}
internal B32  wm_window_is_maximized(WM_Window handle) { return 0; }
internal void wm_window_set_maximized(WM_Window handle, B32 maximized) {}
internal B32  wm_window_is_minimized(WM_Window handle) { return !ios_wm_window_is_shown(handle); }
internal void wm_window_set_minimized(WM_Window handle, B32 minimized) {}
internal void wm_window_bring_to_front(WM_Window handle) {}
internal void wm_window_set_monitor(WM_Window handle, WM_Monitor monitor) {}
internal void wm_window_clear_custom_border_data(WM_Window handle) {}
internal void wm_window_push_custom_title_bar(WM_Window handle, F32 thickness) {}
internal void wm_window_push_custom_edges(WM_Window handle, F32 thickness) {}
internal void wm_window_push_custom_title_bar_client_area(WM_Window handle, Rng2F32 rect) {}
internal B32  wm_window_should_draw_custom_title_bar_controls(WM_Window handle) { return 0; }
internal F32  wm_window_native_title_bar_left_padding(WM_Window handle) { return 0; }

internal Rng2F32
wm_client_rect_from_window(WM_Window handle)
{
  CGSize size = [ios_wm_view bounds].size;
  return r2f32p(0, 0, (F32)size.width, (F32)size.height);
}
internal Rng2F32 wm_rect_from_window(WM_Window handle) { return wm_client_rect_from_window(handle); }

internal F32
wm_backing_scale_from_window(WM_Window handle)
{
  F32 scale = (F32)[[ios_wm_view traitCollection] displayScale];
  return ClampBot(1.f, scale);
}
internal F32 wm_dpi_from_window(WM_Window handle) { return 96.f*wm_backing_scale_from_window(handle); }
internal F32 wm_layout_scale_from_window(WM_Window handle) { return 1.f; }

internal WM_NativeSurface
wm_native_surface(WM_Window handle)
{
  WM_NativeSurface result = {0};
  return result;
}
internal void wm_window_presented(WM_Window handle) {}
internal B32  wm_window_frame_ready(WM_Window handle) { return 1; }
internal B32  wm_window_frame_pending(WM_Window handle) { return 0; }

// No popups: menus and cards stay inside the window.
internal WM_Window wm_window_popup_open(WM_Window owner, U32 layer) { return wm_window_zero(); }
internal void wm_window_popup_place(WM_Window popup, B32 shown, Rng2F32 rect, Rng2F32 anchor, U32 adjust) {}
internal Rng2F32 wm_window_popup_rect(WM_Window popup) { return r2f32p(0, 0, 0, 0); }
internal void wm_window_popup_blur(WM_Window popup, Rng2F32 rect, F32 radius, F32 opacity) {}
internal void wm_window_popup_input(WM_Window popup, Rng2F32 *rects, U64 count) {}
internal Rng2F32 wm_window_popup_bounds(WM_Window owner) { return wm_client_rect_from_window(owner); }

internal WM_ExtWindow wm_focused_external_window(void) { WM_ExtWindow result = {0}; return result; }
internal void wm_focus_external_window(WM_ExtWindow handle) {}

////////////////////////////////
//~ @os_hooks Monitors (Implemented Per-OS)

internal WM_MonitorArray
wm_push_monitors_array(Arena *arena)
{
  WM_MonitorArray result = {0};
  result.count = 1;
  result.v = push_array(arena, WM_Monitor, 1);
  result.v[0] = wm_primary_monitor();
  return result;
}
internal WM_Monitor wm_primary_monitor(void) { WM_Monitor result = {1}; return result; }
internal WM_Monitor wm_monitor_from_window(WM_Window handle) { return wm_primary_monitor(); }
internal String8 wm_name_from_monitor(Arena *arena, WM_Monitor monitor) { return push_str8_copy(arena, str8_lit("Screen")); }
internal Vec2F32 wm_dim_from_monitor(WM_Monitor monitor) { return dim_2f32(wm_client_rect_from_window(wm_window_zero())); }
internal F32 wm_dpi_from_monitor(WM_Monitor monitor) { return wm_dpi_from_window(wm_window_zero()); }

////////////////////////////////
//~ @os_hooks Events (Implemented Per-OS)

internal void
ios_wm_send_frame_ready_event(void)
{
  ios_wm_state->frame_ready = 1;
}

internal void
wm_send_wakeup_event(void)
{
  wm_count_wakeup();
  if(ios_wm_state == 0) { return; }
  ins_atomic_u32_eval_assign(&ios_wm_wakeups, 1);
  CFRunLoopSourceSignal(ios_wm_state->wake_source);
  CFRunLoopWakeUp(CFRunLoopGetMain());
}

internal WM_EventList
wm_get_events(Arena *arena, B32 wait)
{
  WM_EventList result = {0};
  U64 timeout_us = wait ? wm_take_wait_timeout_us() : 0;
  U64 begin_us = now_time_us();
  // Everything already here, then sleep until something comes. UIKit moves to
  // its tracking mode while its own controls scroll.
  while(CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0, 1) == kCFRunLoopRunHandledSource) {}
  while(CFRunLoopRunInMode((CFStringRef)UITrackingRunLoopMode, 0, 1) == kCFRunLoopRunHandledSource) {}
  for(;wait && ios_wm_state->first_event == 0 && !ios_wm_state->frame_ready && !ins_atomic_u32_eval(&ios_wm_wakeups);)
  {
    U64 waited_us = now_time_us() - begin_us;
    if(waited_us >= timeout_us) { break; }
    CFTimeInterval left = timeout_us == max_U64 ? 1.0e10 : (F64)(timeout_us - waited_us)/1000000.0;
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, left, 1);
  }
  if(wait) { result.wait_time_us = now_time_us() - begin_us; }
  if(ios_wm_state->frame_ready) { ios_wm_state->frame_ready = 0; result.frame_ready = 1; }
  if(ins_atomic_u32_eval_assign(&ios_wm_wakeups, 0)) { wm_event_list_push_new(arena, &result, WM_EventKind_Wakeup); }
  for(IOS_WM_EventNode *node = ios_wm_state->first_event, *next = 0; node != 0; node = next)
  {
    next = node->next;
    WM_Event *event = wm_event_list_push_new(arena, &result, node->event.kind);
    WM_Event *event_next = event->next, *event_prev = event->prev;
    *event = node->event;
    event->next = event_next;
    event->prev = event_prev;
    SLLStackPush(ios_wm_state->free_event, node);
  }
  ios_wm_state->first_event = ios_wm_state->last_event = 0;
  return result;
}

internal WM_Modifiers wm_get_modifiers(void) { return ios_wm_state->modifiers; }
internal B32 wm_key_is_down(WM_Key key) { return key < WM_Key_COUNT && ios_wm_state->key_is_down[key]; }
// No pointer rests over a touch screen; the shell places its own under a finger.
internal Vec2F32 wm_mouse_from_window(WM_Window handle) { return v2f32(-10000, -10000); }

////////////////////////////////
//~ @os_hooks Application Menu, Cursors, Messages, Shell Operations (Implemented Per-OS)

internal void wm_set_main_menu(WM_MenuArray menu_array) {}
internal B32  wm_application_menu_bar_is_native(void) { return 0; }
internal void wm_set_preferred_window_decorations(B32 enabled) {}
internal void wm_set_preferred_native_menu_bar(B32 enabled) {}
internal void wm_set_cursor(WM_Cursor cursor) {}

internal void
wm_graphical_message(B32 error, String8 title, String8 message)
{
  fprintf(stderr, "%.*s: %.*s\n", str8_varg(title), str8_varg(message));
}
internal String8 wm_graphical_pick_file(Arena *arena, String8 initial_path) { return str8_zero(); }
internal void wm_show_in_filesystem_ui(String8 path) {}

internal void
wm_open_in_browser(String8 url)
{
  NSString *text = [[NSString alloc] initWithBytes:url.str length:url.size encoding:NSUTF8StringEncoding];
  NSURL *ns_url = text != 0 ? [NSURL URLWithString:text] : 0;
  if(ns_url != 0) { [[UIApplication sharedApplication] openURL:ns_url options:@{} completionHandler:0]; }
  [text release];
}

internal B32 wm_reduce_motion(void) { return UIAccessibilityIsReduceMotionEnabled(); }
internal B32 wm_reduce_transparency(void) { return UIAccessibilityIsReduceTransparencyEnabled(); }
internal B32 wm_increase_contrast(void) { return UIAccessibilityDarkerSystemColorsEnabled(); }
