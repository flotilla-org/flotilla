use prism_world::{Bend, Camera, Ground, Input, World, RACE};

#[test]
fn water_contacts_stay_under_both_axles_through_a_pass_at_the_course_join() {
    let mut world = World::default();
    let wave = std::array::from_fn(|i| (i as f32 * 0.17).sin().abs());
    for tick in 350..430 {
        let seconds = tick as f32 / 60.;
        let course = Bend::circuit(seconds, 1.);
        let mut state = [0.; 8];
        state[0] = seconds;
        state[3] = if tick < 375 { -1. } else { 1. };
        let input = Input {
            ground: Ground::road(&wave).with_course(course),
            state,
            fingers: [None; 2],
        };
        world.extract(&RACE, &input);
        world.output.mesh.bake_rigid();
        let probes = &world.output.contacts;
        assert_eq!(probes.len(), 8);
        for car in probes.as_chunks::<4>().0 {
            let wheels = std::array::from_fn::<_, 4, _>(|i| {
                let p = car[i].sole;
                assert_eq!(p.y, input.ground.height(p.x, p.z));
                let q = course
                    .camera(Camera {
                        eye: p,
                        target: p,
                        fov_y: 1.,
                    })
                    .eye;
                // Both tread edges have a vertex within half a radial segment
                // of bottom dead centre (118 mm offset, 47 mm along the tyre).
                let edges = world
                    .output
                    .mesh
                    .geometry
                    .vertices
                    .iter()
                    .filter(|v| {
                        if v.position[3] < 32. {
                            return false;
                        }
                        let d = glam::Vec3::from_slice(&v.position) - q;
                        d.y.abs() < 0.004 && d.length() < 0.128
                    })
                    .count();
                assert!(edges >= 2, "no tread at {tick} {q}");
                q.with_y(0.)
            });
            for (a, b, metres) in [(0, 1, 1.54), (2, 3, 1.54), (0, 2, 2.30), (1, 3, 2.30)] {
                assert!((wheels[a].distance(wheels[b]) - metres).abs() < 0.001);
            }
        }
    }
}

#[test]
fn extending_a_course_retains_bank_geometry_and_all_wakes() {
    use prism_world::{Mesh, Module, SurfaceFrame};
    // A new observer annotates the projected surface. It does not drive a car.
    fn observe(frame: &SurfaceFrame, mesh: &mut Mesh) {
        let (tick, probes) = frame.contacts().next_back().unwrap();
        assert_eq!(tick, frame.tick);
        let p = probes.last().unwrap().sole;
        mesh.environment.rings[0] = [p.x, p.z, frame.pool.height(p.x, p.z), 1.];
    }
    static OBSERVER: Module = Module {
        effect: Some(observe),
        ..Module::new("observer")
    };
    let mut original = World::default();
    let mut extended = World::default();
    for n in [0, 1, 4, 11, 12, 12, 3, 4] {
        let input = Input {
            ground: Ground::road(&[0.; 256]),
            fingers: [None; 2],
            state: [n as f32 / 60., 0., 0., 0., 0., 0., 6., 0.],
        };
        let expected = original.extract(&RACE, &input);
        if n == 1 {
            extended
                .select(
                    &RACE,
                    &[
                        &prism_world::TOUCH,
                        &prism_world::COUPES,
                        &prism_world::TRACKSIDE,
                        &OBSERVER,
                    ],
                )
                .unwrap();
            assert!(extended.select(&RACE, &[&OBSERVER, &OBSERVER]).is_err());
        }
        extended.extract(&RACE, &input);
        let actual = &mut extended.output.mesh;
        if n != 0 {
            assert_eq!(actual.environment.rings[0][3], 1.);
        }
        actual.environment.rings[0] = expected.environment.rings[0];
        assert!(actual == expected, "extension changed the mesh on tick {n}");
    }
}

#[test]
fn a_late_contact_cannot_take_over_a_tyre_wake() {
    use prism_world::{Mesh, Module, Output, Probe, SurfaceFrame, STUDIO_POOL};
    #[derive(Clone)]
    struct Extra(usize);
    fn extra(_: &Input, out: &mut Output) {
        assert!(out.race().is_some());
        out.annotations.publish(Extra(out.contacts.len()));
        out.contacts.push(Probe {
            sole: glam::Vec3::Y,
            velocity: glam::Vec3::ZERO,
            age: 0.,
        });
    }
    fn verify(frame: &SurfaceFrame, _: &mut Mesh) {
        for (_, contacts, notes) in frame.annotated() {
            let index = notes.get::<Extra>().unwrap().0;
            assert_eq!(contacts[index].sole, glam::Vec3::Y);
        }
    }
    static EXTRA: Module = Module {
        produce: Some(extra),
        effect: Some(verify),
        ..Module::new("extra")
    };
    let mut live = World::default();
    live.select(
        &RACE,
        &[
            &prism_world::TOUCH,
            &prism_world::COUPES,
            &prism_world::TRACKSIDE,
            &EXTRA,
        ],
    )
    .unwrap();
    let mut reference = World::default();
    for n in (0..42).chain([42, 42, 46, 2, 3, 64]) {
        let input = Input {
            ground: Ground::road(&[0.; 256]),
            fingers: [None; 2],
            state: [
                n as f32 / 60.,
                0.,
                0.,
                (n as f32 * 0.2).sin(),
                0.,
                0.,
                6.,
                0.,
            ],
        };
        let expected = reference.extract(&RACE, &input);
        let actual = live.extract(&RACE, &input);
        assert!(
            expected == actual,
            "unrelated dry contact changed rendering on tick {n}"
        );
    }
    live.extract(
        &STUDIO_POOL,
        &Input {
            ground: Ground::road(&[0.; 256]),
            fingers: [None; 2],
            state: [0.; 8],
        },
    );
    assert!(live.output.race().is_none());
    assert!(live.output.cars().iter().all(Option::is_none));
}

#[test]
fn disabling_and_restoring_the_coupes_reset_only_the_changed_world() {
    use prism_world::{COUPES, TOUCH};
    let mut a = World::default();
    let mut b = World::default();
    let input = |n: u32| Input {
        ground: Ground::road(&[0.; 256]),
        state: [
            n as f32 / 60.,
            0.,
            0.,
            if n == 0 { -1. } else { 1. },
            0.,
            0.,
            6.,
            0.,
        ],
        fingers: [None; 2],
    };
    for n in 0..5 {
        a.select(&RACE, &[&TOUCH, &COUPES, &prism_world::TRACKSIDE])
            .unwrap();
        assert!(a.extract(&RACE, &input(n)) == b.extract(&RACE, &input(n)));
    }
    a.select(&RACE, &[&TOUCH]).unwrap();
    a.extract(&RACE, &input(5));
    b.extract(&RACE, &input(5));
    assert!(a.output.contacts.is_empty() && a.output.race().is_none());
    assert!(b.output.race().is_some() && b.output.contacts.len() == 8);
    a.select(&RACE, RACE.modules).unwrap();
    let mut fresh = World::default();
    assert!(a.extract(&RACE, &input(6)) == fresh.extract(&RACE, &input(6)));
}

#[test]
fn changing_trackside_keeps_the_running_race() {
    use prism_world::{COUPES, TOUCH, TRACKSIDE};
    let mut edited = World::default();
    let mut original = World::default();
    let mut removed = false;
    for n in 0..36 {
        let input = Input {
            ground: Ground::road(&[0.; 256]),
            fingers: [None; 2],
            state: [
                n as f32 / 60.,
                0.,
                0.,
                if n < 8 { -1. } else { 1. },
                0.,
                0.,
                6.,
                0.,
            ],
        };
        if n == 8 {
            edited.select(&RACE, &[&TOUCH, &COUPES]).unwrap();
        }
        if n == 18 {
            edited
                .select(&RACE, &[&TOUCH, &COUPES, &TRACKSIDE])
                .unwrap();
        }
        let expected = original.extract(&RACE, &input);
        let actual = edited.extract(&RACE, &input);
        if (8..18).contains(&n) {
            assert!(actual.triangle_count() < expected.triangle_count());
            removed = true;
        } else {
            assert!(actual == expected, "changed after rejoining at tick {n}");
        }
        assert_eq!(
            edited.output.race().unwrap().gap,
            original.output.race().unwrap().gap
        );
        assert_eq!(
            edited.pool.as_ref().unwrap().height(1.84, 0.),
            original.pool.as_ref().unwrap().height(1.84, 0.)
        );
    }
    assert!(removed);
}
