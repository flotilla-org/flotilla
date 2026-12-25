//! What fingers on a screen mean: one window's touches in, and out the
//! pointer moves, clicks, scrolls and pinches its UI already takes from a
//! mouse and a trackpad (docs/design/touch.md). Places are in points, times
//! in milliseconds on any one clock.
use crate::scroller::{Extent, Range, Scroller};

/// A finger that moves no further than this is still where it landed.
pub const SLOP: f64 = 10.0;
/// As [`SLOP`], for one on or beside a handle.
pub const HANDLE_SLOP: f64 = 3.0;
/// Held still this long, a finger is a long press.
pub const LONG_PRESS_MS: f64 = 500.0;
/// A scroll that starts this much more along one axis than the other keeps
/// to it.
const AXIS_LOCK: f64 = 2.0;
/// Fingers nearer than this are as far apart as this: their distance is too
/// small to divide by.
const PINCH_MIN: f64 = 20.0;
/// A tap on a glide this fast, in points a millisecond, only stops it. The
/// last second of a glide is slower, and looks still.
const CATCH_SPEED: f64 = 0.1;
/// How many fingers are followed; more are ignored.
pub const FINGERS: usize = 10;

const EXTENT: Extent = Extent { length: 1.0, point: 1.0 };
/// The scroller sets no ends: only the view under the finger knows its own.
const UNBOUNDED: Range = Range { lo: f64::MIN, hi: f64::MAX };

pub type Place = [f64; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

/// What a finger landed on, as its UI answers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Under {
    /// A finger's gestures become what a mouse and a trackpad do.
    Content,
    /// As content, beside or on a boundary: a finger that moves along
    /// `along` drags that, held at `at`. A boundary is thinner than a
    /// finger, so `at` is on it where the finger may only be near.
    Handle { at: Place, along: [bool; 2] },
}

/// What the UI is told, as if by a mouse or a trackpad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    /// The pointer is here.
    Move(Place),
    Press(Button, Place),
    Release(Button, Place),
    /// The content under `at` follows the finger by `by`.
    Scroll {
        at: Place,
        by: Place,
    },
    /// What is under `at` grows by this much: 0.1 is a tenth bigger.
    Pinch {
        at: Place,
        grew: f64,
    },
    /// The drag under way is off; nothing is dropped.
    Cancel,
    /// No finger is on anything: nothing is under the pointer.
    Leave,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Finger {
    id: u64,
    at: Place,
}

/// One gesture. It starts with the first finger down and lasts until every
/// finger is up.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Hand {
    /// No finger is down.
    Up,
    /// One finger, still where it landed. `caught` when it stopped a glide,
    /// and so is no tap.
    Landed { id: u64, start: Place, under: Under, ms: f64, caught: bool },
    /// It stayed until it was a long press.
    Held { id: u64, start: Place },
    /// It drags what it landed on, the left button down, `off` from it.
    Drags { id: u64, off: Place },
    /// It scrolls, or did and glides on: `id` is none then.
    Scrolls { id: Option<u64>, start: Place, from: Place, along: [bool; 2], axes: [Scroller; 2] },
    /// Two fingers.
    Pinches { ids: [u64; 2], apart: f64, middle: Place },
    /// Over, but for the fingers still down.
    Spent,
}

#[derive(Debug)]
pub struct Touch {
    /// Those down, in the order they landed.
    fingers: smallvec::SmallVec<[Finger; FINGERS]>,
    hand: Hand,
    /// The pointer is on something, put there by a finger.
    pointing: bool,
}

impl Default for Touch {
    fn default() -> Self {
        Self { fingers: Default::default(), hand: Hand::Up, pointing: false }
    }
}

fn apart(a: Place, b: Place) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn middle(a: Place, b: Place) -> Place {
    [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
}

impl Touch {
    /// A finger landed. `ignored` when a mouse button is down, which then
    /// has the pointer to itself.
    pub fn begin(&mut self, id: u64, at: Place, under: Under, ignored: bool, now_ms: f64, acts: &mut Vec<Act>) {
        // Its end was lost.
        if self.fingers.iter().any(|f| f.id == id) {
            self.end(id, at, now_ms, acts);
        }
        if self.fingers.len() == FINGERS {
            return;
        }
        self.fingers.push(Finger { id, at });
        match self.hand {
            _ if ignored && self.fingers.len() == 1 => self.hand = Hand::Spent,
            Hand::Up => self.land(id, at, under, false, now_ms, acts),
            Hand::Scrolls { id: None, axes: [x, y], .. } => {
                let caught = x.speed().hypot(y.speed()) >= CATCH_SPEED;
                self.land(id, at, under, caught, now_ms, acts);
            }
            Hand::Landed { .. } | Hand::Scrolls { .. } => {
                let [a, b] = [self.fingers[0], self.fingers[1]];
                let middle = middle(a.at, b.at);
                self.hand = Hand::Pinches { ids: [a.id, b.id], apart: apart(a.at, b.at).max(PINCH_MIN), middle };
                self.point(middle, acts);
            }
            Hand::Held { .. } | Hand::Drags { .. } | Hand::Pinches { .. } | Hand::Spent => {}
        }
    }

    fn land(&mut self, id: u64, at: Place, under: Under, caught: bool, now_ms: f64, acts: &mut Vec<Act>) {
        self.point(at, acts);
        self.hand = Hand::Landed { id, start: at, under, ms: now_ms, caught };
    }

    fn point(&mut self, at: Place, acts: &mut Vec<Act>) {
        self.pointing = true;
        acts.push(Act::Move(at));
    }

    /// Takes hold of what is at `grip` for a finger that landed at `start`.
    fn drag(&mut self, id: u64, start: Place, grip: Place, at: Place, acts: &mut Vec<Act>) {
        let off = [grip[0] - start[0], grip[1] - start[1]];
        if grip != start {
            self.point(grip, acts);
        }
        acts.push(Act::Press(Button::Left, grip));
        self.hand = Hand::Drags { id, off };
        self.point([at[0] + off[0], at[1] + off[1]], acts);
    }

    pub fn moved(&mut self, id: u64, at: Place, now_ms: f64, acts: &mut Vec<Act>) {
        self.hold(now_ms);
        let Some(finger) = self.fingers.iter_mut().find(|f| f.id == id) else { return };
        if finger.at == at {
            return;
        }
        finger.at = at;
        if let Hand::Landed { id: of, start, under: Under::Handle { at: grip, along }, .. } = self.hand {
            let by = [(at[0] - start[0]).abs(), (at[1] - start[1]).abs()];
            if of == id && apart(start, at) > HANDLE_SLOP && along[usize::from(by[1] > by[0])] {
                self.drag(id, start, grip, at, acts);
                return;
            }
        }
        match &mut self.hand {
            Hand::Landed { id: of, start, .. } if *of == id && apart(*start, at) > SLOP => {
                let by = [(at[0] - start[0]).abs(), (at[1] - start[1]).abs()];
                let along = [by[1] < by[0] * AXIS_LOCK, by[0] < by[1] * AXIS_LOCK];
                let mut axes = [Scroller::at(0.0); 2];
                axes.iter_mut().for_each(|axis| _ = axis.grab(EXTENT, now_ms));
                // From here, not from where it landed: the content doesn't
                // jump to catch up with it.
                self.hand = Hand::Scrolls { id: Some(id), start: *start, from: at, along, axes };
            }
            Hand::Scrolls { id: Some(of), start, from, along, axes } if *of == id => {
                let mut by = [0.0; 2];
                for i in 0..2 {
                    if along[i] {
                        let was = axes[i].place();
                        axes[i].drag(at[i] - from[i], UNBOUNDED, EXTENT, now_ms);
                        by[i] = axes[i].place() - was;
                    }
                }
                if by != [0.0; 2] {
                    acts.push(Act::Scroll { at: *start, by });
                }
            }
            Hand::Held { id: of, start } if *of == id && apart(*start, at) > SLOP => {
                let start = *start;
                self.drag(id, start, start, at, acts);
            }
            Hand::Drags { id: of, off } if *of == id => {
                let to = [at[0] + off[0], at[1] + off[1]];
                self.point(to, acts);
            }
            Hand::Pinches { ids, apart: was_apart, middle: was } if ids.contains(&id) => {
                let of = |id| self.fingers.iter().find(|f| f.id == id).map_or(at, |f| f.at);
                let (a, b) = (of(ids[0]), of(ids[1]));
                let (now_apart, now) = (apart(a, b).max(PINCH_MIN), middle(a, b));
                let by = [now[0] - was[0], now[1] - was[1]];
                if by != [0.0; 2] {
                    acts.push(Act::Scroll { at: now, by });
                }
                if now_apart != *was_apart {
                    acts.push(Act::Pinch { at: now, grew: now_apart / *was_apart - 1.0 });
                }
                (*was_apart, *was) = (now_apart, now);
            }
            _ => {}
        }
    }

    pub fn end(&mut self, id: u64, at: Place, now_ms: f64, acts: &mut Vec<Act>) {
        self.moved(id, at, now_ms, acts);
        let Some(i) = self.fingers.iter().position(|f| f.id == id) else { return };
        self.fingers.remove(i);
        match &mut self.hand {
            Hand::Landed { id: of, start, caught, .. } if *of == id => {
                if !*caught {
                    acts.extend([Act::Press(Button::Left, *start), Act::Release(Button::Left, *start)]);
                }
                self.hand = Hand::Spent;
            }
            Hand::Held { id: of, start } if *of == id => {
                acts.extend([Act::Press(Button::Right, *start), Act::Release(Button::Right, *start)]);
                self.hand = Hand::Spent;
            }
            Hand::Drags { id: of, off } if *of == id => {
                acts.push(Act::Release(Button::Left, [at[0] + off[0], at[1] + off[1]]));
                self.hand = Hand::Spent;
            }
            Hand::Scrolls { id: of, axes, .. } if *of == Some(id) => {
                *of = None;
                axes.iter_mut().for_each(|axis| axis.release(true, now_ms));
                if !axes.iter().any(Scroller::moving) {
                    self.hand = Hand::Spent;
                }
            }
            Hand::Pinches { ids, .. } if ids.contains(&id) => self.hand = Hand::Spent,
            _ => {}
        }
        self.settle();
    }

    /// The system took the touches back, or the window can't take them.
    pub fn cancel(&mut self, acts: &mut Vec<Act>) {
        if let Hand::Drags { .. } = self.hand {
            acts.push(Act::Cancel);
        }
        self.fingers.clear();
        self.hand = Hand::Up;
    }

    /// Before a frame: what only time changes. A host acts on [`Act::Leave`]
    /// from its next frame, so that this one still has the pointer where a
    /// finger let go.
    pub fn frame(&mut self, now_ms: f64, acts: &mut Vec<Act>) {
        self.hold(now_ms);
        if let Hand::Scrolls { id: None, start, axes, .. } = &mut self.hand {
            let was = axes.map(|axis| axis.place());
            axes.iter_mut().for_each(|axis| axis.advance(UNBOUNDED, EXTENT, now_ms));
            let by = [axes[0].place() - was[0], axes[1].place() - was[1]];
            if by != [0.0; 2] {
                acts.push(Act::Scroll { at: *start, by });
            }
            if !axes.iter().any(Scroller::moving) {
                self.hand = Hand::Up;
            }
        } else if self.pointing && self.hand == Hand::Up {
            self.pointing = false;
            acts.push(Act::Leave);
        }
    }

    /// When the next [`Self::frame`] has something to do, with no finger
    /// moving.
    pub fn due_ms(&self, now_ms: f64) -> Option<f64> {
        match self.hand {
            Hand::Landed { ms, .. } => Some(ms + LONG_PRESS_MS),
            Hand::Scrolls { id: None, .. } => Some(now_ms),
            Hand::Up if self.pointing => Some(now_ms),
            _ => None,
        }
    }

    /// A finger is down: what a mouse does is left out until it lifts.
    pub fn down(&self) -> bool {
        !self.fingers.is_empty() && self.hand != Hand::Spent
    }

    /// A finger that didn't move while it was down long enough holds, though
    /// no frame came in between.
    fn hold(&mut self, now_ms: f64) {
        if let Hand::Landed { id, start, ms, .. } = self.hand {
            if now_ms - ms >= LONG_PRESS_MS {
                self.hand = Hand::Held { id, start };
            }
        }
    }

    fn settle(&mut self) {
        if self.fingers.is_empty() && self.hand == Hand::Spent {
            self.hand = Hand::Up;
        }
    }
}

#[cfg(test)]
mod tests;
