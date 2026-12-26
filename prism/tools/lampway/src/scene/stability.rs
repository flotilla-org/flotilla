//! Change one input of a real replay at a time. Keep the observer and the
//! receivers fixed when testing which larches the light can see.
use super::*;
use crate::{block_on, ride::Take};
use std::sync::Arc;

#[test]
fn caster_bound_includes_wind() {
    let land = Land::new(&Course::new());
    let scale = land.trees.iter().map(|tree| tree.at[3]).fold(0., f32::max);
    for v in land::larch(46, false).vertices {
        let p = Vec3::from_slice(&v.position);
        // planted() moves x by at most .0012 times the squared scaled height.
        assert!(p.length() + 0.0012 * scale * p.y * p.y < 10.);
    }
}

fn changed(a: &[u8], b: &[u8]) -> usize {
    a.as_chunks::<4>()
        .0
        .iter()
        .zip(b.as_chunks::<4>().0)
        .filter(|(a, b)| (0..3).any(|i| a[i].abs_diff(b[i]) > 12))
        .count()
}

#[test]
#[ignore = "needs Metal"]
fn moving_shadows() {
    let adapter = block_on(Instance::default().request_adapter(&Default::default())).unwrap();
    let (d, q) = block_on(adapter.request_device(&Default::default())).unwrap();
    let course = Arc::new(Course::new());
    let take = Take::parse(include_str!("../../takes/lamps.txt")).unwrap();
    let mut ride = Ride::new(course.clone());
    let (mut renderer, mut scene) = Scene::setup_surfaces(
        &d,
        &q,
        &course,
        prism_capture::FORMAT,
        Scene::depth("forward").unwrap(),
        SurfaceOptions::parse("plain", "cutout").unwrap(),
    );
    let [w, h] = [1280, 720];
    let capture = prism_capture::Capture::new(&d, w, h);
    let target = capture.view();
    let mut desk = Desk {
        renderer: &mut renderer,
        device: &d,
        queue: &q,
        target: &target,
        size: [w, h],
    };
    scene.without = vec!["blur".into(), "optics".into()];
    for frame in [448, 1142] {
        while ride.tick < frame * 2 {
            ride.step(take.at(ride.tick as usize));
        }

        // Get the actual next 60 Hz pose from the recorded 120 Hz inputs.
        let mut replay = Ride::new(course.clone());
        for i in 0..ride.tick + 2 {
            replay.step(take.at(i as usize));
        }
        let next = replay.now;
        let s = ride.now.s;
        let here = shadow_volume(&course, s);
        let ahead = shadow_volume(&course, next.s);
        for (name, mode) in [
            ("cutout", LarchShadow::Cutout),
            ("stable", LarchShadow::Stable),
        ] {
            scene.shadow = mode;
            let mut shoot = |trial: &str| {
                let mut e = d.create_command_encoder(&Default::default());
                scene.prepare(&mut desk, &mut e, &ride, 1.);
                match trial {
                    "casters" => {
                        (scene.pass.cast, scene.pass.far_cast) =
                            mode.casters(&scene.land.trees, next.s, ahead)
                    }
                    "switch" => {
                        let (near, far) = mode.casters(&scene.land.trees, next.s, ahead);
                        scene.pass.cast.end = near.end;
                        scene.pass.far_cast.start = far.start;
                    }
                    "entry" => {
                        scene.pass.far_cast.end =
                            mode.casters(&scene.land.trees, next.s, ahead).1.end;
                    }
                    "bare" | "bare-clock" => {
                        scene.pass.cast = 0..0;
                        scene.pass.far_cast = 0..0;
                        if trial == "bare-clock" {
                            scene.block.sky[2] = next.seconds;
                        }
                    }
                    "camera" => {
                        let p = scene.pose.as_mut().unwrap();
                        (p.eye, p.aim, p.fov, p.roll) = (next.eye, next.aim, next.fov, next.roll);
                    }
                    "clock" => scene.block.sky[2] = next.seconds,
                    "map" | "sun" => {
                        let slope = Scene::hour(&course, if trial == "sun" { next.s } else { s }).0;
                        let direction =
                            vec3(SUN_YAW.sin(), slope.max(0.035), SUN_YAW.cos()).normalize();
                        desk.renderer.prepare_with_shadow(
                            &d,
                            &q,
                            &mut e,
                            &scene.empty,
                            Sun {
                                bend: Default::default(),
                                shaft: [0.; 4],
                                direction,
                                time: ride.now.seconds,
                                speed: 0.,
                            },
                            Some(if trial == "map" { ahead } else { here }),
                        );
                    }
                    "all" => {
                        scene.pass.cast = 0..scene.land.trees.len() as u32;
                        scene.pass.far_cast = 0..0;
                    }
                    "base" => (),
                    _ => unreachable!(),
                }
                assert!(scene.draw(&mut desk, &mut e, &course, View::Chase));
                q.submit([e.finish()]);
                let mut pixels = vec![];
                capture.collect(&d, &q, &mut pixels).unwrap();
                if let Ok(dir) = std::env::var("LAMPWAY_SHADOW_STILLS") {
                    capture
                        .still(&format!("{dir}/{frame}-{name}-{trial}.png"), &pixels)
                        .unwrap();
                }
                pixels
            };
            let base = shoot("base");
            if mode == LarchShadow::Cutout {
                let switch = shoot("switch");
                let entry = shoot("entry");
                println!(
                    "{frame} model {} entry {}",
                    changed(&base, &switch),
                    changed(&base, &entry)
                );
                if frame == 1142 {
                    assert!(changed(&base, &switch) > changed(&base, &entry));
                } else {
                    assert!(changed(&base, &entry) > changed(&base, &switch));
                }
            }
            // The road patch on the right is free of visible animated geometry.
            let road = |image: &[u8]| {
                image
                    .as_chunks::<{ 4 * 1280 }>()
                    .0
                    .iter()
                    .skip(490)
                    .take(210)
                    .flat_map(|row| row[760 * 4..1160 * 4].iter().copied())
                    .collect::<Vec<_>>()
            };
            if frame == 1142 {
                assert!(road(&shoot("bare")) == road(&shoot("bare-clock")));
            }
            for trial in ["casters", "camera", "map", "clock", "sun", "all"] {
                let test = shoot(trial);
                let count = changed(&base, &test);
                println!("{frame} {name} {trial} {count}");
                if frame == 1142 {
                    println!(
                        "road {name} {trial} {}",
                        changed(&road(&base), &road(&test))
                    );
                }
                if trial == "casters" && mode == LarchShadow::Cutout {
                    assert!(count > 0);
                }
                if matches!(trial, "casters" | "all") && mode == LarchShadow::Stable {
                    assert!(base == test);
                }
            }
        }
    }
}

#[test]
#[ignore = "requires GPU"]
fn retire_mixed_lenses_before_another_draw() {
    let adapter = block_on(Instance::default().request_adapter(&Default::default())).unwrap();
    let (d, q) = block_on(adapter.request_device(&Default::default())).unwrap();
    let course = Arc::new(Course::new());
    let take = Take::parse(include_str!("../../takes/lamps.txt")).unwrap();
    let mut ride = Ride::new(course.clone());
    for i in 0..3019 {
        ride.step(take.at(i));
    }
    let (mut renderer, mut scene) = Scene::setup(
        &d,
        &q,
        &course,
        prism_capture::FORMAT,
        Scene::depth("forward").unwrap(),
    );
    // Keep one lens, change its size, then draw it last. Exercise a cut,
    // hiding every other lens and restoring it with another motion source.
    for (mode, order, slots) in [
        (Motion::Original, [0, 1], 3),
        (Motion::Fused, [1, 0], 3),
        (Motion::Field, [0, 1], 4),
        (Motion::Field, [1, 0], 4),
    ] {
        let sizes = [[768 - (ride.tick as u32 - 3019) * 32, 432], [384, 256]];
        scene.set_motion(&d, mode);
        let captures = sizes.map(|[w, h]| prism_capture::Capture::new(&d, w, h));
        let draw = |renderer: &mut Renderer, scene: &mut Scene, i: usize, prepare: bool| {
            let mut desk = Desk {
                renderer,
                device: &d,
                queue: &q,
                target: &captures[i].view(),
                size: sizes[i],
            };
            let mut e = d.create_command_encoder(&Default::default());
            if prepare {
                scene.prepare(&mut desk, &mut e, &ride, 1.);
            }
            assert!(scene.draw(
                &mut desk,
                &mut e,
                &course,
                [View::Trackside, View::Contact][i]
            ));
            q.submit([e.finish()]);
        };
        for (pos, i) in order.into_iter().enumerate() {
            draw(&mut renderer, &mut scene, i, pos == 0);
        }
        let mut before = Vec::new();
        captures[0].collect(&d, &q, &mut before).unwrap();
        assert!(renderer.observer_targets().second.is_some());
        assert_eq!(scene.retain_observer(&mut renderer, sizes[0]), slots);
        assert_eq!(scene.retain_observer(&mut renderer, sizes[0]), 0);
        let remaining = renderer.observer_targets();
        assert_eq!(remaining.first.extent, sizes[0]);
        assert!(remaining.second.is_none());
        draw(&mut renderer, &mut scene, 0, true);
        let mut after = Vec::new();
        captures[0].collect(&d, &q, &mut after).unwrap();
        assert!(before == after);
        ride.step(take.at(ride.tick as usize));
    }
}
