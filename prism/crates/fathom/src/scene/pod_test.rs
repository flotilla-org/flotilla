//! Follow one sleeper through a detail transition and a seek. See prism/docs/pod.md.
use super::*;
use prism_capture::{Capture, FORMAT};

#[test]
#[ignore = "draws the pod on a GPU"]
fn through_the_pod() {
    let adapter =
        crate::block_on(Instance::default().request_adapter(&Default::default())).unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&DeviceDescriptor {
        required_limits: Fathom::limits(),
        ..Default::default()
    }))
    .unwrap();
    let mut scene = Fathom::new(&d, &q, 4096);
    let mut renderer = Renderer::with_options(&d, FORMAT, Fathom::options());
    let capture = Capture::new(&d, 1280, 720);
    let target = capture.view();
    let camera = Camera {
        eye: Vec3::new(6.8, -31., 18.),
        target: Vec3::new(6.8, -31., 25.),
        fov_y: 1.28,
    };
    let render = |scene: &mut Fathom, renderer: &mut Renderer, lens: Camera| {
        let mut e = d.create_command_encoder(&Default::default());
        assert!(scene.views(renderer, &d, &q).draw(
            &mut e,
            &target,
            [1280, 720],
            lens,
            ViewRole::Primary
        ));
        let mut image = Vec::new();
        capture.write(&d, &q, e, &mut image).unwrap();
        image
    };
    let dir = std::env::var_os("POD_OUTPUT").map(std::path::PathBuf::from);
    let save = |name: String, pixels: &[u8]| {
        if let Some(dir) = &dir {
            std::fs::write(dir.join(name), pixels).unwrap();
        }
    };
    // Hold the pose, lens, lighting and every other whale fixed.
    let span = camera.projected_span(camera.target, body::WHALE, 720);
    let level =
        |i: usize| std::num::NonZeroU32::new((span / (0.8 + i as f32 * 0.05)).round() as u32);
    scene.advance(&d, &q, 46.);
    let frames: Vec<_> = (0..=body::FINE)
        .map(|i| {
            scene.whale_pixels = level(i);
            for (index, (at, _, scale)) in POD.into_iter().enumerate() {
                let selected = projected_detail(
                    camera.projected_span(at.into(), body::WHALE * scale, 720),
                    level(i).unwrap(),
                );
                assert_eq!(selected, if index == 0 { i } else { 0 });
            }
            let frame = render(&mut scene, &mut renderer, camera);
            save(format!("fixed-{i}.rgba"), &frame);
            frame
        })
        .collect();
    let delta = |x: &[u8], y: &[u8]| {
        x.iter()
            .zip(y)
            .map(|(a, b)| a.abs_diff(*b) as usize)
            .sum::<usize>()
    };
    let change = delta(&frames[0], frames.last().unwrap());
    let steps: Vec<_> = frames
        .windows(2)
        .map(|pair| delta(&pair[0], &pair[1]))
        .collect();
    eprintln!(
        "jump {change}, steps {steps:?}, storage {:?}",
        scene.whales.storage()
    );
    let bytes = renderer.rigid_geometry_bytes();
    eprintln!("rigid buffers {bytes}");
    assert_eq!(bytes, scene.whales.storage().2 as u64);
    assert!(steps.iter().all(|&n| n > 0 && n < change));
    let compare = |frame: &[u8]| {
        let error = delta(frame, &frames[body::FINE / 2]);
        eprintln!("revisit delta {error}");
        // Same tolerance as the other multi-view checks in tests/metal.rs.
        assert!(error < frame.len() / 1000);
    };
    // Cross every step with real lens motion as the pod turns.
    scene.whale_pixels = level(body::FINE / 2);
    let mut selected = [false; body::FINE + 1];
    for k in 0..64 {
        scene.advance(&d, &q, 45. + k as f32 / 32.);
        let mut lens = camera;
        lens.eye.z += (k as f32 - 32.) / 16.;
        let span = lens.projected_span(lens.target, body::WHALE, 720);
        selected[projected_detail(span, scene.whale_pixels.unwrap())] = true;
        let frame = render(&mut scene, &mut renderer, lens);
        save(format!("pass-{k:02}.rgba"), &frame);
        if k == 32 {
            compare(&frame);
        }
    }
    assert!(selected.into_iter().all(|v| v));
    for t in [58., 46., 29.] {
        scene.advance(&d, &q, t);
        let frame = render(&mut scene, &mut renderer, camera);
        eprintln!(
            "t {t}, storage {:?}, rigid buffers {}",
            scene.whales.storage(),
            renderer.rigid_geometry_bytes()
        );
        let (count, _, payload) = scene.whales.storage();
        assert_eq!(renderer.rigid_geometry_bytes(), payload as u64);
        if t == 46. {
            assert_eq!(count, 3);
            compare(&frame);
        } else {
            assert_eq!(count, 2);
        }
    }
}
