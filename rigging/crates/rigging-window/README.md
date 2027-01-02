# rigging-window

Windows from the operating system: what a native program with its own renderer
needs around it. It has windows and popups, pointers, fingers and pens, keys and
text input, menus, the clipboard, and one wait that a thread can wake. It draws
nothing. macOS, iPadOS and iOS have a layer, over AppKit and UIKit; other
platforms compile, and answer `Unsupported`.

## The program

A program is an `App`. The layer calls it, on the main thread, and never from
inside another of its own calls.

```rust,no_run
use rigging_window::*;

struct Hello;

impl App for Hello {
    fn turn(&mut self, wm: &mut Wm, events: Events<'_>) -> Wait {
        for event in events.list {
            match event.what {
                What::Key { key: Key::Escape, down: true, .. } => return Wait::Exit(0),
                What::CloseAsked => return Wait::Exit(0),
                What::Changed => { /* wm.window(..) has the new size: draw */ }
                _ => {}
            }
        }
        Wait::ForEvent
    }
}

run(Options::default(), |wm| {
    let id = wm.open(&WindowSpec { title: "Hello", ..WindowSpec::default() }).expect("a window");
    wm.change(id, Change::Shown(true)).expect("shown");
    Hello
})
```

- `turn` gets everything that has happened since the last one, in order, and
  answers when it wants the next: `ForEvent`, `Until` a time, or `Exit`. Nothing
  happening means no turns and no allocation.
- `Wm` is the system, as it was when the turn began. What a turn `change`s is
  done after it, in order, and shows in the next turn's facts. Opening, closing
  and placing popups happen at once.
- `Waker` is for other threads. Its bits collect until the next turn, which gets
  them as one `Woken`.
- `suspend` is the system about to stop the program: what it does is done before
  the system goes on. There are no turns after it until `Resume`.
- `Stepper` runs the same turns one at a time, for tests and for programs that
  own their loop. The iPad and iPhone have none.

Positions are in points from a window's top left, y down. A popup's input is its
owner's, in its owner's coordinates. Text offsets are UTF-16.

## Text

`App::text` answers with what the keyboard writes in, a `TextInput`. The system
asks it for its text, its selection and where things are, and tells it to insert,
mark, select and delete. Its `revision` changes with every change of its own, and
that is how the layer knows to tell the system. A key goes to the input method
first unless it is plainly the program's; what the program gets as `Key` was not
typed.

When a program answers with a different input, or none, it has to finish the last
one's half-typed text itself.

## What each platform can't do

macOS:

- Fingers on a touch screen need macOS 27; before it they come as a mouse.
- A press that begins a live resize or a text menu ends as `Cancel`, for AppKit
  takes its release.
- With `Options { accessory: true, activate: false }` a program never takes the
  keyboard, and so has no dead keys.

iPadOS and iOS:

- No popups, menus, cursor shapes, selection clipboard, monitors or window
  positions: those answer `Unsupported` or nothing. A program draws its popups in
  its window.
- `open` takes the window the system has given the program. Another one can only
  come from the user, as `Opened`.
- A held key on a hardware keyboard repeats when it types, but not when it is the
  program's.
- Scrolling after the fingers have left a trackpad isn't told apart (`coasting`).
- The system's own selection handles and magnifier aren't shown.
- Only the simulator's build is scripted, and Buck does not build this module.

## The example

`examples/window` is one program for both, with a line of text to write in, a
mark under each finger or the pointer, and what happened last.

```sh
cargo run -p rigging-window --example window
cargo run -p rigging-window --example window -- --drive /some/folder

app=$(rigging/crates/rigging-window/examples/window/ipad.sh)
xcrun simctl install booted "$app"
xcrun simctl launch --console-pty booted work.flotilla.rigging-window.example
```

With `--drive` it drives itself and says what worked.

`tests/mac.rs` posts made-up events to its own process. It needs a login session
with a screen, and shows a window briefly without taking the keyboard.
