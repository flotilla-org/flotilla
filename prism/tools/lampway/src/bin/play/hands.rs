//! Held keys and a controller become the same quantised input a take stores.
use prism_lampway::ride::{Input, DT};
use winit::keyboard::KeyCode;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Held {
    pub left: bool,
    pub right: bool,
    pub tuck: bool,
    pub brake: bool,
    pub slide: bool,
    /// -1 left to 1 right. Zero leaves steering to the buttons.
    pub stick: f32,
}

impl Held {
    pub fn any(&self) -> bool {
        *self != Self::default()
    }
}

#[derive(Default)]
pub struct Hands {
    pub keys: Held,
    pub pad: Held,
    steer: f32,
}

impl Hands {
    /// Whether the key belongs to the rider.
    pub fn key(&mut self, code: KeyCode, down: bool) -> bool {
        let k = &mut self.keys;
        *match code {
            KeyCode::ArrowLeft | KeyCode::KeyA => &mut k.left,
            KeyCode::ArrowRight | KeyCode::KeyD => &mut k.right,
            KeyCode::ArrowUp | KeyCode::KeyW => &mut k.tuck,
            KeyCode::ArrowDown | KeyCode::KeyS => &mut k.brake,
            KeyCode::Space | KeyCode::ShiftLeft | KeyCode::ShiftRight => &mut k.slide,
            _ => return false,
        } = down;
        true
    }

    /// One tick. A key takes 0.16 s to reach full lock and 0.10 s to let go,
    /// so taps make small corrections. A stick already has every position in
    /// between, so it is followed twice as fast.
    pub fn input(&mut self) -> Input {
        let (k, p) = (self.keys, self.pad);
        let (goal, rate) = if p.stick != 0. {
            (p.stick, 14.)
        } else {
            let goal = f32::from(i8::from(k.right || p.right) - i8::from(k.left || p.left));
            let letting_go = goal == 0. || goal * self.steer < 0.;
            (goal, if letting_go { 10. } else { 6.2 })
        };
        self.steer += (goal - self.steer).clamp(-rate * DT, rate * DT);
        Input {
            steer: (self.steer * 25.).round() as i8 * 4,
            tuck: k.tuck || p.tuck,
            brake: k.brake || p.brake,
            slide: k.slide || p.slide,
        }
    }
}

#[test]
fn a_tap_is_a_small_correction_and_a_hold_is_full_lock() {
    let mut h = Hands::default();
    assert!(h.key(KeyCode::ArrowRight, true));
    let tap = (0..6).map(|_| h.input().steer).last().unwrap();
    assert!((20..50).contains(&tap), "{tap}");
    let hold = (0..30).map(|_| h.input().steer).last().unwrap();
    assert_eq!(hold, 100);
    h.key(KeyCode::ArrowRight, false);
    assert_eq!((0..14).map(|_| h.input().steer).last(), Some(0));
    assert!(!h.key(KeyCode::KeyC, true));
}

#[test]
fn a_stick_holds_part_lock_and_wins_over_keys() {
    let mut h = Hands::default();
    h.key(KeyCode::ArrowRight, true);
    h.pad.stick = -0.4;
    assert_eq!((0..20).map(|_| h.input().steer).last(), Some(-40));
    h.pad.stick = 0.;
    assert_eq!((0..40).map(|_| h.input().steer).last(), Some(100));
}
