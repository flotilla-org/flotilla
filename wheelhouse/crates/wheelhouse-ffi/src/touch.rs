//! Fingers on a screen (docs/design/touch.md): one window's touches in, and
//! what they are to its UI out. Only create allocates.
use wheelhouse_core::touch::{Act, Button, Touch, Under};

/// A finger landed, moved, or lifted.
pub const WHEELHOUSE_TOUCH_BEGIN: u32 = 0;
pub const WHEELHOUSE_TOUCH_MOVE: u32 = 1;
pub const WHEELHOUSE_TOUCH_END: u32 = 2;

/// What a finger landed on, or beside. Zeroed, it is content: a finger's
/// gestures there become what a mouse and a trackpad do.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseTouchUnder {
    /// A boundary near it moves sideways, or up and down: a finger that
    /// moves that way drags it, held at `x`, `y`.
    pub moves_x: u32,
    pub moves_y: u32,
    pub x: f32,
    pub y: f32,
}

/// The pointer is at `x`, `y`.
pub const WHEELHOUSE_TOUCH_POINT: u32 = 0;
pub const WHEELHOUSE_TOUCH_PRESS: u32 = 1;
pub const WHEELHOUSE_TOUCH_RELEASE: u32 = 2;
/// As PRESS and RELEASE, of the right button.
pub const WHEELHOUSE_TOUCH_MENU_PRESS: u32 = 3;
pub const WHEELHOUSE_TOUCH_MENU_RELEASE: u32 = 4;
/// The content under `x`, `y` follows the finger by `dx`, `dy`.
pub const WHEELHOUSE_TOUCH_SCROLL: u32 = 5;
/// What is under `x`, `y` grows by `dx`: 0.1 is a tenth bigger.
pub const WHEELHOUSE_TOUCH_PINCH: u32 = 6;
/// The drag under way is off, and drops nothing.
pub const WHEELHOUSE_TOUCH_CANCEL: u32 = 7;
/// Nothing is under the pointer.
pub const WHEELHOUSE_TOUCH_LEAVE: u32 = 8;

/// One window's fingers. Places are in its points.
pub struct WheelhouseTouch {
    touch: Touch,
    acts: Vec<Act>,
    given: Vec<WheelhouseTouchAct>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseTouchAct {
    /// WHEELHOUSE_TOUCH_POINT and the rest.
    pub kind: u32,
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
}

/// Acts in order, good until the next call on their WheelhouseTouch.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseTouchActs {
    pub v: *const WheelhouseTouchAct,
    pub count: usize,
}

const NONE: WheelhouseTouchActs = WheelhouseTouchActs { v: std::ptr::null(), count: 0 };

fn act(act: &Act) -> WheelhouseTouchAct {
    let of =
        |kind, [x, y]: [f64; 2], [dx, dy]: [f64; 2]| WheelhouseTouchAct { kind, x: x as f32, y: y as f32, dx: dx as f32, dy: dy as f32 };
    let still = [0.0; 2];
    match *act {
        Act::Move(at) => of(WHEELHOUSE_TOUCH_POINT, at, still),
        Act::Press(Button::Left, at) => of(WHEELHOUSE_TOUCH_PRESS, at, still),
        Act::Release(Button::Left, at) => of(WHEELHOUSE_TOUCH_RELEASE, at, still),
        Act::Press(Button::Right, at) => of(WHEELHOUSE_TOUCH_MENU_PRESS, at, still),
        Act::Release(Button::Right, at) => of(WHEELHOUSE_TOUCH_MENU_RELEASE, at, still),
        Act::Scroll { at, by } => of(WHEELHOUSE_TOUCH_SCROLL, at, by),
        Act::Pinch { at, grew } => of(WHEELHOUSE_TOUCH_PINCH, at, [grew, 0.0]),
        Act::Cancel => of(WHEELHOUSE_TOUCH_CANCEL, still, still),
        Act::Leave => of(WHEELHOUSE_TOUCH_LEAVE, still, still),
    }
}

impl WheelhouseTouch {
    fn gives(&mut self, does: impl FnOnce(&mut Touch, &mut Vec<Act>)) -> WheelhouseTouchActs {
        self.acts.clear();
        does(&mut self.touch, &mut self.acts);
        self.given.clear();
        self.given.extend(self.acts.iter().map(act));
        WheelhouseTouchActs { v: self.given.as_ptr(), count: self.given.len() }
    }
}

fn ms(us: u64) -> f64 {
    us as f64 / 1000.0
}

#[no_mangle]
pub extern "C" fn wheelhouse_touch_create() -> *mut WheelhouseTouch {
    // More than one call gives.
    let acts = 8;
    Box::into_raw(Box::new(WheelhouseTouch { touch: Touch::default(), acts: Vec::with_capacity(acts), given: Vec::with_capacity(acts) }))
}

#[no_mangle]
pub unsafe extern "C" fn wheelhouse_touch_free(t: *mut WheelhouseTouch) {
    if !t.is_null() {
        drop(Box::from_raw(t));
    }
}

/// A finger did `phase`, WHEELHOUSE_TOUCH_BEGIN and the rest. `under` counts
/// as it lands. `ignored` as it lands while a mouse button is down, which
/// keeps the pointer.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_touch_finger(
    t: *mut WheelhouseTouch,
    phase: u32,
    finger: u64,
    x: f32,
    y: f32,
    under: WheelhouseTouchUnder,
    ignored: u32,
    now_us: u64,
) -> WheelhouseTouchActs {
    let Some(t) = t.as_mut() else { return NONE };
    let (at, now) = ([f64::from(x), f64::from(y)], ms(now_us));
    if !(x.is_finite() && y.is_finite()) {
        return NONE;
    }
    let along = [under.moves_x != 0, under.moves_y != 0];
    let under = match along {
        [false, false] => Under::Content,
        _ => Under::Handle { at: [f64::from(under.x), f64::from(under.y)], along },
    };
    t.gives(|touch, acts| match phase {
        WHEELHOUSE_TOUCH_BEGIN => touch.begin(finger, at, under, ignored != 0, now, acts),
        WHEELHOUSE_TOUCH_MOVE => touch.moved(finger, at, now, acts),
        WHEELHOUSE_TOUCH_END => touch.end(finger, at, now, acts),
        _ => {}
    })
}

/// The system took every finger back.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_touch_cancel(t: *mut WheelhouseTouch) -> WheelhouseTouchActs {
    t.as_mut().map_or(NONE, |t| t.gives(|touch, acts| touch.cancel(acts)))
}

/// Before each frame: a long press comes due, a glide goes on.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_touch_frame(t: *mut WheelhouseTouch, now_us: u64) -> WheelhouseTouchActs {
    t.as_mut().map_or(NONE, |t| t.gives(|touch, acts| touch.frame(ms(now_us), acts)))
}

/// When to build a frame though no finger moves, or 0.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_touch_due_us(t: *const WheelhouseTouch, now_us: u64) -> u64 {
    t.as_ref().and_then(|t| t.touch.due_ms(ms(now_us))).map_or(0, |due| ((due * 1000.0).ceil() as u64).max(1))
}

/// Whether a finger has the pointer: what a mouse does is left out until it
/// lifts.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_touch_down(t: *const WheelhouseTouch) -> u32 {
    t.as_ref().is_some_and(|t| t.touch.down()) as u32
}
