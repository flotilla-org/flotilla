use glam::Vec3;
use prism_world::{swell, Ground, Input, Mesh, World};

#[test]
fn posed_boats_stay_inside_their_camera_boxes_and_append_to_an_occupied_mesh() {
    let mut world = World::default();
    for tick in 0..120 {
        let t = tick as f32 / 60.;
        let state = [t, 0., 0., (4. * t).cos(), 0., 0., 15., 0.];
        let sea = std::array::from_fn(|j| 0.5 + 0.45 * (t + j as f32 * 0.3).sin());
        let input = Input {
            ground: Ground::sea(&sea, &[[0.; 3]; 256]),
            state,
            fingers: [None; 2],
        };
        world.extract(&swell::COURSE, &input);
        let mut mesh = Mesh::default();
        mesh.vertex(Vec3::splat(99.), Vec3::Y, Vec3::ZERO, 0., 0., 0.);
        let fleet = swell::fleet(world.pool.as_ref().unwrap(), &mut mesh, state);
        assert_eq!(mesh.geometry.vertices.len(), 1);
        mesh.bake_rigid();
        let mut counts = [0; 2];
        for tri in mesh.geometry.indices.as_chunks::<3>().0 {
            let positions = tri.map(|id| {
                let vertex = mesh.geometry.vertices[id as usize];
                assert!(Vec3::from_slice(&vertex.normal).is_normalized());
                Vec3::from_slice(&vertex.position)
            });
            let [a, b, c] = positions;
            assert!((b - a).cross(c - a).length_squared() > 0.);
            let side = fleet
                .iter()
                .position(|boat| {
                    positions.iter().all(|p| {
                        let q = boat.axes.transpose() * (*p - boat.cabin);
                        q.x.abs() <= 0.60
                            && (-0.76..=0.17).contains(&q.y)
                            && (-1.11..=1.54).contains(&q.z)
                    })
                })
                .expect("triangle escaped its boat's Pursuit bounds");
            counts[side] += 1;
        }
        assert!(counts.into_iter().all(|n| n > 0));
    }
}

#[test]
fn replaying_only_the_last_wake_window_restores_spray_and_both_poses() {
    let mut live = World::default();
    let mut replay = World::default();
    for tick in 0..180 {
        let t = tick as f32 / 60.;
        let bands = std::array::from_fn(|j| [(t * 9. + j as f32 * 0.4).sin().max(0.), 0., 0.]);
        let input = Input {
            ground: Ground::sea(&[0.; 256], &bands),
            state: [t, 0., 0., (4. * t).cos(), 0., 0., 15., 0.],
            fingers: [None; 2],
        };
        live.extract(&swell::COURSE, &input);
        if tick == 179 {
            replay.extract(&swell::COURSE, &input);
            assert!(!live.fluid.drops.is_empty() && !live.fluid.foam.is_empty());
            assert_eq!(live.fluid, replay.fluid);
            let poses = |w: &World| {
                swell::fleet(w.pool.as_ref().unwrap(), &mut Mesh::default(), input.state)
                    .map(|boat| (boat.cabin, boat.axes))
            };
            assert_eq!(poses(&live), poses(&replay));
        } else if tick >= 180 - swell::COURSE.horizon {
            replay.advance_hidden(&swell::COURSE, &input, &[], &[], false);
        }
    }
}

#[test]
fn a_deck_b_crest_crosses_from_the_right_and_moves_the_boats() {
    use prism_world::{BankWaves, Fluid};
    let quiet = [[0.; 3]; 256];
    let level = [0.; 256];
    let mut moving = World::default();
    let mut silent = World::default();
    let mut peaks = [0.; 3];
    let mut arrivals = [0; 3];
    let mut lift = [0_f32; 2];
    for tick in 0..60 {
        let mut bass = quiet;
        bass[60 - tick][0] = 1.;
        let pair = BankWaves::new([(&level, &quiet), (&level, &bass)], [1.; 2]);
        let sea = Ground::sea(&level, &quiet).with_banks(&pair);
        let free = Fluid::default().surfaces(&sea, &mut Mesh::default());
        for (i, x) in [4.1, 0., -4.1].into_iter().enumerate() {
            let h = free.height(x, 0.);
            if h > peaks[i] {
                arrivals[i] = tick;
                peaks[i] = h;
            }
            assert_eq!(free.displacement(x, 0.), 0.);
        }
        let mut state = [0.; 8];
        state[0] = tick as f32 * 0.02;
        let poses = |world: &mut World, ground| {
            world.extract(
                &swell::COURSE,
                &Input {
                    ground,
                    state,
                    fingers: [None; 2],
                },
            );
            swell::fleet(world.pool.as_ref().unwrap(), &mut Mesh::default(), state)
        };
        let actual = poses(&mut moving, sea);
        let control = poses(&mut silent, Ground::sea(&level, &quiet));
        for side in 0..2 {
            lift[side] = lift[side].max((actual[side].cabin.y - control[side].cabin.y).abs());
        }
    }
    println!("B crest arrival bins {arrivals:?}, peak cabin changes {lift:?}");
    assert!(peaks.iter().all(|h| *h > 0.08));
    assert_eq!(arrivals[0], 5);
    assert!((25..=26).contains(&arrivals[1]));
    assert_eq!(arrivals[2], 46);
    assert!(lift.iter().all(|h| *h > 0.01));
}

#[test]
fn a_cut_cannot_rewrite_water_already_in_flight() {
    use prism_world::BankWaves;
    let level = [0.; 256];
    let quiet = [[0.; 3]; 256];
    let mut bass = quiet;
    bass[60][0] = 1.;
    let emit = |tick: u64, loud: bool, previous| {
        BankWaves::new(
            [
                (&level, &quiet),
                (&level, if loud { &bass } else { &quiet }),
            ],
            [1.; 2],
        )
        .propagate(tick as f32 / 60., [0.; 2], previous)
    };
    let sample = |waves: &BankWaves, x| Ground::sea(&level, &quiet).with_banks(waves).swell(x, 0.);
    let mut dense = emit(0, false, None);
    let mut sparse = emit(0, false, None);
    for tick in 1..=130 {
        let loud = (69..75).contains(&tick);
        dense = emit(tick, loud, Some(dense));
        if matches!(tick, 42 | 69 | 75 | 78 | 102 | 127 | 130) {
            // Simulate duplicate UI bindings, including a correction on this tick.
            sparse = emit(tick, !loud, Some(sparse));
            sparse = emit(tick, loud, Some(sparse));
            for i in -60..=60 {
                let x = i as f32 / 10.;
                assert_eq!(sample(&dense, x), sample(&sparse, x));
            }
        }
        if matches!(tick, 78 | 102 | 127) {
            let x = swell::BANK - (tick - 72) as f32 * swell::SPEED / 60.;
            assert!(sample(&dense, x) > 0.1);
            assert_eq!(sample(&dense, swell::BANK), 0.);
        }
    }
    for (tick, history) in [(0, sparse), (250, dense)] {
        let fresh = emit(tick, false, Some(history));
        assert!((-60..=60).all(|i| sample(&fresh, i as f32 / 10.) == 0.));
    }
}

#[test]
fn sparse_draws_reconstruct_both_directions_without_borrowing_new_eq() {
    use prism_world::BankWaves;
    let quiet = [[0.; 3]; 256];
    let level = [0.; 256];
    let mut hit = quiet;
    hit[60][0] = 1.;
    for side in 0..2 {
        for direction in [-1., 1.] {
            let mut lanes = [(&level, &quiet); 2];
            lanes[side].1 = &hit;
            let start = BankWaves::new(lanes, [1.; 2]).propagate(0., [2.; 2], None);
            let mut positions = [2.; 2];
            positions[side] += direction * 0.6;
            // At 600 ms both banks are silent. A point 3 m from the
            // emitter still carries its signal from halfway through the gap.
            let final_wave = BankWaves::new([(&level, &quiet); 2], [1.; 2]).propagate(
                0.6,
                positions,
                Some(start),
            );
            let sea = Ground::sea(&level, &quiet).with_banks(&final_wave);
            let x = (swell::BANK - 3.) * [-1., 1.][side];
            assert!(sea.swell(x, -3. * direction) > 0.1);
            assert_eq!(sea.swell(x, 0.), 0.);
            assert_eq!(sea.swell(x, 3. * direction), 0.);
        }
    }
}

#[test]
fn a_warm_seek_rebuilds_the_same_crossing_waves_contacts_and_boat_poses() {
    use prism_world::BankWaves;
    let run = |start: u64, visible: bool| {
        let mut world = World::default();
        let mut history = None;
        let mut state = [0.; 8];
        for tick in start..240 {
            let t = tick as f32 / 60.;
            state[0] = t;
            state[3] = (1.7 * t).cos();
            let positions = [t, (t - 3.).abs()];
            let [a, b] = positions.map(|s| {
                std::array::from_fn(|i| [(s * 12. + i as f32 * 0.24).sin().max(0.), 0., 0.])
            });
            let level = [0.; 256];
            let sizes = if tick < 160 { [0.4, 1.35] } else { [1.35, 0.4] };
            let waves = BankWaves::new([(&level, &a), (&level, &b)], sizes)
                .propagate(t, positions, history);
            let input = Input {
                ground: Ground::sea(&level, &a).with_banks(&waves),
                state,
                fingers: [None; 2],
            };
            if visible || tick == 239 {
                world.extract(&swell::COURSE, &input);
            } else {
                world.advance_hidden(&swell::COURSE, &input, &[], &[], false);
            }
            history = Some(waves);
        }
        let poses = swell::fleet(world.pool.as_ref().unwrap(), &mut Mesh::default(), state)
            .map(|boat| (boat.cabin, boat.axes));
        (world.fluid, poses)
    };
    // 72 observations of wake and up to 67 preceding emission ticks.
    assert_eq!(run(0, true), run(240 - swell::COURSE.horizon - 67, false));
}

#[test]
fn switching_display_weights_leaves_no_instant_pressure_step() {
    use prism_world::BankWaves;
    let quiet = [[0.; 3]; 256];
    let bass = [[1., 0., 0.]; 256];
    let level = [0.; 256];
    let lanes = [(&level, &bass), (&level, &quiet)];
    let emit = |tick: u32, mix: bool, old| {
        let sizes = if mix { [1.84_f32.sqrt(), 0.4] } else { [1.; 2] };
        BankWaves::new(lanes, sizes)
            .with_mix(mix)
            .propagate(tick as f32 / 60., [0.; 2], old)
    };
    let height = |waves: &BankWaves, x| Ground::sea(&level, &quiet).with_banks(waves).swell(x, 0.);
    let mut dense = emit(0, false, None);
    let baseline = height(&dense, -swell::BANK);
    let mut prev = baseline;
    let mut peak = 0_f32;
    let mut sparse = emit(0, false, None);
    for tick in 1..=45 {
        let mix = tick < 24;
        dense = emit(tick, mix, Some(dense));
        let current = height(&dense, -swell::BANK);
        let sizes = dense.sizes();
        assert!((sizes[0].powi(2) + sizes[1].powi(2) - 2.).abs() < 1e-6);
        assert!((current / baseline - sizes[0].powi(2)).abs() < 1e-6);
        peak = peak.max((current - prev).abs());
        prev = current;
        if matches!(tick, 1 | 7 | 23 | 24 | 45) {
            sparse = emit(tick, mix, Some(sparse));
            for x in -50..=50 {
                let x = x as f32 / 10.;
                assert!((height(&dense, x) - height(&sparse, x)).abs() < 1e-6);
            }
        }
        if tick == 23 {
            assert!((current / baseline - 1.84).abs() < 1e-5);
        }
    }
    // A second switch halfway through starts where the first left off.
    let start = emit(46, true, Some(dense));
    let mid = emit(53, true, Some(start));
    let partial = mid.sizes();
    assert!(partial[0] > 1. && partial[0] < 1.84_f32.sqrt());
    let back = emit(53, false, Some(mid));
    assert_eq!(back.sizes(), partial);
    assert_eq!(emit(70, false, Some(back)).sizes(), [1.; 2]);

    // A real change in contribution while Mix stays on still arrives now.
    let weighted = emit(71, true, None);
    let cut = BankWaves::new(lanes, [0.4, 1.84_f32.sqrt()])
        .with_mix(true)
        .propagate(72. / 60., [0.; 2], Some(weighted));
    assert!((height(&cut, -swell::BANK) / baseline - 0.16).abs() < 1e-6);
    eprintln!(
        "Largest display step relative to equal-bank pressure {:.4}",
        peak / baseline
    );
    assert!((prev - baseline).abs() < 1e-6);
    assert!(peak < baseline * 0.1);
}

#[test]
fn sparse_emissions_distinguish_relocations_from_fast_back_cueing() {
    use prism_world::{BankSource, BankWaves};
    let quiet = [[0.; 3]; 256];
    let mut hit = quiet;
    hit[60][0] = 1.;
    let level = [0.; 256];
    let src = BankSource {
        generation: 7,
        epoch: Some(3),
    };
    let legacy = BankSource { epoch: None, ..src };
    let sample = |first, next, speed: f32| {
        let start = BankWaves::new([(&level, &hit), (&level, &quiet)], [1.; 2])
            .with_sources(Some([first, src]))
            .propagate(0., [4.; 2], None);
        let end = BankWaves::new([(&level, &quiet); 2], [1.; 2])
            .with_sources(Some([next, src]))
            .propagate(0.2, [4. - 0.2 * speed, 4.], Some(start));
        let water = Ground::sea(&level, &quiet).with_banks(&end);
        // One metre from A reads the halfway point of the missed interval.
        [0., speed].map(|z| water.swell(1. - swell::BANK, z) > 0.1)
    };
    let held = [true, false];
    let travelled = [false, true];
    assert_eq!(sample(src, src, 1.), travelled);
    assert_eq!(
        sample(
            src,
            BankSource {
                epoch: Some(4),
                ..src
            },
            1.
        ),
        held
    );
    assert_eq!(
        sample(
            src,
            BankSource {
                generation: 8,
                ..src
            },
            1.
        ),
        held
    );
    assert_eq!(sample(src, src, 3.), travelled);
    assert_eq!(sample(legacy, legacy, 3.), held);
    assert_eq!(sample(legacy, legacy, 1.), travelled);
}

#[path = "swell/demand.rs"]
mod demand;
