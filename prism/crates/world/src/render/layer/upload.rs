use super::*;
use wgpu::util::{BufferInitDescriptor, DeviceExt};

impl Lens<'_> {
    /// Replace a small uniform at this point in the command stream.
    ///
    /// Both lenses of a split can use the same destination, even in one
    /// submission. The destination needs COPY_DST and enough room for the
    /// whole value. Each call allocates one staging buffer. For many writes,
    /// allocate disjoint source ranges and encode the copies yourself.
    pub fn stage_uniform<T: bytemuck::Pod>(
        &self,
        e: &mut LayerEncoder<'_>,
        destination: &Buffer,
        value: &T,
    ) {
        let contents = bytemuck::bytes_of(value);
        let bytes = contents.len() as u64;
        assert!(bytes > 0 && bytes.is_multiple_of(COPY_BUFFER_ALIGNMENT));
        let source = self.device.create_buffer_init(&BufferInitDescriptor {
            label: Some("Prism lens uniform upload"),
            contents,
            usage: BufferUsages::COPY_SRC,
        });
        e.encoder
            .copy_buffer_to_buffer(&source, 0, destination, 0, bytes);
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires Metal"]
fn split_keeps_each_lens_value_in_one_submission() {
    struct Probe {
        uniform: Buffer,
        result: Buffer,
        offset: u64,
    }
    impl Layer for Probe {
        fn compute(&mut self, lens: &Lens<'_>, e: &mut LayerEncoder<'_>) {
            let rgba = if lens.camera.eye.x < 0. {
                [1f32, 0., 0., 1.]
            } else {
                [0f32, 0., 1., 1.]
            };
            lens.stage_uniform(e, &self.uniform, &rgba);
            e.encoder
                .copy_buffer_to_buffer(&self.uniform, 0, &self.result, self.offset, 16);
            self.offset += 16;
        }
    }
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )
    .unwrap();
    let (d, q) = crate::block_on(adapter.request_device(&Default::default())).unwrap();
    let buffer = |size, usage| {
        d.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    };
    let mut probe = Probe {
        uniform: buffer(
            16,
            BufferUsages::UNIFORM | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        ),
        result: buffer(32, BufferUsages::COPY_DST | BufferUsages::MAP_READ),
        offset: 0,
    };
    let format = TextureFormat::Rgba8UnormSrgb;
    let target = target_view(&d, 64, 32, format, 1, TextureUsages::COPY_SRC);
    let mut renderer = Renderer::new(&d, format);
    let sun = crate::Sun {
        direction: Vec3::new(-0.5, 0.8, 0.1).normalize(),
        time: 1.,
        speed: 0.,
        shaft: [0.; 4],
        bend: Default::default(),
    };
    let mut e = d.create_command_encoder(&Default::default());
    let cameras = [-1., 1.].map(|x| Camera {
        eye: Vec3::new(x, 3., -5.),
        target: Vec3::ZERO,
        fov_y: 0.9,
    });
    assert!(renderer.compose_layered(
        &d,
        &q,
        &mut e,
        &target,
        [64, 32],
        Some((&Mesh::default(), sun)),
        Composition::Split(cameras),
        ViewRole::Primary,
        &mut [&mut probe]
    ));
    q.submit([e.finish()]);
    probe
        .result
        .slice(..)
        .map_async(MapMode::Read, |r| r.unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    let bytes = probe.result.slice(..).get_mapped_range().unwrap();
    assert_eq!(
        bytemuck::cast_slice::<_, f32>(&bytes),
        &[1., 0., 0., 1., 0., 0., 1., 1.]
    );
}
