//! One tracker belongs to one resolved attachment. The host owns identity,
//! units and the clock. Each consumer chooses how to interpret a movement.
use glam::{Mat4, Vec3};

#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub world_from_local: Mat4,
    /// Observed driver value. A rotating joint can move without translating.
    pub value: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub position: Vec3,
    pub displacement: Vec3,
    pub delta: f32,
    pub elapsed: u64,
}

#[derive(Default)]
pub struct Tracker {
    previous: Option<(u64, Vec3, f32)>,
}

impl Tracker {
    /// Missing observations break continuity. Repeated ticks cannot emit twice.
    /// Reset the tracker when rebinding an identity or changing clock epochs.
    pub fn observe(
        &mut self,
        tick: u64,
        max_gap: u64,
        pose: Option<Anchor>,
        local: Vec3,
    ) -> Option<Motion> {
        let current = pose.and_then(|a| {
            let position = a.world_from_local.transform_point3(local);
            (position.is_finite() && a.value.is_finite()).then_some((tick, position, a.value))
        });
        let last = self.previous;
        if current.is_some() && last.is_some_and(|(t, ..)| t == tick) {
            return None;
        }
        self.previous = current;
        let (then, old, v) = last?;
        let (_, position, value) = current?;
        let elapsed = tick.checked_sub(then)?;
        if elapsed > max_gap {
            return None;
        }
        let displacement = position - old;
        let delta = value - v;
        if (delta == 0. && displacement == Vec3::ZERO)
            || !delta.is_finite()
            || !displacement.is_finite()
        {
            return None;
        }
        Some(Motion {
            position,
            displacement,
            delta,
            elapsed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_corner_tracks_parent_motion_without_a_control() {
        let mut t = Tracker::default();
        let window = |x| {
            Some(Anchor {
                world_from_local: Mat4::from_translation(Vec3::X * x),
                value: 0.,
            })
        };
        let corner = Vec3::new(120., 80., 0.);
        assert!(t.observe(0, 4, window(4.), corner).is_none());
        let movement = t.observe(2, 4, window(14.), corner).unwrap();
        assert_eq!(movement.position, Vec3::new(134., 80., 0.));
        assert_eq!(movement.displacement, Vec3::X * 10.);
        assert_eq!(movement.delta, 0.);
        for (tick, p) in [
            (2, window(14.)),
            (3, None),
            (4, window(99.)),
            (20, window(0.)),
            (1, window(10.)),
            (2, window(f32::NAN)),
            (3, window(40.)),
        ] {
            assert!(t.observe(tick, 4, p, corner).is_none());
        }
    }
}
