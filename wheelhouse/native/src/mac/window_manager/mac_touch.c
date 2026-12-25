// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// Fingers on a screen, as WM_EventKind_Touch (docs/design/touch.md). AppKit
// gives direct touches to gesture recognizers alone, from macOS 27. Before
// that none come and nothing here runs.

// On now_time_us's clock: several touches come in one pump, and a glide's
// speed is in when each happened.
internal U64
mac_wm_touch_time_us(NSEvent *event)
{
  F64 ago = [[NSProcessInfo processInfo] systemUptime] - [event timestamp];
  return now_time_us() - (U64)(Clamp(0, ago, 1.0)*1000000.0);
}

internal void
mac_wm_push_touch(MAC_WM_Window *window, WM_TouchPhase phase, U64 finger, Vec2F32 pos, U64 timestamp_us)
{
  if(window == 0) { return; }
  MAC_WM_TouchNode *node = mac_wm_state->free_touch_node;
  if(node != 0) { SLLStackPop(mac_wm_state->free_touch_node); }
  else { node = push_array(mac_wm_state->arena, MAC_WM_TouchNode, 1); }
  B32 first = mac_wm_state->first_pending_touch == 0;
  node->next = 0;
  node->window = mac_wm_handle_from_window(window);
  node->phase = phase;
  node->finger = finger;
  node->pos = pos;
  node->timestamp_us = timestamp_us;
  SLLQueuePush(mac_wm_state->first_pending_touch, mac_wm_state->last_pending_touch, node);
  // AppKit may deliver them outside the pump, which would then sleep on them.
  if(first && !mac_wm_state->pumping) { wm_send_wakeup_event(); }
}

@implementation MAC_WM_TouchRecognizer
- (instancetype)init
{
  if((self = [super initWithTarget:0 action:0]))
  {
    [self setDelegate:self];
    [self setAllowedTouchTypes:NSTouchTypeMaskDirect];
  }
  return self;
}
- (void)dealloc
{
  [self forget];
  [super dealloc];
}
- (void)forget
{
  for EachElement(i, fingers)
  {
    [fingers[i].identity release];
    fingers[i].identity = 0;
  }
  dragging_window = 0;
}
- (MAC_WM_Window *)window
{
  return mac_wm_window_from_ns_window([[self view] window]);
}

//- a mouse, a trackpad and the keyboard are not its concern
- (BOOL)gestureRecognizer:(NSGestureRecognizer *)recognizer shouldAttemptToRecognizeWithEvent:(NSEvent *)event
{
  return NO;
}
- (BOOL)canBePreventedByGestureRecognizer:(NSGestureRecognizer *)other
{
  return NO;
}
// Close, minimize and zoom are AppKit's own, and take a touch themselves.
- (BOOL)gestureRecognizer:(NSGestureRecognizer *)recognizer shouldReceiveTouch:(NSTouch *)touch
{
  MAC_WM_Window *window = [self window];
  return window != 0 && !([[self view] window] == window->ns_window &&
                          mac_wm_window_pos_is_native_title_bar_control_area(window, [self posFromTouch:touch in:window]));
}

- (NSPoint)pointInWindow:(NSTouch *)touch
{
  return [[self view] convertPoint:[touch locationInView:[self view]] toView:0];
}
- (Vec2F32)posFromTouch:(NSTouch *)touch in:(MAC_WM_Window *)window
{
  NSPoint point = [self pointInWindow:touch];
  NSWindow *source = [[self view] window];
  if(source != window->ns_window)
  {
    point = [window->ns_window convertPointFromScreen:[source convertPointToScreen:point]];
  }
  return mac_wm_client_pos_from_ns_point(window, point);
}

- (void)touches:(NSEvent *)event phase:(NSTouchPhase)ns_phase as:(WM_TouchPhase)phase
{
  MAC_WM_Window *window = [self window];
  if(window == 0) { return; }
  U64 timestamp_us = mac_wm_touch_time_us(event);
  for(NSTouch *touch in [event touchesMatchingPhase:ns_phase inView:[self view]])
  {
    MAC_WM_Finger *finger = 0;
    for EachElement(i, fingers)
    {
      if(fingers[i].identity != 0 && [fingers[i].identity isEqual:[touch identity]]) { finger = &fingers[i]; break; }
    }
    Vec2F32 pos = [self posFromTouch:touch in:window];
    if(phase == WM_TouchPhase_Begin && finger == 0)
    {
      for EachElement(i, fingers) { if(fingers[i].identity == 0) { finger = &fingers[i]; break; } }
      if(finger == 0) { continue; }
      finger->identity = [(id)[touch identity] retain];
      finger->id = (mac_wm_state->touch_count += 1);
      mac_wm_activate_window(window);
      // The window can't be moved by AppKit (wm_window_open), so a finger on
      // its bare title bar moves it here, as a mouse's drag does.
      if(dragging_window == 0 && [[self view] window] == window->ns_window && window->custom_border &&
         pos.y <= window->custom_border_title_thickness && !mac_wm_window_pos_is_title_bar_client_area(window, pos))
      {
        NSPoint at = [window->ns_window convertPointToScreen:[self pointInWindow:touch]];
        NSPoint origin = [window->ns_window frame].origin;
        dragging_window = finger->id;
        drag_offset = NSMakePoint(origin.x - at.x, origin.y - at.y);
      }
    }
    if(finger == 0) { continue; }
    if(finger->id == dragging_window)
    {
      NSPoint at = [window->ns_window convertPointToScreen:[self pointInWindow:touch]];
      if(phase == WM_TouchPhase_Move) { [window->ns_window setFrameOrigin:NSMakePoint(at.x + drag_offset.x, at.y + drag_offset.y)]; }
      if(phase == WM_TouchPhase_End || phase == WM_TouchPhase_Cancel) { dragging_window = 0; }
    }
    else { mac_wm_push_touch(window, phase, finger->id, pos, timestamp_us); }
    if(phase == WM_TouchPhase_End || phase == WM_TouchPhase_Cancel)
    {
      [finger->identity release];
      finger->identity = 0;
    }
  }
}
- (BOOL)anyFinger
{
  for EachElement(i, fingers) { if(fingers[i].identity != 0) { return YES; } }
  return NO;
}

//- it holds from the first finger to the last, whatever they turn out to mean
- (void)touchesBeganWithEvent:(NSEvent *)event
{
  [super touchesBeganWithEvent:event];
  [self touches:event phase:NSTouchPhaseBegan as:WM_TouchPhase_Begin];
  if([self state] == NSGestureRecognizerStatePossible && [self anyFinger]) { [self setState:NSGestureRecognizerStateBegan]; }
}
- (void)touchesMovedWithEvent:(NSEvent *)event
{
  [super touchesMovedWithEvent:event];
  [self touches:event phase:NSTouchPhaseMoved as:WM_TouchPhase_Move];
  if([self anyFinger]) { [self setState:NSGestureRecognizerStateChanged]; }
}
- (void)touchesEndedWithEvent:(NSEvent *)event
{
  [super touchesEndedWithEvent:event];
  [self touches:event phase:NSTouchPhaseEnded as:WM_TouchPhase_End];
  if(![self anyFinger]) { [self setState:NSGestureRecognizerStateEnded]; }
}
- (void)touchesCancelledWithEvent:(NSEvent *)event
{
  [super touchesCancelledWithEvent:event];
  [self touches:event phase:NSTouchPhaseCancelled as:WM_TouchPhase_Cancel];
  if(![self anyFinger]) { [self setState:NSGestureRecognizerStateCancelled]; }
}
- (void)reset
{
  // Ended for us with fingers down: no more is heard of them.
  if([self anyFinger]) { mac_wm_push_touch([self window], WM_TouchPhase_Cancel, 0, v2f32(0, 0), now_time_us()); }
  [self forget];
  [super reset];
}
@end

// The frame view, not the content: a title bar lies over the content, and a
// touch there would find AppKit's views and not ours below them.
internal void
mac_wm_add_touch_recognizer(NSWindow *ns_window)
{
  NSView *content = [ns_window contentView], *frame = [content superview];
  MAC_WM_TouchRecognizer *recognizer = [[MAC_WM_TouchRecognizer alloc] init];
  [(frame != 0 ? frame : content) addGestureRecognizer:recognizer];
  [recognizer release];
}

internal void
mac_wm_take_touches(Arena *arena, WM_EventList *events)
{
  for(MAC_WM_TouchNode *node = mac_wm_state->first_pending_touch, *next = 0; node != 0; node = next)
  {
    next = node->next;
    WM_Event *event = wm_event_list_push_new(arena, events, WM_EventKind_Touch);
    event->window = node->window;
    event->pos = node->pos;
    event->touch_phase = node->phase;
    event->finger = node->finger;
    event->timestamp_us = node->timestamp_us;
    SLLStackPush(mac_wm_state->free_touch_node, node);
  }
  mac_wm_state->first_pending_touch = mac_wm_state->last_pending_touch = 0;
}
