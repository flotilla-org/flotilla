// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The system's text input on a window's content view: input methods,
// dictation, the emoji panel and held accents write in the window's
// WM_TextInput. Without one the view is not even the first responder, and
// keys go as they always have.

internal NSRange
mac_wm_ns_range(Rng1U64 range)
{
  return range.min == max_U64 ? NSMakeRange(NSNotFound, 0) : NSMakeRange(range.min, range.max - range.min);
}

internal Rng1U64
mac_wm_text_range(NSRange range)
{
  return range.location == NSNotFound ? r1u64(max_U64, max_U64) : r1u64(range.location, range.location + range.length);
}

// Half of a surrogate pair has no UTF-8.
internal String8
mac_wm_utf8(NSString *string)
{
  char const *utf8 = [string UTF8String];
  return utf8 != 0 ? str8_cstring((char *)utf8) : str8_zero();
}

internal WM_TextInput *
mac_wm_text_input(MAC_WM_Window *window)
{
  return window != 0 && window->text_input.user != 0 ? &window->text_input : 0;
}

// Keeps half-typed text, and tells the input method it is over.
internal void
mac_wm_text_input_finish(MAC_WM_Window *window)
{
  WM_TextInput *input = mac_wm_text_input(window);
  if(input != 0 && window->text_input_marked)
  {
    window->text_input_marked = 0;
    input->finish(input->user);
    [[[window->ns_window contentView] inputContext] discardMarkedText];
    wm_send_wakeup_event();
  }
}

internal void
wm_window_set_text_input(WM_Window handle, WM_TextInput *input)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(handle);
  if(!mac_wm_window_is_live(window)) { return; }
  mac_wm_state->keys_held_for_frame = 0;
  WM_TextInput next = input != 0 ? *input : (WM_TextInput){0};
  B32 same = next.user == window->text_input.user;
  if(!same) { mac_wm_text_input_finish(window); }
  B32 moved = same && !MemoryMatchStruct(&next.caret, &window->text_input.caret);
  window->text_input = next;
  NSView *view = [window->ns_window contentView];
  if((next.user != 0) != ([window->ns_window firstResponder] == view))
  {
    [window->ns_window makeFirstResponder:next.user != 0 ? view : 0];
  }
  // A click or a command may have finished it itself.
  if(window->text_input_marked && next.state(next.user).marked.min == max_U64)
  {
    window->text_input_marked = 0;
    [[view inputContext] discardMarkedText];
  }
  if(moved) { [[view inputContext] invalidateCharacterCoordinates]; }
}

// Offers a key press to the system. Returns whether it is dealt with; if not,
// it goes on as a press, whose characters type only if `types_out`.
internal B32
mac_wm_text_input_key(MAC_WM_Window *window, NSEvent *event, B32 *types_out)
{
  *types_out = 1;
  if(mac_wm_text_input(window) == 0 || [event window] != window->ns_window) { return 0; }
  NSEventModifierFlags flags = [event modifierFlags];
  if(flags & NSEventModifierFlagCommand)
  {
    // No key equivalents are offered to the menus (wm_get_events), so not the
    // one AppKit has for this either.
    B32 palette = (flags & NSEventModifierFlagControl) && [event keyCode] == 49;
    if(palette) { [NSApp orderFrontCharacterPalette:window->ns_window]; }
    return palette;
  }
  window->text_input_command = 0;
  B32 handled = [[[window->ns_window contentView] inputContext] handleEvent:event];
  *types_out = !window->text_input_command;
  return handled && !window->text_input_command;
}

internal void
wm_window_open_text_menu(WM_Window window, WM_Menu *menu, Vec2F32 pos)
{
  @autoreleasepool
  {
    NSMenu *text_menu = [[NSMenu alloc] initWithTitle:@""];
    [text_menu setDelegate:mac_wm_state->menu_target];
    [text_menu setAutoenablesItems:NO];
    for(U64 i = 0; i < menu->item_count; i += 1)
    {
      B32 separator = menu->items[i].kind == WM_MenuItemKind_Separator;
      [text_menu addItem:separator ? [NSMenuItem separatorItem] : mac_wm_menu_item(&menu->items[i])];
    }
    [mac_wm_state->text_menu release];
    mac_wm_state->text_menu = text_menu;
    mac_wm_state->text_menu_window = window;
    mac_wm_state->text_menu_pos = pos;
    wm_send_wakeup_event();
  }
}

// Returns once the menu has closed.
internal void
mac_wm_open_text_menu(void)
{
  MAC_WM_Window *window = mac_wm_window_from_handle(mac_wm_state->text_menu_window);
  if(mac_wm_state->text_menu == 0) { return; }
  if(mac_wm_window_is_live(window))
  {
    NSView *view = [window->ns_window contentView];
    Vec2F32 pos = mac_wm_state->text_menu_pos;
    mac_wm_state->menu_invoking_window = window;
    [mac_wm_state->text_menu popUpMenuPositioningItem:0 atLocation:NSMakePoint(pos.x, [view bounds].size.height - pos.y) inView:view];
  }
  [mac_wm_state->text_menu release];
  mac_wm_state->text_menu = 0;
}

@implementation MAC_WM_ContentView (TextInput)
- (BOOL)acceptsFirstResponder
{
  return mac_wm_text_input(window) != 0;
}
- (BOOL)hasMarkedText
{
  return [self markedRange].location != NSNotFound;
}
- (NSRange)markedRange
{
  WM_TextInput *input = mac_wm_text_input(window);
  return input != 0 ? mac_wm_ns_range(input->state(input->user).marked) : NSMakeRange(NSNotFound, 0);
}
- (NSRange)selectedRange
{
  WM_TextInput *input = mac_wm_text_input(window);
  return input != 0 ? mac_wm_ns_range(input->state(input->user).selected) : NSMakeRange(NSNotFound, 0);
}
- (NSArray<NSAttributedStringKey> *)validAttributesForMarkedText
{
  return @[NSUnderlineStyleAttributeName, NSMarkedClauseSegmentAttributeName];
}
- (void)setMarkedText:(id)string selectedRange:(NSRange)selected replacementRange:(NSRange)replace
{
  WM_TextInput *input = mac_wm_text_input(window);
  if(input == 0) { return; }
  Rng1U64 clause = r1u64(0, 0);
  NSString *plain = string;
  if([string isKindOfClass:[NSAttributedString class]])
  {
    // Input methods underline the clause being converted thicker than the rest.
    plain = [string string];
    NSRange run = {0};
    for(NSUInteger at = 0; at < [plain length]; at = NSMaxRange(run))
    {
      NSNumber *style = [string attribute:NSUnderlineStyleAttributeName atIndex:at effectiveRange:&run];
      if(([style integerValue] & 0xf) != NSUnderlineStyleThick) { continue; }
      if(clause.min == clause.max) { clause.min = run.location; }
      clause.max = NSMaxRange(run);
    }
  }
  input->mark(input->user, mac_wm_utf8(plain), mac_wm_text_range(selected), clause, mac_wm_text_range(replace));
  window->text_input_marked = [self hasMarkedText];
  wm_send_wakeup_event();
}
- (void)unmarkText
{
  WM_TextInput *input = mac_wm_text_input(window);
  if(input == 0) { return; }
  window->text_input_marked = 0;
  input->finish(input->user);
  wm_send_wakeup_event();
}
- (void)insertText:(id)string replacementRange:(NSRange)replace
{
  WM_TextInput *input = mac_wm_text_input(window);
  if(input == 0) { return; }
  NSString *plain = [string isKindOfClass:[NSAttributedString class]] ? [string string] : string;
  window->text_input_marked = 0;
  input->insert(input->user, mac_wm_utf8(plain), mac_wm_text_range(replace));
  wm_send_wakeup_event();
}
- (NSAttributedString *)attributedSubstringForProposedRange:(NSRange)range actualRange:(NSRangePointer)actual
{
  WM_TextInput *input = mac_wm_text_input(window);
  if(input == 0 || range.location == NSNotFound) { return 0; }
  Rng1U64 found = {0};
  String8 text = input->text(input->user, mac_wm_text_range(range), &found);
  if(actual != 0) { *actual = mac_wm_ns_range(found); }
  if(text.size == 0) { return 0; }
  NSString *string = [[[NSString alloc] initWithBytes:text.str length:text.size encoding:NSUTF8StringEncoding] autorelease];
  return [[[NSAttributedString alloc] initWithString:string] autorelease];
}
- (NSUInteger)characterIndexForPoint:(NSPoint)point
{
  WM_TextInput *input = mac_wm_text_input(window);
  if(input == 0) { return NSNotFound; }
  NSPoint in_window = [window->ns_window convertPointFromScreen:point];
  return input->index_at(input->user, mac_wm_client_pos_from_ns_point(window, in_window));
}
- (NSRect)firstRectForCharacterRange:(NSRange)range actualRange:(NSRangePointer)actual
{
  WM_TextInput *input = mac_wm_text_input(window);
  if(input == 0) { return NSZeroRect; }
  Rng1U64 found = {0};
  Rng2F32 rect = input->rect(input->user, mac_wm_text_range(range), &found);
  if(actual != 0) { *actual = mac_wm_ns_range(found); }
  F64 height = [self bounds].size.height;
  return [window->ns_window convertRectToScreen:NSMakeRect(rect.x0, height - rect.y1, rect.x1 - rect.x0, rect.y1 - rect.y0)];
}
// The key goes on as an ordinary press, for whoever would have had it.
- (void)doCommandBySelector:(SEL)selector
{
  // Dictation's shortcut, when it is a key, comes this way and is AppKit's.
  if(sel_isEqual(selector, NSSelectorFromString(@"startDictation:"))) { [NSApp sendAction:selector to:0 from:self]; return; }
  if(window != 0) { window->text_input_command = 1; }
}
@end
