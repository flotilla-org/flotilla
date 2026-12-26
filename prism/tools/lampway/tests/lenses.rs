//! A second camera reads one prepared snapshot. Compare both outputs with
//! separate preparations, including camera order changes and a hidden lens.
use prism_lampway::{
    block_on,
    course::Course,
    ride::{Ride, Take, HZ},
    scene::{Desk, Motion, Scene, View},
};
use std::{error::Error, sync::Arc};

#[test]
#[ignore = "requires GPU"]
fn mixed_sizes_match_standalone_views() -> Result<(), Box<dyn Error>> {
    let adapter = block_on(wgpu::Instance::default().request_adapter(&Default::default()))?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
    let course = Arc::new(Course::new());
    let take = Take::parse(include_str!("../takes/line.txt"))?;
    let sizes = [[1280, 720], [640, 360]];
    let targets = sizes.map(|[w, h]| prism_capture::Capture::new(&device, w, h));
    let views = targets.each_ref().map(|t| t.view());
    for depth in ["forward", "reverse"] {
        let (mut renderer, mut scene) = Scene::setup(
            &device,
            &queue,
            &course,
            prism_capture::FORMAT,
            Scene::depth(depth)?,
        );
        let mut ride = Ride::new(course.clone());
        for (seconds, mode) in [(13.9, Motion::Fused), (22.9, Motion::Field)] {
            while ride.tick < (seconds * HZ as f32) as u64 {
                ride.step(take.at(ride.tick as usize));
            }
            scene.set_motion(&device, mode);
            let mut draw = |i: usize, prepare: bool| -> Result<Vec<u8>, Box<dyn Error>> {
                let mut desk = Desk {
                    renderer: &mut renderer,
                    device: &device,
                    queue: &queue,
                    target: &views[i],
                    size: sizes[i],
                };
                let mut encoder = device.create_command_encoder(&Default::default());
                if prepare {
                    scene.prepare(&mut desk, &mut encoder, &ride, 1.);
                }
                assert!(scene.draw(
                    &mut desk,
                    &mut encoder,
                    &course,
                    [View::Chase, View::Trackside][i]
                ));
                queue.submit([encoder.finish()]);
                let mut rgba = Vec::new();
                targets[i].collect(&device, &queue, &mut rgba)?;
                Ok(rgba)
            };
            let reference = [draw(0, true)?, draw(1, true)?];
            for sequence in [&[0, 1][..], &[1, 0], &[0], &[0], &[0, 1]] {
                for (j, &i) in sequence.iter().enumerate() {
                    let actual = draw(i, j == 0)?;
                    let diff = actual
                        .iter()
                        .zip(&reference[i])
                        .filter(|(a, b)| a != b)
                        .count();
                    assert_eq!(actual.len(), reference[i].len());
                    assert_eq!(
                        diff, 0,
                        "{depth} at {seconds}s, camera {i}, order {sequence:?}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires GPU"]
fn tripod_cut_resets_rider_motion_for_this_lens_only() -> Result<(), Box<dyn Error>> {
    let adapter = block_on(wgpu::Instance::default().request_adapter(&Default::default()))?;
    let (device, queue) = block_on(adapter.request_device(&Default::default()))?;
    let course = Arc::new(Course::new());
    let take = Take::parse(include_str!("../takes/lamps.txt"))?;
    let mut ride = Ride::new(course.clone());
    // The trackside camera jumps to its next tripod on this tick.
    for i in 0..3021 {
        ride.step(take.at(i));
    }
    let (mut renderer, mut scene) = Scene::setup(
        &device,
        &queue,
        &course,
        prism_capture::FORMAT,
        Scene::depth("forward")?,
    );
    let capture = prism_capture::Capture::new(&device, 768, 432);
    let mut desk = Desk {
        renderer: &mut renderer,
        device: &device,
        queue: &queue,
        target: &capture.view(),
        size: [768, 432],
    };
    let mut draw = |view, mode, shutter, ride: &Ride| -> Result<Vec<u8>, Box<dyn Error>> {
        scene.set_motion(&device, mode);
        scene.shutter = shutter;
        let mut encoder = device.create_command_encoder(&Default::default());
        scene.prepare(&mut desk, &mut encoder, ride, 1.);
        assert!(scene.draw(&mut desk, &mut encoder, &course, view));
        queue.submit([encoder.finish()]);
        let mut rgba = Vec::new();
        capture.collect(&device, &queue, &mut rgba)?;
        Ok(rgba)
    };
    let open = 1. / HZ as f32;
    let track = draw(View::Trackside, Motion::Original, open, &ride)?;
    let contact = draw(View::Contact, Motion::Original, open, &ride)?;
    assert!(contact != draw(View::Contact, Motion::Original, 0., &ride)?);
    assert!(track == draw(View::Trackside, Motion::Original, open, &ride)?);
    assert!(track == draw(View::Trackside, Motion::Fused, open, &ride)?);
    ride.step(take.at(ride.tick as usize));
    assert!(
        draw(View::Trackside, Motion::Original, open, &ride)?
            != draw(View::Trackside, Motion::Original, 0., &ride)?
    );
    Ok(())
}
