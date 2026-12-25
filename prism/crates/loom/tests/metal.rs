//! Seeks and held cameras must repeat a frame exactly.
use prism_loom::{block_on, Desk, Loom};
use prism_world::{Camera, Renderer};
use wgpu::*;

const SIZE: [u32; 2] = [320, 180];

struct Stage {
    d: Device,
    q: Queue,
    renderer: Renderer,
    scene: Loom,
    target: Texture,
    read: Buffer,
}

impl Stage {
    fn new() -> Self {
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
        let mut stage = Self {
            renderer: Renderer::with_options(&d, format, Loom::options()),
            scene: Loom::new(&d),
            d,
            q,
            target,
            read,
        };
        // New pipelines can settle for a few hundred milliseconds on Metal.
        for _ in 0..3 {
            for t in [3., 20.] {
                stage.film(t);
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        stage
    }

    fn with(&mut self, work: impl FnOnce(&mut Loom, &mut Desk<'_>)) {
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

    fn seek(&mut self, seconds: f32) {
        self.with(|scene, desk| {
            scene.seek(seconds);
            let mut e = desk.device.create_command_encoder(&Default::default());
            scene.prepare(desk, &mut e);
            desk.queue.submit([e.finish()]);
        });
    }

    fn shoot(&mut self, camera: Camera) -> Vec<u8> {
        self.with(|scene, desk| {
            let mut e = desk.device.create_command_encoder(&Default::default());
            assert!(scene.draw(desk, &mut e, camera));
            desk.queue.submit([e.finish()]);
        });
        self.pixels()
    }

    fn film(&mut self, seconds: f32) -> Vec<u8> {
        self.with(|scene, desk| scene.film(desk, seconds, 60., 8));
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
    let mut stage = Stage::new();
    for held in [4.2, 17.5] {
        stage.seek(held);
        let lens = stage.scene.camera;
        let first = stage.shoot(lens);
        // Another lens looks at the same held moment.
        let aside = Camera {
            eye: lens.eye + glam::vec3(-6., 1., -1.5),
            ..lens
        };
        let other = stage.shoot(aside);
        assert!(differing(&first, &other) > first.len() / 4);
        assert_eq!(differing(&first, &stage.shoot(lens)), 0, "held lens");
        for t in [10.4, 28., 1.] {
            stage.seek(t);
            let elsewhere = stage.shoot(stage.scene.camera);
            assert!(differing(&first, &elsewhere) > first.len() / 4);
        }
        stage.seek(held);
        assert_eq!(differing(&first, &stage.shoot(lens)), 0, "seek");
        let mut fresh = Stage::new();
        fresh.seek(held);
        assert_eq!(differing(&first, &fresh.shoot(lens)), 0, "fresh device");
    }
}

#[test]
#[ignore = "requires Metal"]
fn an_exposure_blurs_motion_and_repeats_after_a_seek() {
    let mut stage = Stage::new();
    for at in [4.2, 17.5] {
        let first = stage.film(at);
        stage.seek(at);
        let sharp = stage.shoot(stage.scene.camera);
        assert!(differing(&first, &sharp) > first.len() / 4);
        stage.film(27.);
        assert_eq!(differing(&first, &stage.film(at)), 0, "exposure at {at}");
    }
    // At rest an exposure keeps the picture's brightness.
    let mean = |p: &[u8]| p.iter().map(|&v| f64::from(v)).sum::<f64>() / p.len() as f64;
    let blurred = mean(&stage.film(28.));
    stage.seek(28.);
    let still = mean(&stage.shoot(stage.scene.camera));
    assert!((blurred - still).abs() < 1.5, "{blurred} against {still}");
}

#[test]
#[ignore = "requires Metal"]
fn frozen_view_keeps_shuttle_motion_and_replays_after_a_seek() {
    let mut stage = Stage::new();
    let t = 4.2;
    let moving = stage.film(t);
    stage.seek(t);
    let midpoint = stage.scene.camera;
    let sharp = stage.shoot(midpoint);
    let expose = |stage: &mut Stage| {
        stage.with(|scene, desk| scene.expose(desk, t, 60., 8, Some(midpoint)));
        stage.pixels()
    };
    let frozen = expose(&mut stage);
    assert!(differing(&frozen, &sharp) > sharp.len() / 20);
    assert!(differing(&frozen, &moving) > moving.len() / 20);
    stage.film(17.5);
    assert_eq!(differing(&frozen, &expose(&mut stage)), 0);
    assert_eq!(differing(&moving, &stage.film(t)), 0);
}
