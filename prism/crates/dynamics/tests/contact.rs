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
