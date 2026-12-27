//! Seeks and held cameras must repeat a frame exactly.
use prism_world::{Camera, Renderer};
use vesper::{block_on, Desk, Vesper};
use wgpu::*;

const SIZE: [u32; 2] = [320, 180];

struct Stage {
    d: Device,
    q: Queue,
    renderer: Renderer,
    scene: Vesper,
    target: Texture,
    read: Buffer,
}

impl Stage {
    fn new(depth: vesper::FocusDepth) -> Self {
        let adapter =
            block_on(Instance::default().request_adapter(&Default::default())).expect("Metal");
        let (d, q) = block_on(adapter.request_device(&Default::default())).expect("device");
        let format = TextureFormat::Rgba8UnormSrgb;
        let target = d.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let read = d.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(SIZE[0] * 4) * u64::from(SIZE[1]),
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            renderer: Renderer::with_options(&d, format, Vesper::options()),
            scene: Vesper::with_focus(&d, depth),
            d,
            q,
            target,
            read,
        }
    }

    fn with(&mut self, work: impl FnOnce(&mut Vesper, &mut Desk<'_>)) {
        let view = self.target.create_view(&Default::default());
        let mut desk = Desk {
            renderer: &mut self.renderer,
            device: &self.d,
            queue: &self.q,
            target: &view,
            size: SIZE,
        };
        work(&mut self.scene, &mut desk);
    }

    fn shoot(&mut self, t: f32, camera: Option<Camera>) -> Vec<u8> {
        self.with(|scene, desk| scene.render(desk, t, camera));
        self.pixels()
    }
    fn pixels(&self) -> Vec<u8> {
        let mut e = self.d.create_command_encoder(&Default::default());
        e.copy_texture_to_buffer(
            self.target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &self.read,
                layout: TexelCopyBufferLayout {
                    bytes_per_row: Some(SIZE[0] * 4),
                    ..Default::default()
                },
            },
            self.target.size(),
        );
        self.q.submit([e.finish()]);
        self.read.slice(..).map_async(MapMode::Read, |r| r.unwrap());
        self.d.poll(PollType::wait_indefinitely()).unwrap();
        let pixels = self.read.slice(..).get_mapped_range().unwrap().to_vec();
        self.read.unmap();
        pixels
    }
}

fn differing(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).filter(|(a, b)| a != b).count()
}

#[test]
#[ignore = "requires Metal"]
fn a_seek_a_held_lens_and_a_fresh_run_repeat_the_frame() {
    repeat(vesper::FocusDepth::MaterialAlpha);
}

#[test]
#[ignore = "requires GPU"]
fn world_depth_survives_seek_and_focus_switches() {
    repeat(vesper::FocusDepth::World);
}

#[test]
#[ignore = "requires GPU"]
fn grain_focus_replays_through_the_handoff() {
    repeat(vesper::FocusDepth::Grains);
    let mut world = Stage::new(vesper::FocusDepth::World);
    let mut grains = Stage::new(vesper::FocusDepth::Grains);
    let held = vesper::moth(17.);
    assert!(differing(&world.shoot(14., None), &grains.shoot(14., None)) > 100);
    let before = grains.shoot(f32::from_bits(17f32.to_bits() - 1), Some(held));
    let at = grains.shoot(17., Some(held));
    let jumped = before
        .iter()
        .zip(&at)
        .filter(|(a, b)| a.abs_diff(**b) > 5)
        .count();
    println!(
        "channels jumping by more than 5 at focus handoff: {jumped}/{}",
        at.len()
    );
    assert!(jumped < at.len() / 1000);
}

fn repeat(depth: vesper::FocusDepth) {
    let mut stage = Stage::new(depth);
    let mut fresh = Stage::new(depth);
    for t in [3., 9., 13., 18., 22.] {
        let lens = vesper::moth(t);
        let other = Camera {
            eye: lens.eye + glam::vec3(-2., 1., 3.),
            ..lens
        };
        let reference = stage.shoot(t, None);
        let aside = stage.shoot(t, Some(other));
        let changed = differing(&reference, &aside);
        println!("{t}s: {changed} bytes changed on camera move");
        assert!(changed > reference.len() / 8);
        assert_eq!(
            differing(&reference, &stage.shoot(t, Some(lens))),
            0,
            "return at {t}"
        );
        assert!(differing(&reference, &stage.shoot(t + 0.4, Some(lens))) > reference.len() / 100);
        stage.shoot(0., None);
        assert_eq!(
            differing(&reference, &stage.shoot(t, None)),
            0,
            "seek at {t}"
        );
        assert_eq!(
            differing(&reference, &fresh.shoot(t, None)),
            0,
            "fresh at {t}"
        );
        assert_eq!(
            differing(&aside, &fresh.shoot(t, Some(other))),
            0,
            "fresh aside at {t}"
        );
    }
}
