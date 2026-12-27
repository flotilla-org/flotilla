//! Seeks and held cameras must repeat a frame exactly.
use prism_world::{Camera, Renderer};
use small_hours::{block_on, seat, Desk, Hours, Pen, SECONDS};
use wgpu::*;

const SIZE: [u32; 2] = [320, 180];

struct Stage {
    d: Device,
    q: Queue,
    renderer: Renderer,
    scene: Hours,
    target: Texture,
    read: Buffer,
}

impl Stage {
    fn new(pen: Pen) -> Self {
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
            renderer: Renderer::with_options(&d, format, Hours::options()),
            scene: Hours::with_pen(&d, pen),
            d,
            q,
            target,
            read,
        };
        // New pipelines can settle for a few hundred milliseconds on Metal.
        for _ in 0..3 {
            for t in [3., 20.] {
                stage.shoot(t, None);
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        stage
    }

    fn with(&mut self, work: impl FnOnce(&mut Hours, &mut Desk<'_>)) {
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
    let original = check_replay(Pen::Normal);
    let hull = check_replay(Pen::Hull);
    let delta = differing(&original, &hull);
    assert!(delta > 0 && delta < original.len() / 5, "pen delta {delta}");
}

fn check_replay(pen: Pen) -> Vec<u8> {
    let mut stage = Stage::new(pen);
    let mut fresh = Stage::new(pen);
    let other = Camera {
        eye: glam::vec3(1.2, 0.9, 2.8),
        ..seat()
    };
    // Asleep, first dawn, leaving a mouth, the fastest stretch, and the hiccup.
    for t in [1., 11.125, 13.375, 16.1875, 21.125, 26.375] {
        let reference = stage.shoot(t, None);
        let aside = stage.shoot(t, Some(other));
        assert!(differing(&reference, &aside) > reference.len() / 8);
        assert_eq!(
            differing(&reference, &stage.shoot(t, Some(seat()))),
            0,
            "return at {t}"
        );
        assert!(differing(&reference, &stage.shoot(t + 0.4, None)) > reference.len() / 100);
        stage.shoot(0., None);
        let seek = stage.shoot(t, None);
        assert_eq!(differing(&reference, &seek), 0, "seek at {t}");
        // These times are exact in binary, so a loop later is the same instant.
        let replay = stage.shoot(t + SECONDS, None);
        assert_eq!(differing(&reference, &replay), 0, "replay at {t}");
        assert_eq!(
            differing(&reference, &fresh.shoot(t, None)),
            0,
            "fresh at {t}"
        );
    }
    stage.shoot(16.17, None)
}
