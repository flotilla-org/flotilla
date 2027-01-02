// Copyright (c) 2026 Robert Wittams
// Licensed under the MIT license (https://opensource.org/license/mit/) or the Apache License, Version 2.0 (https://www.apache.org/licenses/LICENSE-2.0), at your option

// The system's text input on a window: what the content view answers and
// writes as an NSTextInputClient, and which keys the system, the application
// and nobody gets. The input written in here is a plain string.

#define BUILD_CONSOLE_INTERFACE 1
#include "base/base_inc.h"
#include "window_manager/window_manager_inc.h"
#include "base/base_inc.c"
#include "window_manager/window_manager_inc.c"

global U32 failures;
#define Check(expr, label) do { B32 good_ = !!(expr); failures += !good_; \
                                fprintf(stderr, "%s: %s (line %d)\n", good_ ? "PASS" : "FAIL", label, __LINE__); } while(0)

typedef struct Input Input;
struct Input
{
  NSMutableString *text;
  NSRange selected;
  NSRange marked;
  Rng1U64 clause;
  U32 finishes;
};

internal NSRange
input_target(Input *t, Rng1U64 replace)
{
  if(replace.min != max_U64) { return mac_wm_ns_range(replace); }
  return t->marked.location != NSNotFound ? t->marked : t->selected;
}

internal WM_TextInputState
input_state(void *user)
{
  Input *t = (Input *)user;
  return (WM_TextInputState){[t->text length], mac_wm_text_range(t->selected), mac_wm_text_range(t->marked)};
}

internal String8
input_text(void *user, Rng1U64 range, Rng1U64 *actual)
{
  Input *t = (Input *)user;
  *actual = r1u64(Min(range.min, [t->text length]), Min(range.max, [t->text length]));
  return mac_wm_utf8([t->text substringWithRange:mac_wm_ns_range(*actual)]);
}

// Ten points a character, on one line at (20, 30).
internal Rng2F32
input_rect(void *user, Rng1U64 range, Rng1U64 *actual)
{
  *actual = range;
  return r2f32p(20 + range.min*10.f, 30, 20 + range.max*10.f, 50);
}

internal U64
input_index_at(void *user, Vec2F32 pos)
{
  return (U64)Max(0, (pos.x - 20)/10);
}

internal void
input_mark(void *user, String8 text, Rng1U64 selected, Rng1U64 clause, Rng1U64 replace)
{
  Input *t = (Input *)user;
  NSRange target = input_target(t, replace);
  NSString *string = [[[NSString alloc] initWithBytes:text.str length:text.size encoding:NSUTF8StringEncoding] autorelease];
  [t->text replaceCharactersInRange:target withString:string];
  t->marked = [string length] ? NSMakeRange(target.location, [string length]) : NSMakeRange(NSNotFound, 0);
  t->selected = NSMakeRange(target.location + selected.min, selected.max - selected.min);
  t->clause = clause;
}

internal void
input_insert(void *user, String8 text, Rng1U64 replace)
{
  Input *t = (Input *)user;
  U64 at = input_target(t, replace).location;
  input_mark(user, text, r1u64(0, 0), r1u64(0, 0), replace);
  t->marked = NSMakeRange(NSNotFound, 0);
  t->selected = NSMakeRange(at + [[[[NSString alloc] initWithBytes:text.str length:text.size encoding:NSUTF8StringEncoding] autorelease] length], 0);
}

internal void
input_finish(void *user)
{
  Input *t = (Input *)user;
  t->marked = NSMakeRange(NSNotFound, 0);
  t->finishes += 1;
}

internal WM_TextInput
input_make(Input *t, F32 caret)
{
  if(t->text == 0) { t->text = [NSMutableString new]; }
  t->marked = NSMakeRange(NSNotFound, 0);
  return (WM_TextInput){t, r2f32p(caret, 30, caret + 1, 50), input_state, input_text, input_rect, input_index_at, input_insert, input_mark, input_finish};
}

typedef struct Seen Seen;
struct Seen { U32 presses, releases, texts, wakes; WM_Key key; };

internal Seen
pump(void)
{
  Temp scratch = scratch_begin(0, 0);
  Seen seen = {0};
  WM_EventList events = wm_get_events(scratch.arena, 0);
  for(WM_Event *e = events.first; e != 0; e = e->next)
  {
    seen.presses += e->kind == WM_EventKind_Press;
    seen.releases += e->kind == WM_EventKind_Release;
    seen.texts += e->kind == WM_EventKind_Text;
    seen.wakes += e->kind == WM_EventKind_Wakeup;
    if(e->kind == WM_EventKind_Press) { seen.key = e->key; }
  }
  scratch_end(scratch);
  return seen;
}

internal void
post_key(NSWindow *window, B32 release, NSString *characters, U16 code, NSEventModifierFlags flags)
{
  [NSApp postEvent:[NSEvent keyEventWithType:release ? NSEventTypeKeyUp : NSEventTypeKeyDown location:NSZeroPoint modifierFlags:flags
                                   timestamp:0 windowNumber:[window windowNumber] context:0 characters:characters
                 charactersIgnoringModifiers:characters isARepeat:NO keyCode:code] atStart:NO];
}

internal Seen
key(NSWindow *window, NSString *characters, U16 code, NSEventModifierFlags flags)
{
  post_key(window, 0, characters, code, flags);
  post_key(window, 1, characters, code, flags);
  return pump();
}

#define NONE NSMakeRange(NSNotFound, 0)

internal void
entry_point(CmdLine *cmdline)
{
  @autoreleasepool
  {
    WM_Window window = wm_window_open(r2f32p(0, 0, 320, 200), 0, str8_lit("Text input tests"));
    NSWindow *ns_window = mac_wm_test_ns_window(window);
    NSView<NSTextInputClient> *view = (NSView<NSTextInputClient> *)wm_native_surface(window).cocoa.view;
    Input a = {0}, b = {0};
    WM_TextInput input = input_make(&a, 20);
    pump();

    //- Without an input, keys are as they were, and the view answers nothing.
    Seen seen = key(ns_window, @"a", 0, 0);
    Check([ns_window firstResponder] == ns_window && seen.presses == 1 && seen.texts == 1 && seen.releases == 1, "with no text input a key is a press and its text");
    Check([view selectedRange].location == NSNotFound && ![view hasMarkedText] && [view attributedSubstringForProposedRange:NSMakeRange(0, 1) actualRange:0] == 0,
          "with no text input the view answers nothing");
    [view insertText:@"x" replacementRange:NONE];
    Check([a.text length] == 0, "and takes nothing");

    //- With one, the system has the key first.
    wm_window_set_text_input(window, &input);
    Check([ns_window firstResponder] == view, "a text input makes the view the first responder");
    seen = key(ns_window, @"a", 0, 0);
    Check([a.text isEqualToString:@"a"] && seen.presses == 0 && seen.texts == 0 && seen.releases == 0 && seen.wakes != 0 && !wm_key_is_down(WM_Key_A),
          "a letter goes in the text, not to the application, which is woken to draw it");
    struct { NSString *characters; U16 code; WM_Key key; char *name; } commands[] =
    {
      {@"\r", 36, WM_Key_Return, "Return"}, {@"\t", 48, WM_Key_Tab, "Tab"}, {@"\x1b", 53, WM_Key_Esc, "Esc"},
      {@"\uf700", 126, WM_Key_Up, "Up"}, {@"\uf701", 125, WM_Key_Down, "Down"}, {@"\x7f", 51, WM_Key_Backspace, "Backspace"},
    };
    for EachElement(i, commands)
    {
      post_key(ns_window, 0, commands[i].characters, commands[i].code, 0);
      Seen down = pump();
      B32 held = wm_key_is_down(commands[i].key);
      wm_window_set_text_input(window, &input);
      post_key(ns_window, 1, commands[i].characters, commands[i].code, 0);
      Seen up = pump();
      Check(down.presses == 1 && down.key == commands[i].key && down.texts == 0 && held && up.releases == 1 && !wm_key_is_down(commands[i].key) &&
            [a.text isEqualToString:@"a"], commands[i].name);
    }
    wm_window_set_text_input(window, &input);
    seen = key(ns_window, @"p", 35, NSEventModifierFlagCommand);
    wm_window_set_text_input(window, &input);
    Seen up = pump();
    Check(seen.presses == 1 && seen.key == WM_Key_P && seen.texts == 0 && seen.releases == 0 && up.releases == 1, "a Command shortcut is the application's");

    //- A press acts in the next frame, so what is typed after it waits.
    post_key(ns_window, 0, @"\uf702", 123, NSEventModifierFlagFunction|NSEventModifierFlagNumericPad);
    post_key(ns_window, 1, @"\uf702", 123, NSEventModifierFlagFunction|NSEventModifierFlagNumericPad);
    post_key(ns_window, 0, @"b", 11, 0);
    post_key(ns_window, 1, @"b", 11, 0);
    seen = pump();
    Seen again = pump();
    Check(seen.presses == 1 && seen.key == WM_Key_Left && again.presses == 0 && [a.text isEqualToString:@"a"], "a letter after Left waits for Left's frame");
    a.selected = NSMakeRange(0, 0);
    wm_window_set_text_input(window, &input);
    seen = pump();
    Check([a.text isEqualToString:@"ba"] && seen.releases == 1, "and then goes in where Left put the caret");

    //- Half-typed text: its range, clause and place, and what ends it.
    a.selected = NSMakeRange(2, 0);
    NSMutableAttributedString *marked = [[[NSMutableAttributedString alloc] initWithString:@"\u65e5\u672c\u8a9e"] autorelease];
    [marked addAttribute:NSUnderlineStyleAttributeName value:@(NSUnderlineStyleSingle) range:NSMakeRange(0, 2)];
    [marked addAttribute:NSUnderlineStyleAttributeName value:@(NSUnderlineStyleThick) range:NSMakeRange(2, 1)];
    [view setMarkedText:marked selectedRange:NSMakeRange(3, 0) replacementRange:NONE];
    Check([a.text isEqualToString:@"ba\u65e5\u672c\u8a9e"] && [view hasMarkedText] && NSEqualRanges([view markedRange], NSMakeRange(2, 3)) &&
          NSEqualRanges([view selectedRange], NSMakeRange(5, 0)) && a.clause.min == 2 && a.clause.max == 3, "half-typed text is in place, with the clause being converted");
    NSRange actual = {0};
    NSRect rect = [view firstRectForCharacterRange:NSMakeRange(2, 1) actualRange:&actual];
    NSRect inside = [ns_window convertRectFromScreen:rect];
    F64 height = [view bounds].size.height;
    Check(NSEqualRanges(actual, NSMakeRange(2, 1)) && inside.origin.x == 40 && inside.origin.y == height - 50 && inside.size.width == 10 && inside.size.height == 20,
          "a character's rect is on the screen, y up");
    Check([view characterIndexForPoint:NSMakePoint(rect.origin.x + 5, rect.origin.y + 5)] == 2, "and the point in it is that character");
    Check([[[view attributedSubstringForProposedRange:NSMakeRange(1, 100) actualRange:&actual] string] isEqualToString:@"a\u65e5\u672c\u8a9e"] && actual.length == 4,
          "text past the end is cut, and says so");
    pump();
    [view insertText:@"\u65e5\u672c" replacementRange:NONE];
    Check([a.text isEqualToString:@"ba\u65e5\u672c"] && ![view hasMarkedText], "finished text takes its place");
    [view insertText:@"\u00e9" replacementRange:NSMakeRange(1, 1)];
    Check([a.text isEqualToString:@"b\u00e9\u65e5\u672c"], "a held accent replaces the letter before it");

    [view setMarkedText:@"x" selectedRange:NSMakeRange(1, 0) replacementRange:NONE];
    [view unmarkText];
    Check(a.finishes == 1 && ![view hasMarkedText], "an input method can end it");
    [view setMarkedText:@"y" selectedRange:NSMakeRange(1, 0) replacementRange:NONE];
    [[NSNotificationCenter defaultCenter] postNotificationName:NSWindowDidResignKeyNotification object:ns_window];
    Check(a.finishes == 2 && ![view hasMarkedText], "another window taking the keys ends it");
    [view setMarkedText:@"z" selectedRange:NSMakeRange(1, 0) replacementRange:NONE];
    WM_TextInput other = input_make(&b, 20);
    wm_window_set_text_input(window, &other);
    Check(a.finishes == 3 && b.finishes == 0 && ![view hasMarkedText], "another input taking the keys ends it");
    [view setMarkedText:@"z" selectedRange:NSMakeRange(1, 0) replacementRange:NONE];
    b.marked = NONE;
    wm_window_set_text_input(window, &other);
    Check(b.finishes == 0, "one the application ended itself is not ended again");

    //- AppKit sees the modifiers, which start dictation.
    __block U32 flags_seen = 0;
    id monitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskFlagsChanged handler:^NSEvent *(NSEvent *event) { flags_seen += 1; return event; }];
    [NSApp postEvent:[NSEvent keyEventWithType:NSEventTypeFlagsChanged location:NSZeroPoint modifierFlags:NSEventModifierFlagFunction timestamp:0
                                  windowNumber:[ns_window windowNumber] context:0 characters:@"" charactersIgnoringModifiers:@"" isARepeat:NO keyCode:63] atStart:NO];
    pump();
    [NSEvent removeMonitor:monitor];
    Check(flags_seen == 1, "Fn reaches AppKit");

    //- The menu of right-clicked text is the system's, and what is chosen is a
    // command to its window.
    WM_MenuItem items[] = {{WM_MenuItemKind_Command, str8_lit("Copy"), str8_lit("copy"), .disabled = 1}, {WM_MenuItemKind_Separator},
                           {WM_MenuItemKind_Command, str8_lit("Paste"), str8_lit("paste")}};
    WM_Menu menu = {.item_count = ArrayCount(items), .items = items};
    __block NSMenu *open = 0;
    id begins = [[NSNotificationCenter defaultCenter] addObserverForName:NSMenuDidBeginTrackingNotification object:0 queue:0
      usingBlock:^(NSNotification *note) { open = [note object]; }];
    id ends = [[NSNotificationCenter defaultCenter] addObserverForName:NSMenuDidEndTrackingNotification object:0 queue:0
      usingBlock:^(NSNotification *note) { open = 0; }];
    wm_window_open_text_menu(window, &menu, v2f32(20, 30));
    __block B32 tracked = 0;
    [[NSRunLoop currentRunLoop] addTimer:[NSTimer timerWithTimeInterval:0 repeats:YES block:^(NSTimer *timer)
    {
      if(open == 0) { return; }
      NSMenu *menu_open = open;
      tracked = [menu_open numberOfItems] == 3 && ![[menu_open itemAtIndex:0] isEnabled] && [[menu_open itemAtIndex:2] isEnabled];
      [menu_open performActionForItemAtIndex:2];
      [menu_open cancelTracking];
      [timer invalidate];
    }] forMode:NSRunLoopCommonModes];
    {
      Temp scratch = scratch_begin(0, 0);
      WM_EventList events = wm_get_events(scratch.arena, 0);
      U32 commands = 0;
      for(WM_Event *e = events.first; e != 0; e = e->next)
      {
        commands += e->kind == WM_EventKind_MenuCommand && str8_match(e->string, str8_lit("paste"), 0) && wm_window_match(e->window, window);
      }
      Check(tracked && commands == 1 && open == 0, "right-clicked text has the system's menu");
      [[NSNotificationCenter defaultCenter] removeObserver:begins];
      [[NSNotificationCenter defaultCenter] removeObserver:ends];
      scratch_end(scratch);
    }

    //- Gone: nothing reaches it.
    wm_window_set_text_input(window, 0);
    pump();
    seen = key(ns_window, @"a", 0, 0);
    [view insertText:@"x" replacementRange:NONE];
    Check([ns_window firstResponder] == ns_window && seen.presses == 1 && seen.texts == 1 && [b.text isEqualToString:@"z"], "taken away, keys go as before");
    wm_window_set_text_input(window, &other);
    [view retain];
    wm_window_close(window);
    [view insertText:@"x" replacementRange:NONE];
    Check([b.text isEqualToString:@"z"] && [view selectedRange].location == NSNotFound, "a closed window's view reaches nothing");
    [view release];
    fprintf(stderr, "text input %s\n", failures ? "failed" : "passed");
    exit(failures != 0);
  }
}
