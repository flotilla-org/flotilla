use hegel::generators as gs;
use hegel::TestCase;

use super::*;

/// One window's fingers, and what its UI has been told.
#[derive(Default)]
struct Glass {
    touch: Touch,
    acts: Vec<Act>,
    ms: f64,
}

impl Glass {
    fn after(&mut self, ms: f64) -> &mut Self {
        self.ms += ms;
        self
    }

    fn down_on(&mut self, id: u64, at: Place, under: Under) -> &mut Self {
        self.touch.begin(id, at, under, false, self.ms, &mut self.acts);
        self
    }

    fn down(&mut self, id: u64, at: Place) -> &mut Self {
        self.down_on(id, at, Under::Content)
    }

    fn to(&mut self, id: u64, at: Place) -> &mut Self {
        self.touch.moved(id, at, self.ms, &mut self.acts);
        self
    }

    fn up(&mut self, id: u64, at: Place) -> &mut Self {
        self.touch.end(id, at, self.ms, &mut self.acts);
        self
    }

    fn frame(&mut self) -> &mut Self {
        self.touch.frame(self.ms, &mut self.acts);
        self
    }

    fn told(&mut self) -> Vec<Act> {
        std::mem::take(&mut self.acts)
    }
}

fn scrolled(acts: &[Act]) -> Place {
    acts.iter().fold([0.0; 2], |sum, act| match act {
        Act::Scroll { by, .. } => [sum[0] + by[0], sum[1] + by[1]],
        _ => sum,
    })
}

const AT: Place = [100.0, 100.0];

#[test]
fn a_tap_clicks_where_it_landed_and_then_the_pointer_leaves() {
    let mut glass = Glass::default();
    glass.down(1, AT).after(80.0).up(1, [103.0, 98.0]);
    assert_eq!(glass.told(), [Act::Move(AT), Act::Press(Button::Left, AT), Act::Release(Button::Left, AT)]);
    assert_eq!(glass.touch.due_ms(glass.ms), Some(glass.ms));
    assert_eq!(glass.after(8.0).frame().told(), [Act::Leave]);
    assert_eq!(glass.touch.due_ms(glass.ms), None);
    assert_eq!(glass.after(8.0).frame().told(), []);
}

#[test]
fn a_finger_that_moves_away_scrolls_and_clicks_nothing() {
    let mut glass = Glass::default();
    glass.down(1, AT).after(16.0).to(1, [100.0, 80.0]).after(16.0).to(1, [100.0, 60.0]).after(100.0).up(1, [100.0, 60.0]);
    // The content follows from where the scroll began.
    assert_eq!(glass.told(), [Act::Move(AT), Act::Scroll { at: AT, by: [0.0, -20.0] }]);
}

#[test]
fn a_scroll_let_go_of_while_moving_glides_on_and_stops() {
    let mut glass = Glass::default();
    glass.down(1, AT);
    for i in 1..=6 {
        glass.after(8.0).to(1, [100.0, 100.0 - 12.0 * f64::from(i)]);
    }
    glass.up(1, [100.0, 28.0]).told();
    let mut frames = 0;
    let mut last = f64::MAX;
    while glass.touch.due_ms(glass.ms).is_some() {
        let by = scrolled(&glass.after(8.0).frame().told())[1];
        assert!(by <= 0.0 && by.abs() <= last, "a glide slows: {by} after {last}");
        last = by.abs();
        frames += 1;
        assert!(frames < 1000);
    }
    assert!(frames > 20);
}

#[test]
fn a_tap_on_a_glide_stops_it_and_clicks_nothing() {
    let mut glass = Glass::default();
    glass.down(1, AT);
    for i in 1..=6 {
        glass.after(8.0).to(1, [100.0, 100.0 - 12.0 * f64::from(i)]);
    }
    glass.up(1, [100.0, 28.0]).after(16.0).frame().told();
    glass.down(2, AT).after(30.0).frame().up(2, AT);
    assert_eq!(glass.told(), [Act::Move(AT)]);
    assert_eq!(glass.after(16.0).frame().told(), [Act::Leave]);
}

#[test]
fn a_scroll_along_one_axis_keeps_to_it_and_a_slanted_one_has_both() {
    let mut glass = Glass::default();
    glass.down(1, AT).after(8.0).to(1, [103.0, 80.0]).after(8.0).to(1, [130.0, 60.0]);
    assert_eq!(scrolled(&glass.told()), [0.0, -20.0]);
    let mut glass = Glass::default();
    glass.down(1, AT).after(8.0).to(1, [115.0, 85.0]).after(8.0).to(1, [130.0, 60.0]);
    assert_eq!(scrolled(&glass.told()), [15.0, -25.0]);
}

/// A flick, which then glides on for `ms`.
fn gliding(ms: f64) -> Glass {
    let mut glass = Glass::default();
    glass.down(1, AT);
    for i in 1..=6 {
        glass.after(8.0).to(1, [100.0, 100.0 - 12.0 * f64::from(i)]);
    }
    glass.up(1, [100.0, 28.0]);
    for _ in 0..(ms / 8.0) as u32 {
        glass.after(8.0).frame();
    }
    glass.told();
    glass
}

#[test]
fn a_tap_as_a_glide_dies_away_clicks() {
    let mut glass = gliding(1200.0);
    assert!(glass.touch.due_ms(glass.ms).is_some(), "it still glides");
    glass.down(2, AT).after(30.0).up(2, AT);
    assert_eq!(glass.told(), [Act::Move(AT), Act::Press(Button::Left, AT), Act::Release(Button::Left, AT)]);
}

#[test]
fn a_long_press_on_a_glide_is_one() {
    let mut glass = gliding(16.0);
    glass.down(2, AT).after(LONG_PRESS_MS).frame().up(2, AT);
    assert_eq!(glass.told()[1], Act::Press(Button::Right, AT));
}

#[test]
fn a_long_press_opens_a_menu_when_it_lifts() {
    let mut glass = Glass::default();
    glass.down(1, AT);
    assert_eq!(glass.touch.due_ms(glass.ms), Some(LONG_PRESS_MS));
    glass.after(LONG_PRESS_MS).frame().after(20.0).up(1, AT);
    assert_eq!(glass.told(), [Act::Move(AT), Act::Press(Button::Right, AT), Act::Release(Button::Right, AT)]);
    // The same with no frame in between.
    let mut glass = Glass::default();
    glass.down(1, AT).after(LONG_PRESS_MS + 20.0).up(1, AT);
    assert_eq!(glass.told()[1], Act::Press(Button::Right, AT));
}

#[test]
fn a_long_press_that_then_moves_drags_from_where_it_landed() {
    let mut glass = Glass::default();
    let to = [140.0, 100.0];
    glass.down(1, AT).after(LONG_PRESS_MS).to(1, to).up(1, to);
    assert_eq!(glass.told(), [Act::Move(AT), Act::Press(Button::Left, AT), Act::Move(to), Act::Release(Button::Left, to)]);
}

/// A boundary that moves sideways, 5 points left of [`AT`].
const BOUNDARY: Under = Under::Handle { at: [95.0, 100.0], along: [true, false] };

#[test]
fn a_boundary_near_the_finger_moves_with_it() {
    let mut glass = Glass::default();
    glass.down_on(1, AT, BOUNDARY).to(1, [104.0, 100.0]).to(1, [110.0, 101.0]).up(1, [110.0, 101.0]);
    let at = [95.0, 100.0];
    assert_eq!(
        glass.told(),
        [
            Act::Move(AT),
            Act::Move(at),
            Act::Press(Button::Left, at),
            Act::Move([99.0, 100.0]),
            Act::Move([105.0, 101.0]),
            Act::Release(Button::Left, [105.0, 101.0])
        ]
    );
}

#[test]
fn beside_a_boundary_a_tap_and_a_scroll_are_the_contents() {
    let mut glass = Glass::default();
    glass.down_on(1, AT, BOUNDARY).up(1, AT);
    assert_eq!(glass.told(), [Act::Move(AT), Act::Press(Button::Left, AT), Act::Release(Button::Left, AT)]);
    glass.down_on(1, AT, BOUNDARY).after(8.0).to(1, [100.0, 80.0]).after(8.0).to(1, [100.0, 70.0]);
    assert_eq!(scrolled(&glass.told()), [0.0, -10.0]);
}

#[test]
fn two_fingers_zoom_about_their_middle_and_carry_it_along() {
    let mut glass = Glass::default();
    glass.down(1, [0.0, 0.0]).down(2, [100.0, 0.0]).told();
    glass.to(2, [200.0, 0.0]);
    assert_eq!(glass.told(), [Act::Scroll { at: [100.0, 0.0], by: [50.0, 0.0] }, Act::Pinch { at: [100.0, 0.0], grew: 1.0 }]);
    // One lifting ends it; the other does nothing more.
    glass.up(1, [0.0, 0.0]).to(2, [300.0, 0.0]).up(2, [300.0, 0.0]);
    assert_eq!(glass.told(), []);
}

#[test]
fn a_cancelled_drag_drops_nothing() {
    let mut glass = Glass::default();
    glass.down_on(1, AT, BOUNDARY).to(1, [120.0, 100.0]).told();
    glass.touch.cancel(&mut glass.acts);
    glass.to(1, [0.0, 0.0]).up(1, [0.0, 0.0]);
    assert_eq!(glass.told(), [Act::Cancel]);
    assert_eq!(glass.frame().told(), [Act::Leave]);
}

#[test]
fn a_finger_does_nothing_while_a_mouse_button_is_down() {
    let mut glass = Glass::default();
    glass.touch.begin(1, AT, Under::Content, true, 0.0, &mut glass.acts);
    assert!(!glass.touch.down());
    glass.to(1, [0.0, 0.0]).up(1, [0.0, 0.0]);
    assert_eq!(glass.frame().told(), []);
    glass.down(1, AT).up(1, AT);
    assert_eq!(glass.told().len(), 3);
}

/// Whatever fingers do, and in whatever order the system reports it, each
/// press is let go of or cancelled before the next, and once every finger is
/// up all of it comes to rest with the pointer gone.
#[hegel::test(test_cases = 2000)]
fn every_press_is_released_and_all_comes_to_rest(tc: TestCase) {
    let mut glass = Glass::default();
    let mut pressed = None;
    let mut check = |acts: Vec<Act>| {
        for act in acts {
            match act {
                Act::Press(button, _) => assert_eq!(pressed.replace(button), None),
                Act::Release(button, _) => assert_eq!(pressed.take(), Some(button)),
                Act::Cancel => assert_eq!(pressed.take(), Some(Button::Left)),
                Act::Move(at) => assert!(at.iter().all(|v| v.is_finite())),
                Act::Scroll { at, by } => assert!(at.iter().chain(&by).all(|v| v.is_finite())),
                Act::Pinch { grew, .. } => assert!(grew.is_finite() && grew > -1.0),
                Act::Leave => assert_eq!(pressed, None),
            }
        }
    };
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(40));
    for _ in 0..steps {
        let place = || f64::from(tc.draw(gs::integers::<i32>().min_value(0).max_value(400)));
        let id = u64::from(tc.draw(gs::integers::<u32>().min_value(1).max_value(3)));
        glass.after(f64::from(tc.draw(gs::integers::<u32>().min_value(0).max_value(300))));
        match tc.draw(gs::integers::<u32>().min_value(0).max_value(9)) {
            0..=2 => {
                let under = if tc.draw(gs::booleans()) {
                    Under::Handle { at: [place(), place()], along: [tc.draw(gs::booleans()), tc.draw(gs::booleans())] }
                } else {
                    Under::Content
                };
                glass.touch.begin(
                    id,
                    [place(), place()],
                    under,
                    tc.draw(gs::integers::<u32>().min_value(0).max_value(9)) == 0,
                    glass.ms,
                    &mut glass.acts,
                );
            }
            3..=5 => _ = glass.to(id, [place(), place()]),
            6..=7 => _ = glass.up(id, [place(), place()]),
            8 => _ = glass.frame(),
            _ => glass.touch.cancel(&mut glass.acts),
        }
        check(glass.told());
    }
    for id in 1..=3 {
        check(glass.up(id, [0.0, 0.0]).told());
    }
    for _ in 0..4000 {
        check(glass.after(8.0).frame().told());
    }
    assert_eq!((glass.touch.due_ms(glass.ms), glass.touch.down(), pressed), (None, false, None));
}
