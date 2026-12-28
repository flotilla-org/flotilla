//! Several cameras on one posed hierarchy.
use super::*;
use crate::{
    targets::Targets,
    testing::{on_each_host, TestHost, PATIENCE},
};
use glam::Vec2;
use prism_world::{Renderer, Sun};
use std::time::Instant;
use wgpu::*;

fn image(d: &Device, q: &Queue, renderer: &mut Renderer, frame: &Snapshot, targets: &mut Targets<Texture, 6>) -> Arc<Texture> {
    let [width, height] = frame.extent;
    let size = Extent3d { width, height, depth_or_array_layers: 1 };
    let tex = targets
        .take(frame.extent, || {
            d.create_texture(&TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        })
        .unwrap();
    let mut e = d.create_command_encoder(&Default::default());
    assert!(renderer.redraw(d, q, &mut e, &tex.create_view(&Default::default()), frame.extent, frame.camera, false));
    q.submit([e.finish()]);
    tex
}

fn read(d: &Device, q: &Queue, tex: &Texture) -> Vec<u8> {
    let size = tex.size();
    let Extent3d { width, height, .. } = size;
    let mut e = d.create_command_encoder(&Default::default());
    let buffer = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(width * height * 4),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    e.copy_texture_to_buffer(
        tex.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: None },
        },
        size,
    );
    q.submit([e.finish()]);
    buffer.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    let pixels = buffer.slice(..).get_mapped_range().unwrap().to_vec();
    assert!(pixels.as_chunks::<4>().0.iter().any(|p| p != &pixels[..4]));
    pixels
}

fn pick(frame: &Snapshot) -> Vec2 {
    let i = frame.boxes.iter().position(|b| (b.group, b.cluster, b.item) == (1, 4, 5)).unwrap();
    let b = frame.boxes[i];
    let tip = b.pivot() + b.rotation * Vec3::Y * (b.max.y - b.min.y);
    let xy = view::project(&frame.camera, frame.aspect, tip).unwrap().truncate();
    assert_eq!(view::pick(&frame.camera, frame.aspect, xy, &frame.boxes), Some(i));
    xy
}

fn hierarchy() -> Scene {
    let mut scene = Scene::new();
    scene.pose.mode = 2;
    scene.pose.target = 1;
    scene.pose.branch = 4;
    scene.update(
        &[Tile { group: 1, cluster: 4, item: 5, ..Default::default() }, Tile { group: 1, cluster: 3, item: 5, ..Default::default() }],
        512,
        320,
        &mut [],
    );
    scene.branches = Arc::from([
        Branch { group: 1, id: 1, parent: 0, layout: 3 },
        Branch { group: 1, id: 2, parent: 1, layout: 3 },
        Branch { group: 1, id: 3, parent: 1, layout: 0 },
        Branch { group: 1, id: 4, parent: 2, layout: 0 },
    ]);
    scene
}

// Check the pipelines the GPU path actually touches. If a new material
// triggers compilation, measure the first affected frame before opting in.
#[test]
fn overview_leaves_optional_effects_cold() {
    use prism_world::Effect::{Facing, Glass, Guide, ReflectedGlass, Study, Water};
    let (d, q) = Device::noop(&Default::default());
    let mut renderer = crate::layer::overview_renderer(&d, TextureFormat::Rgba8UnormSrgb);
    let sun = Sun { direction: v(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    let mut scene = hierarchy();
    let mut mesh = Mesh::default();
    let target = crate::host::texture(&d, [512, 320], TextureFormat::Rgba8UnormSrgb);
    let view = target.create_view(&Default::default());
    for models in [false, true] {
        for provider in [MotionProvider::Static, MotionProvider::Cpu, MotionProvider::Resident] {
            let mut stage = Stage::default();
            if models {
                stage.enable_models();
            }
            stage.set_provider(provider);
            for mode in [0, 1, 2] {
                // Flat tiles have neither motion nor placed models.
                if mode == 0 && (models || provider != MotionProvider::Static) {
                    continue;
                }
                scene.pose.mode = mode;
                let blends: &[f32] = if mode == 0 { &[0.] } else { &[0., 0.5, 1.] };
                for &blend in blends {
                    scene.pose.blend = blend;
                    let camera = if mode == 0 {
                        use crate::tiles::{Batch, FlatTile};
                        let mut flat = Scene::new();
                        let tile = FlatTile { rect: [0.1, 0.1, 0.9, 0.8], label_bottom: 0.9, ..Default::default() };
                        flat.publish(Batch::Flat(&[tile]), 512, 320, &mut []);
                        crate::scene::flat(&mut mesh, &flat)
                    } else {
                        stage.draw(&mut mesh, &scene).0.camera
                    };
                    let mut e = d.create_command_encoder(&Default::default());
                    renderer.prepare(&d, &q, &mut e, stage.submission(&mesh), sun);
                    assert!(renderer.redraw(&d, &q, &mut e, &view, [512, 320], camera, false));
                    q.submit([e.finish()]);
                    let pending = [Water, Glass, ReflectedGlass, Facing, Guide, Study].map(|fx| renderer.pending_pipelines(fx).count());
                    assert_eq!(pending, [2, 2, 2, 1, 1, 1], "mode {mode}, models {models}, provider {provider:?}, blend {blend}");
                }
            }
        }
    }
}

#[test]
fn focus_keeps_the_visible_occurrence_in_frame_between_endpoints() {
    let mut scene = hierarchy();
    scene.pose.blend = 1.;
    let mut stage = Stage::default();
    stage.enable_motion();
    let posed = stage.advance(&mut Mesh::default(), &scene);
    for extent in [[512, 320], [256, 384]] {
        for yaw in [-0.5, 0., 0.5] {
            for step in 0..=100 {
                let shot = posed.observe(extent, yaw, 0.95, 1., step as f32 / 100.);
                pick(&shot);
            }
        }
    }
}

#[test]
#[ignore = "compares rendered pixels, so it needs a graphics card and Metal, the only GPU backend built here"]
fn five_observers_share_one_moving_hierarchy() {
    compare_views(2, false);
}

#[test]
#[ignore = "compares retained and inline imagery on Metal"]
fn retained_scenery_across_cameras_and_providers() {
    for mode in [1, 2] {
        compare_views(mode, true);
    }
}

fn compare_views(mode: u32, backdrop: bool) {
    let adapter = pollster::block_on(Instance::default().request_adapter(&Default::default())).unwrap();
    let (d, q) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut shared = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb);
    let mut reference = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb);
    let sun = Sun { direction: v(-0.5, 0.9, 0.35).normalize(), time: 0., speed: 0., shaft: [0.; 4], bend: Default::default() };
    let mut scene = hierarchy();
    let mut stage = Stage::default();
    let mut mesh = Mesh::default();
    let mut targets = Targets::default();
    let mut reference_targets = Targets::default();
    let mut displayed: [Option<Arc<Texture>>; 5] = Default::default();
    let mut held = None;
    let mut times = Vec::new();
    let mut independent = Renderer::new(&d, TextureFormat::Rgba8UnormSrgb);
    let mut other = Stage::default();
    let mut other_mesh = Mesh::default();
    scene.pose.mode = mode;
    if backdrop {
        stage.enable_resident_backdrop();
        other.enable_resident_backdrop();
    }
    for (tick, blend) in [0.1, 0.25, 0.5, 0.75, 1., 0.5, 0.1].into_iter().enumerate() {
        if matches!(tick, 0 | 2 | 5) {
            let provider = if tick == 2 { MotionProvider::Resident } else { MotionProvider::Cpu };
            stage.set_provider(provider);
            other.set_provider(provider);
        }
        scene.pose.blend = blend;
        let posed = stage.advance(&mut mesh, &scene);
        assert!(posed.changed);
        let mut encoder = d.create_command_encoder(&Default::default());
        shared.prepare(&d, &q, &mut encoder, stage.submission(&mesh), sun);
        q.submit([encoder.finish()]);
        let uploads = shared.dynamic_mesh_bytes();
        for i in 0..5 {
            let eye = (i + tick) % 5;
            if eye == 0 && (1..=4).contains(&tick) {
                continue;
            }
            let extent = if eye == 1 && tick >= 2 { [256, 384] } else { [512, 320] };
            let yaw = (eye as f32 - 2.) * 0.25;
            let frame = posed.observe(extent, yaw, 0.95, 1., 0.35);
            assert!(Arc::ptr_eq(&posed.boxes, &frame.boxes));
            let xy = pick(&frame);
            let start = Instant::now();
            let texture = image(&d, &q, &mut shared, &frame, &mut targets);
            let pixels = read(&d, &q, &texture);
            displayed[eye] = Some(texture);
            times.push(start.elapsed());
            assert_eq!(shared.dynamic_mesh_bytes(), uploads);
            assert_eq!(shared.prepare_count(), tick as u64 + 1);

            let mut single = scene.clone();
            [single.width, single.height] = extent;
            single.pose.yaw = yaw;
            single.pose.pitch = 0.95;
            single.pose.zoom = 1.;
            single.pose.focus = 0.35;
            let mut cpu = Stage::default();
            if backdrop {
                cpu.enable_models();
            }
            cpu.enable_motion();
            let mut geometry = Mesh::default();
            let (check, _) = cpu.draw(&mut geometry, &single);
            assert_eq!(frame.boxes, check.boxes);
            assert_eq!(pick(&check), xy);
            let mut encoder = d.create_command_encoder(&Default::default());
            reference.prepare(&d, &q, &mut encoder, &geometry, sun);
            q.submit([encoder.finish()]);
            let expected = read(&d, &q, &image(&d, &q, &mut reference, &check, &mut reference_targets));
            let changed = pixels.iter().zip(&expected).filter(|(a, b)| a != b).count();
            assert_eq!(changed, 0, "tick {tick} eye {eye}");
            if eye == 0 && tick == 0 {
                held = Some((frame, xy, pixels));
            } else if eye == 0 && tick == 6 {
                let (old, previous, first) = held.as_ref().unwrap();
                assert_eq!(pick(old), *previous);
                assert_eq!(first, &pixels);
            }
        }
        if tick == 4 {
            let (old, xy, first) = held.as_ref().unwrap();
            assert_eq!(pick(old), *xy);
            assert_ne!(old.boxes, posed.boxes);
            assert_eq!(&read(&d, &q, displayed[0].as_ref().unwrap()), first);
        }
        let (_, changed) = other.draw(&mut other_mesh, &scene);
        assert!(changed);
        let mut encoder = d.create_command_encoder(&Default::default());
        independent.prepare(&d, &q, &mut encoder, other.submission(&other_mesh), sun);
        q.submit([encoder.finish()]);
        assert_eq!(independent.dynamic_mesh_bytes(), uploads);
        assert_eq!(stage.scratch.motion.as_ref().unwrap().updates, [1, 2, 1, 2, 3, 1, 2][tick]);
    }
    assert!(targets.reused);
    let last = Arc::downgrade(displayed[0].as_ref().unwrap());
    drop(displayed);
    drop(targets);
    assert!(last.upgrade().is_none());
    assert_eq!(times.len(), 31);
    assert_eq!(reference.prepare_count(), 31);
    times.sort();
    eprintln!(
        "{} poses {} views dynamic bytes {} vs {} median {:?} max {:?}",
        shared.prepare_count(),
        times.len(),
        shared.dynamic_mesh_bytes(),
        reference.dynamic_mesh_bytes(),
        times[times.len() / 2],
        times.last().unwrap()
    );
}

#[test]
fn only_camera_and_window_identity_can_differ_on_a_shared_pose() {
    let mut stage = Stage::default();
    stage.enable_motion();
    let mut shared = SharedPose::default();
    let mut mesh = Mesh::default();
    let mut scene = hierarchy();
    scene.pose.blend = 0.5;
    let (first, changed) = shared.draw(&mut stage, &mut mesh, &scene);
    assert!(changed);
    scene.generation += 1;
    scene.source_revision += 1;
    scene.width = 384;
    scene.pose.yaw = 0.8;
    let (second, changed) = shared.draw(&mut stage, &mut mesh, &scene);
    assert!(!changed && second.compatible(&scene) && !first.compatible(&scene));
    assert_ne!(first.camera.eye, second.camera.eye);
    assert!(Arc::ptr_eq(&first.boxes, &second.boxes));
    assert_eq!(shared.advances, 1);
    scene.pose.blend = 0.75;
    let (moved, changed) = shared.draw(&mut stage, &mut mesh, &scene);
    assert!(changed);
    assert_ne!(moved.boxes, first.boxes);
    scene.spatial_mut()[0].item = 21;
    let (replaced, changed) = shared.draw(&mut stage, &mut mesh, &scene);
    assert!(changed);
    assert!(replaced.boxes.iter().any(|b| b.item == 21));
    assert!(!first.boxes.iter().any(|b| b.item == 21));
    Arc::make_mut(&mut scene.branches)[3].parent = 1;
    assert!(shared.draw(&mut stage, &mut mesh, &scene).1);
    assert_eq!(shared.advances, 4);
}

on_each_host!(unread_or_closed_observer_does_not_block_the_other_window);
fn unread_or_closed_observer_does_not_block_the_other_window<H: TestHost>() {
    use crate::{FlatTile, Layer, LayerOptions, Step};
    use std::{thread, time::Duration};
    let mut a = Layer::open(H::host(), LayerOptions { pooled: true, models: true }, None).unwrap();
    let mut b = Layer::open(H::host(), LayerOptions { pooled: true, models: false }, None).unwrap();
    let tiles = [FlatTile::default()];
    let mut window = H::window();
    assert_eq!(a.without_replies(|a| a.submit_flat(&tiles, 128, 128, &mut window)), Step::Waiting);
    let start = Instant::now();
    let mut render = |width| loop {
        match b.submit_flat(&tiles, width, 128, &mut window) {
            Step::Waiting if start.elapsed() < PATIENCE => thread::sleep(Duration::from_millis(2)),
            Step::Current => break,
            status => panic!("peer presentation {status:?}"),
        }
    };
    for width in 128..133 {
        render(width);
    }
    assert_ne!(a.sent, a.shown);
    drop(a);
    for width in 133..139 {
        render(width);
    }
}
