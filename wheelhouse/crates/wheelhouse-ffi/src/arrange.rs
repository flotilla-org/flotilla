//! Arrange mode (docs/design/arrange-mode.md): a window's state, and how a
//! panel's bar is laid out in the room it has. No call here but create
//! allocates.
use super::*;
use wheelhouse_core::arrange::{self, Arrange, Room, Shown, CONTROLS};

/// A bar's controls after its drag handle, in order: indices of
/// WheelhouseArrangeRoom's and WheelhouseArrangeBar's `controls`.
pub const WHEELHOUSE_ARRANGE_SWAP: u32 = 0;
pub const WHEELHOUSE_ARRANGE_DOCK: u32 = 1;
pub const WHEELHOUSE_ARRANGE_FILL: u32 = 2;
/// The ⋯ menu, which has every one of them.
pub const WHEELHOUSE_ARRANGE_MORE: u32 = 3;
pub const WHEELHOUSE_ARRANGE_CLOSE: u32 = 4;
pub const WHEELHOUSE_ARRANGE_CONTROLS: usize = 5;
const _: () = assert!(WHEELHOUSE_ARRANGE_CONTROLS == CONTROLS && WHEELHOUSE_ARRANGE_CLOSE == arrange::Control::Close as u32);

/// One window's Arrange mode. It is never saved.
pub struct WheelhouseArrange(Arrange);

/// What the window's next frame shows. IDs are the host's; 0 is none.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseArrangeShown {
    /// The Visible Workspace: 0 while the window shows none at its own size,
    /// as in the overview.
    pub workspace: u64,
    /// Its Active Panel.
    pub panel: u64,
    /// Whether a drag is under way.
    pub dragging: u32,
    pub now_us: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseArrangeState {
    /// The bars show, and views take no clicks or typing.
    pub arranging: u32,
    /// They show only while the look keys are held.
    pub looking: u32,
    /// The panel that fills the workspace, or 0.
    pub filled: u64,
    /// When to build a frame for the look keys' wait to end, or 0.
    pub due_us: u64,
}

/// The room a bar has, in any one unit.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseArrangeRoom {
    pub length: f32,
    /// The drag handle showing enough of the panel's name, and with none.
    pub handle: f32,
    pub grip: f32,
    /// Each control's length by WHEELHOUSE_ARRANGE_*, or 0 where the bar has
    /// none.
    pub controls: [f32; WHEELHOUSE_ARRANGE_CONTROLS],
}

/// A bar laid out: 0 for a control only the ⋯ menu has. The handle and
/// Close always have a length.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseArrangeBar {
    pub handle: f32,
    pub controls: [f32; WHEELHOUSE_ARRANGE_CONTROLS],
}

#[no_mangle]
pub extern "C" fn wheelhouse_arrange_create() -> *mut WheelhouseArrange {
    Box::into_raw(Box::new(WheelhouseArrange(Arrange::default())))
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_free(a: *mut WheelhouseArrange) {
    if !a.is_null() {
        drop(Box::from_raw(a));
    }
}

/// The command: turns it on or off. While the look keys show the bars, it
/// keeps them.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_toggle(a: *mut WheelhouseArrange) {
    if let Some(a) = a.as_mut() {
        a.0.toggle();
    }
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_leave(a: *mut WheelhouseArrange) {
    if let Some(a) = a.as_mut() {
        a.0.leave();
    }
}

/// Whether the look keys, and no other modifier, are down now. A window that
/// loses the keyboard reports them up.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_look_keys(a: *mut WheelhouseArrange, down: u32, dragging: u32, now_us: u64) {
    if let Some(a) = a.as_mut() {
        a.0.look_keys(down != 0, dragging != 0, now_us);
    }
}

/// A key that is not a modifier was pressed.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_key_pressed(a: *mut WheelhouseArrange, now_us: u64) {
    if let Some(a) = a.as_mut() {
        a.0.key_pressed(now_us);
    }
}

/// Fills `workspace` with `panel`, or shows every panel again when it
/// already does. It also ends when another panel becomes the Active Panel.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_fill(a: *mut WheelhouseArrange, workspace: u64, panel: u64) {
    if let Some(a) = a.as_mut() {
        a.0.fill(workspace, panel);
    }
}

/// Settles the mode for a frame about to be built, and says what it shows.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_frame(a: *mut WheelhouseArrange, shown: WheelhouseArrangeShown) -> WheelhouseArrangeState {
    if let Some(a) = a.as_mut() {
        let WheelhouseArrangeShown { workspace, panel, dragging, now_us } = shown;
        a.0.frame(Shown { workspace, panel, dragging: dragging != 0, now_us });
    }
    wheelhouse_arrange_state(a)
}

/// What it shows now, between frames.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_arrange_state(a: *const WheelhouseArrange) -> WheelhouseArrangeState {
    let a = a.as_ref().map_or_else(Arrange::default, |a| a.0);
    WheelhouseArrangeState {
        arranging: a.arranging() as u32,
        looking: a.looking() as u32,
        filled: a.filled().unwrap_or(0),
        due_us: a.due_us().unwrap_or(0),
    }
}

/// Which controls a panel's bar has, as a bit for each WHEELHOUSE_ARRANGE_*:
/// `panels` is how many its area has, `docks` whether its View has a View
/// Dock, and `fills` whether its area is the workspace's own.
#[no_mangle]
pub extern "C" fn wheelhouse_arrange_offered(panels: usize, docks: u32, fills: u32) -> u32 {
    arrange::offered(panels, docks != 0, fills != 0).iter().enumerate().fold(0, |bits, (i, on)| bits | (*on as u32) << i)
}

/// Lays out a bar. As its room runs out controls go to the ⋯ menu, then the
/// handle gives up its name, then ⋯ goes.
#[no_mangle]
pub extern "C" fn wheelhouse_arrange_bar(room: WheelhouseArrangeRoom) -> WheelhouseArrangeBar {
    let WheelhouseArrangeRoom { length, handle, grip, controls } = room;
    let bar = arrange::bar(&Room { length, handle, grip, controls });
    WheelhouseArrangeBar { handle: bar.handle, controls: bar.controls }
}
