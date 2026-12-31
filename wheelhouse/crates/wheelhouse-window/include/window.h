#ifndef WHEELHOUSE_WINDOW_H
#define WHEELHOUSE_WINDOW_H
#include <stddef.h>
#include <stdint.h>

// rigging-window, for the native host's window manager hooks
// (native/src/mac/window_manager/rigging_window_manager.c). All of it is on
// the main thread but wheelhouse_window_wake. Windows are numbered from 1.
// Points and rects run down from a window's top left, or from the primary
// monitor's; text is UTF-8, its offsets UTF-16.
typedef struct { const uint8_t *str; size_t size; } WheelhouseWindowText;
typedef struct { float x, y, width, height; } WheelhouseWindowRect;
// A start of UINT32_MAX is no range.
typedef struct { uint32_t start, end; } WheelhouseWindowRange;

#define WHEELHOUSE_WINDOW_SHIFT 1u
#define WHEELHOUSE_WINDOW_CTRL  2u
#define WHEELHOUSE_WINDOW_ALT   4u
#define WHEELHOUSE_WINDOW_SUPER 8u

typedef enum {
  WHEELHOUSE_WINDOW_EVENT_KEY = 1,   // key, down, repeat, mods
  WHEELHOUSE_WINDOW_EVENT_TEXT,      // text, by key
  WHEELHOUSE_WINDOW_EVENT_MOUSE,     // phase, button, at
  WHEELHOUSE_WINDOW_EVENT_FINGER,    // phase, id, at
  WHEELHOUSE_WINDOW_EVENT_SCROLL,    // at, delta: how far the content moves
  WHEELHOUSE_WINDOW_EVENT_MAGNIFY,   // at, dx: how much it grew
  WHEELHOUSE_WINDOW_EVENT_CHANGED,   // read its facts again
  WHEELHOUSE_WINDOW_EVENT_CLOSE,
  WHEELHOUSE_WINDOW_EVENT_EDITED,    // the system wrote in its text input
  WHEELHOUSE_WINDOW_EVENT_FILES,     // at, text: paths, each followed by a NUL
  WHEELHOUSE_WINDOW_EVENT_MENU_OPEN,
  WHEELHOUSE_WINDOW_EVENT_MENU,      // id: the command
  WHEELHOUSE_WINDOW_EVENT_QUIT,
  WHEELHOUSE_WINDOW_EVENT_WOKEN,     // id: the bits
} WheelhouseWindowEventKind;

typedef enum {
  WHEELHOUSE_WINDOW_HOVER,
  WHEELHOUSE_WINDOW_BEGIN,
  WHEELHOUSE_WINDOW_MOVE,
  WHEELHOUSE_WINDOW_END,
  WHEELHOUSE_WINDOW_CANCEL,
} WheelhouseWindowPhase;

typedef struct {
  uint32_t kind;
  uint32_t window; // 0: none
  double age;      // seconds since it happened
  uint32_t id;
  uint16_t key;    // its number on the USB keyboard page
  uint8_t mods, down, repeat, precise;
  uint8_t phase;
  uint8_t button;  // 1 left, 2 right, 3 any other; 0 for a move with none
  float x, y, dx, dy;
  WheelhouseWindowText text;
} WheelhouseWindowEvent;

typedef struct {
  uint64_t input; // names it: another is another input
  uint32_t len;
  WheelhouseWindowRange selected, marked;
  WheelhouseWindowRect caret;
} WheelhouseWindowTextState;

// What the host is called for. turn has one turn's events, in wheelhouse_window_step
// or, during a live resize, from inside AppKit's own loop; answering 1 ends the
// program. The rest are a window's text input, asked between turns.
typedef struct {
  uint32_t (*turn)(const WheelhouseWindowEvent *, size_t count);
  uint32_t (*text_state)(uint32_t window, WheelhouseWindowTextState *out); // 0: it has none
  WheelhouseWindowText (*text)(uint32_t window, WheelhouseWindowRange, WheelhouseWindowRange *actual);
  WheelhouseWindowRect (*text_rect)(uint32_t window, WheelhouseWindowRange, WheelhouseWindowRange *actual);
  uint32_t (*text_index_at)(uint32_t window, float x, float y);
  void (*text_insert)(uint32_t window, WheelhouseWindowText, WheelhouseWindowRange over);
  void (*text_mark)(uint32_t window, WheelhouseWindowText, WheelhouseWindowRange selected, WheelhouseWindowRange clause, WheelhouseWindowRange over);
  void (*text_finish)(uint32_t window);
} WheelhouseWindowHost;

extern uint32_t wheelhouse_window_start(const WheelhouseWindowHost *);
// Waits for a turn's worth of events, or timeout_us (UINT64_MAX: however long
// it takes), and gives them to the host's turn. 1: the program is to end.
extern uint32_t wheelhouse_window_step(uint64_t timeout_us);
// Whether a turn or a call below is running, inside which there is no step.
extern uint32_t wheelhouse_window_busy(void);
// The host has acted on the presses it was given, as far as its text inputs
// go: they are looked at, the system is told, and presses that came after them
// are taken again.
extern void wheelhouse_window_text_acted(void);
// Any thread. Ends a step's wait; the bits arrive together, as one event.
extern void wheelhouse_window_wake(uint32_t bits);
// The host is done: answers a logout that waits for it.
extern void wheelhouse_window_finish(void);

typedef struct {
  float width, height, scale;
  WheelhouseWindowRect place; // with its frame; a popup's, within its owner
  uint32_t monitor;           // 0: none
  float refresh_hz, corner_radius;
  float controls_right;       // the system's title-bar buttons' right edge, or 0
  float mouse_x, mouse_y;     // even when it is outside the window
  uint8_t fullscreen, maximized, minimized, focused, shown, visible, resizing;
} WheelhouseWindowFacts;

typedef struct {
  float primary_height; // of the monitor places are measured from
  float double_click, caret_blink; // seconds
  uint32_t mods;        // held now
  uint32_t scroll_bars_always, reduce_motion, reduce_transparency, increase_contrast;
} WheelhouseWindowSystem;

// Everything that is so, together. A window that is gone has zeros.
extern void wheelhouse_window_read(const uint32_t *windows, size_t count, WheelhouseWindowFacts *out, WheelhouseWindowSystem *system);

typedef struct {
  float bar; // a press this far from the top moves the window, but not on controls
  const WheelhouseWindowRect *controls;
  size_t control_count;
  uint32_t system_buttons;
} WheelhouseWindowChrome;

// place: its top left with its frame, and the size of what is drawn in. Without chrome, the system's own. 0: it can't be opened.
extern uint32_t wheelhouse_window_open(WheelhouseWindowText title, const WheelhouseWindowRect *place, const WheelhouseWindowChrome *);
extern void wheelhouse_window_close(uint32_t window);
// The NSView drawn in.
extern void *wheelhouse_window_view(uint32_t window);
extern void wheelhouse_window_set_title(uint32_t window, WheelhouseWindowText title);
extern void wheelhouse_window_set_chrome(uint32_t window, const WheelhouseWindowChrome *);
extern void wheelhouse_window_show(uint32_t window);
extern void wheelhouse_window_focus(uint32_t window);
extern void wheelhouse_window_set_fullscreen(uint32_t window, uint32_t on);
extern void wheelhouse_window_set_maximized(uint32_t window, uint32_t on);
extern void wheelhouse_window_set_minimized(uint32_t window, uint32_t on);
extern void wheelhouse_window_set_monitor(uint32_t window, uint32_t monitor);

#define WHEELHOUSE_WINDOW_LAYER_CARD    0u
#define WHEELHOUSE_WINDOW_LAYER_MENU    1u
#define WHEELHOUSE_WINDOW_LAYER_TOOLTIP 2u
typedef struct {
  WheelhouseWindowRect rect, blur; // within the owner
  float blur_radius, blur_opacity;
  uint32_t blur_dark;
  const WheelhouseWindowRect *input; // where it takes the pointer; none: everywhere
  size_t input_count;
} WheelhouseWindowPopup;
extern uint32_t wheelhouse_window_popup_open(uint32_t owner, uint32_t layer);
extern void wheelhouse_window_popup_place(uint32_t popup, const WheelhouseWindowPopup *); // 0 hides it
extern WheelhouseWindowRect wheelhouse_window_popup_bounds(uint32_t owner);

typedef struct {
  WheelhouseWindowText title; // empty: a line
  uint32_t level;             // 0 is the menu bar
  uint32_t command;
  uint32_t shortcut;          // AppKit's character for its key, or 0
  uint32_t mods;
  uint32_t disabled;
} WheelhouseWindowMenuItem;
extern void wheelhouse_window_set_menus(const WheelhouseWindowMenuItem *, size_t count);
// Opens in the next step, over the window.
extern void wheelhouse_window_open_menu(uint32_t window, const WheelhouseWindowMenuItem *, size_t count, float x, float y);

typedef struct {
  uint32_t id;
  uint32_t primary;
  WheelhouseWindowRect rect;
  float scale;
  WheelhouseWindowText name; // good until the next step
} WheelhouseWindowMonitor;
// 0 past the last.
extern uint32_t wheelhouse_window_monitor(size_t index, WheelhouseWindowMonitor *out);

typedef enum {
  WHEELHOUSE_WINDOW_CURSOR_ARROW,
  WHEELHOUSE_WINDOW_CURSOR_TEXT,
  WHEELHOUSE_WINDOW_CURSOR_LEFT_RIGHT,
  WHEELHOUSE_WINDOW_CURSOR_UP_DOWN,
  WHEELHOUSE_WINDOW_CURSOR_DOWN_RIGHT,
  WHEELHOUSE_WINDOW_CURSOR_UP_RIGHT,
  WHEELHOUSE_WINDOW_CURSOR_MOVE,
  WHEELHOUSE_WINDOW_CURSOR_HAND,
  WHEELHOUSE_WINDOW_CURSOR_NO,
} WheelhouseWindowCursor;
extern void wheelhouse_window_set_cursor(uint32_t cursor);

// selection: what was last selected, for a middle click, not the clipboard.
extern void wheelhouse_window_copy(uint32_t selection, WheelhouseWindowText text, WheelhouseWindowText html);
extern WheelhouseWindowText wheelhouse_window_paste(uint32_t selection); // good until the next paste

#endif // WHEELHOUSE_WINDOW_H
