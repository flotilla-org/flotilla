# Touch

Fingers on a screen do what a mouse and a trackpad do. macOS 27 is the first
platform: from it on, a touch display or an iPad used as a display sends an
application its touches.

## What each gesture does

| Fingers | What the UI gets |
|---|---|
| A tap | A click |
| A finger that moves | A precise scroll of what it landed on, which glides on after it lifts. One that starts along an axis keeps to it. A tap stops the glide and clicks nothing, but for its slow end, where it is a tap |
| A long press | A right click, when it lifts |
| A long press that then moves | A drag with the left button, from where it landed: this is how a panel, a tab or a row moves, and how text is selected |
| A finger that lands within 12 points of a boundary and moves across it | A drag of the boundary |
| Two fingers | A pinch about their middle, and a scroll with it |
| A finger on a window's bare title bar | It moves the window |

A boundary is thinner than a finger, so one near it holds it. A finger there
that moves along the boundary, or only taps, is for the content.

There is no hover. After the last finger lifts, nothing is under the pointer
until a mouse moves.

## Who does what

- **The window manager** sends each finger as `WM_EventKind_Touch`. On macOS
  that is a gesture recognizer on each window (`mac_touch.c`), because AppKit
  gives direct touches to recognizers alone, not to event monitors or the
  responder chain. `NSIsTouchNative` in the `Info.plist` stops AppKit from
  sending a mouse's events for the same fingers. There is no check of the
  system's version: before macOS 27 no direct touch comes.
- **The core** (`wheelhouse-core`'s `touch`) decides what the fingers mean.
  It takes the time as an argument and returns when it next needs a frame, so
  it has no timer. Each window has its own.
- **The shell** (`uishell_touch.c`) tells the core what a finger landed on,
  and puts what the core returns among the frame's events before anything
  reads them, as a mouse's and a trackpad's. So a View, a web page or a drag
  needs no code of its own.

The UI has one pointer. While a finger has it the mouse does nothing, and
fingers that land while a mouse button is down do nothing.

## Not yet

- A View or control that takes fingers itself, such as a drawing surface, a
  map or a web page with its own gestures. `Under` in the core is where that
  goes: what a finger landed on already decides what the finger means, and a
  third answer, fingers as they are, would send them on.
- Controls sized for fingers, a stretch at the ends of a scroll, and an
  on-screen keyboard.
- Other platforms. They need only the window manager's part.
