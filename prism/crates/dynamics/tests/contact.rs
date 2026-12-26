//! Two art-independent bodies, one world step. A world per object cannot pass.
use glam::Vec3;
use prism_dynamics::Simulation;

fn collide(boost: f32, observers: usize) -> (f32, f32) {
    let mut sim = Simulation::new(120, Vec3::ZERO);
    let a = sim.cuboid(-Vec3::X, Vec3::ONE, 2.);
    let b = sim.cuboid(Vec3::X, Vec3::ONE, 3.);
    sim.impulse(a, -Vec3::X, Vec3::X * (2. * (boost + 2.)));
    sim.impulse(b, Vec3::X, Vec3::X * (3. * boost));
    for tick in 0..120 {
        sim.step();
        for observer in 0..observers {
            if tick % (observer + 1) == 0 {
                std::hint::black_box(sim.point(a, Vec3::X * 0.5));
                std::hint::black_box(sim.pose(b));
            }
        }
        assert!(sim.pose(b).position.x - sim.pose(a).position.x > 0.97);
    }
    let va = sim.point(a, Vec3::ZERO).1.x;
    let vb = sim.point(b, Vec3::ZERO).1.x;
    assert!(vb > boost + 0.5);
    assert!((2. * va + 3. * vb - (4. + 5. * boost)).abs() < 0.001);
    (va - boost, vb - boost)
}

#[test]
fn shared_contact_preserves_momentum_and_observer_independence() {
    let rest = collide(0., 0);
    assert_eq!(rest, collide(0., 5));
    let moving = collide(1.5, 5);
    assert!(
        (moving.0 - rest.0).abs() < 0.01 && (moving.1 - rest.1).abs() < 0.01,
        "{rest:?} {moving:?}"
    );
}

#[test]
fn foreign_impulse_cannot_move_a_local_body() {
    let mut a = Simulation::new(120, Vec3::ZERO);
    let mut b = Simulation::new(120, Vec3::ZERO);
    let local = a.cuboid(Vec3::ZERO, Vec3::ONE, 1.);
    let foreign = b.cuboid(Vec3::ZERO, Vec3::ONE, 1.);
    let rejected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        a.impulse(foreign, Vec3::ZERO, Vec3::X);
    }));
    assert_eq!(a.point(local, Vec3::ZERO).1, Vec3::ZERO);
    assert!(rejected.is_err());
}

#[test]
fn replacement_does_not_reuse_a_retired_owner() {
    let retired = Simulation::new(120, Vec3::ZERO).cuboid(Vec3::ZERO, Vec3::ONE, 1.);
    let mut live = Simulation::new(120, Vec3::ZERO);
    let body = live.cuboid(Vec3::ZERO, Vec3::ONE, 1.);
    let moved = Box::new(live);
    assert!(moved.owns(body));
    assert!(!moved.owns(retired));
}

#[test]
fn independent_supports_read_one_velocity_before_the_step() {
    let mut sim = Simulation::new(120, Vec3::ZERO);
    let body = sim.cuboid(Vec3::ZERO, Vec3::ONE, 2.);
    // Two springs authored independently at opposite ends of one body.
    for x in [-0.5, 0.5] {
        let (point, velocity) = sim.point(body, x * Vec3::X);
        assert_eq!(velocity, Vec3::ZERO);
        sim.force(body, point, Vec3::Y * 120.);
    }
    assert_eq!(sim.point(body, Vec3::ZERO).1, Vec3::ZERO);
    for _ in 0..2 {
        sim.step();
        for x in [-0.5, 0.5] {
            assert!((sim.point(body, x * Vec3::X).1 - Vec3::Y).length() < 1e-5);
        }
    }
}

#[test]
fn a_bridge_attributes_load_to_each_moving_support() {
    let mut sim = Simulation::new(120, Vec3::ZERO);
    let left = sim.cuboid(-Vec3::X, Vec3::ONE, 2.);
    let bridge = sim.cuboid(Vec3::Y, Vec3::new(4., 1., 1.), 4.);
    let right = sim.cuboid(Vec3::X, Vec3::ONE, 6.);
    assert_eq!(sim.contacts(bridge).count(), 0);
    for _ in 0..8 {
        let before = [left, right].map(|s| sim.point(s, Vec3::ZERO).1.y);
        sim.force(bridge, sim.pose(bridge).position, -Vec3::Y * 120.);
        sim.step();
        let pairs: Vec<_> = sim.contacts(bridge).collect();
        assert_eq!(pairs.len(), 2);
        for ((s, m), v) in [(left, 2.), (right, 6.)].into_iter().zip(before) {
            // No gravity or applied forces on either support. For this short
            // level crossing their vertical momentum isolates each reaction.
            let j = m * (v - sim.point(s, Vec3::ZERO).1.y);
            let pair = pairs.iter().find(|p| p.other == s).unwrap();
            assert!(j > 0. && (j - pair.normal_impulse).abs() < 1e-5);
            let reverse = sim.contacts(s).find(|c| c.other == bridge).unwrap();
            assert_eq!(pair.normal_impulse, reverse.normal_impulse);
            assert_eq!(pair.impulse, -reverse.impulse);
            assert!((pair.impulse.y - j).abs() < 1e-5);
        }
    }
    sim.impulse(bridge, sim.pose(bridge).position, Vec3::Y * 40.);
    sim.step();
    assert!(sim.contacts(bridge).all(|p| p.normal_impulse == 0.));
    sim.step();
    assert_eq!(sim.contacts(bridge).count(), 0);
}

#[test]
fn touching_does_not_imply_load() {
    let mut sim = Simulation::new(120, Vec3::ZERO);
    let lower = sim.cuboid(Vec3::ZERO, Vec3::ONE, 1.);
    let upper = sim.cuboid(Vec3::Y, Vec3::ONE, 1.);
    sim.step();
    let touching = sim.contacts(lower).find(|c| c.other == upper).unwrap();
    assert_eq!(touching.normal_impulse, 0.);
}

#[test]
fn sliding_impact_reports_the_tangential_transfer_too() {
    let mut sim = Simulation::new(120, Vec3::ZERO);
    let base = sim.cuboid(Vec3::ZERO, Vec3::ONE, 3.);
    let case = sim.cuboid(Vec3::Y, Vec3::ONE, 1.);
    sim.impulse(case, Vec3::Y, Vec3::X - Vec3::Y);
    sim.step();
    let hit = sim.contacts(base).find(|c| c.other == case).unwrap();
    let momentum = sim.point(base, Vec3::ZERO).1 * 3.;
    assert!(momentum.x > 0. && momentum.y < 0.);
    assert!(momentum.distance(hit.impulse) < 1e-5);
}
