//! Store a bounded crop of opaque depth with each submitted pose. The
//! pointer can arrive after this lens has rendered several newer images.
use super::*;
use glam::{Mat4, UVec2};
use prism_world::{gpu, LayerEncoder, Lens, Resolve};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Image {
    pixels: Buffer,
    mapped: Arc<AtomicBool>,
    inverse: Mat4,
    extent: UVec2,
    origin: UVec2,
    size: UVec2,
}

fn packed_bytes(size: UVec2) -> u64 {
    u64::from(size.x.div_ceil(2)) * u64::from(size.y) * 4
}

impl Image {
    #[cfg(all(feature = "display", target_os = "macos"))]
    pub(super) fn copied_bytes(&self) -> u64 {
        packed_bytes(self.size)
    }

    #[cfg(all(feature = "display", target_os = "macos"))]
    pub(super) fn buffer_bytes(&self) -> u64 {
        self.pixels.size()
    }

    fn pixel(&self, point: Vec2) -> Option<(UVec2, f32)> {
        if !point.is_finite() || point.min_element() < 0. || point.max_element() >= 1. {
            return None;
        }
        let pixel = (point * self.extent.as_vec2()).as_uvec2();
        if !self.mapped.load(Ordering::Acquire)
            || pixel.cmplt(self.origin).any()
            || pixel.cmpge(self.origin + self.size).any()
        {
            return None;
        }
        let local = pixel - self.origin;
        let index = (local.x * 2 + local.y * self.size.x.div_ceil(2) * 4) as usize;
        let Ok(map) = self.pixels.slice(..).get_mapped_range() else {
            return None;
        };
        let inverse = half::f16::from_le_bytes(map[index..index + 2].try_into().unwrap()).to_f32();
        Some((pixel, inverse))
    }
    fn corners(&self, pixel: UVec2, eye: Vec3) -> [Vec3; 4] {
        [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE].map(|offset| {
            let uv = (pixel.as_vec2() + offset) / self.extent.as_vec2();
            self.inverse
                .project_point3(vec3(uv.x * 2. - 1., 1. - uv.y * 2., 0.5))
                - eye
        })
    }

    pub(super) fn visible(&self, point: Vec2, pose: &Pose, hit: Vec3) -> bool {
        let Some((pixel, inverse)) = self.pixel(point) else {
            return false;
        };
        let eye = pose.camera.eye;
        let forward = (pose.camera.target - eye).normalize();
        let distance = (hit - eye).dot(forward);
        // The nearest opaque MSAA sample may lie closer on a sloped face
        // than the centre ray. Test the authored surface across this pixel.
        let Some(shape) = &pose.spatial else {
            return false;
        };
        let nearest = self
            .corners(pixel, eye)
            .into_iter()
            .filter_map(|dir| shape.pick(eye, dir))
            .map(|p| (p - eye).dot(forward))
            .fold(distance, f32::min);
        inverse > 0. && nearest > 0. && inverse * nearest <= 1. + 1. / 1024.
    }
    pub(super) fn exposed(&self, point: Vec2, pose: &Pose, ray: Vec3, hit: &CapHit<u64>) -> bool {
        let Some((pixel, inverse)) = self.pixel(point) else {
            return false;
        };
        let corners = self.corners(pixel, pose.camera.eye);
        depth::exposed(inverse, pose.camera, pose.mount, ray, corners, hit)
    }
}

pub(super) struct Reader {
    layout: BindGroupLayout,
    pipeline: ComputePipeline,
    scratch: Option<Buffer>,
}

impl Reader {
    #[cfg(all(feature = "display", target_os = "macos"))]
    pub(super) fn scratch_bytes(&self) -> u64 {
        self.scratch.as_ref().map_or(0, Buffer::size)
    }

    pub(super) fn new(d: &Device) -> Self {
        let layout = gpu::layout(
            d,
            "Pick crop",
            ShaderStages::COMPUTE,
            &[
                (0, gpu::Slot::Image),
                (1, gpu::Slot::Uniform),
                (2, gpu::Slot::Write),
            ],
        );
        let module = gpu::module(
            d,
            "Pick crop",
            r#"
        @group(0) @binding(0) var axial: texture_2d<f32>;
        @group(0) @binding(1) var<uniform> crop: vec4u;
        @group(0) @binding(2) var<storage,read_write> values: array<u32>;
        @compute @workgroup_size(8,8)
        fn measure(@builtin(global_invocation_id) p:vec3u) {
            let local = vec2u(p.x*2u, p.y);
            if all(local < crop.zw) {
                let left = vec2i(local + crop.xy);
                let right = left + vec2i(select(0, 1, local.x+1u < crop.z), 0);
                let near = vec2f(textureLoad(axial, left, 0).r, textureLoad(axial, right, 0).r);
                values[p.y * ((crop.z+1u)/2u) + p.x] = pack2x16float(near);
            }
        }"#,
        );
        Self {
            pipeline: gpu::compute(d, &module, "measure", &[Some(&layout)]),
            layout,
            scratch: None,
        }
    }

    fn capture(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        mount: Mount,
        spatial: Option<&relationship::SpatialPose>,
        previous: Option<Image>,
    ) -> Option<Image> {
        let d = lens.device;
        let extent = UVec2::from(lens.size);
        let (origin, size) = bounds(lens.view_projection, extent, mount, spatial)?;
        // The source is RG16Float. Keep the nearest sample in its original precision.
        let bytes = packed_bytes(size);
        if bytes.next_power_of_two() > d.limits().max_storage_buffer_binding_size {
            return None;
        }
        if self.scratch.as_ref().is_none_or(|b| b.size() < bytes) {
            self.scratch = Some(gpu::buffer(
                d,
                "Pick crop",
                bytes.next_power_of_two(),
                BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            ));
        }
        let scratch = self.scratch.as_ref().unwrap();
        let crop = gpu::filled(
            d,
            "Crop",
            BufferUsages::UNIFORM,
            bytemuck::cast_slice(&[origin.x, origin.y, size.x, size.y]),
        );
        let group = gpu::group(
            d,
            &self.layout,
            &[
                (0, gpu::view(lens.samples.axial.unwrap())),
                (1, crop.as_entire_binding()),
                (2, scratch.as_entire_binding()),
            ],
        );
        {
            let mut pass = e.compute("Pick crop");
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(size.x.div_ceil(16), size.y.div_ceil(8), 1);
        }
        let pixels = if let Some(old) =
            previous.filter(|p| p.pixels.size() >= bytes && p.mapped.load(Ordering::Acquire))
        {
            old.pixels.unmap();
            old.pixels
        } else {
            gpu::buffer(
                d,
                "Displayed depth",
                bytes.next_power_of_two(),
                BufferUsages::MAP_READ,
            )
        };
        e.encoder
            .copy_buffer_to_buffer(scratch, 0, &pixels, 0, bytes);
        let mapped = Arc::new(AtomicBool::new(false));
        let ready = mapped.clone();
        e.encoder
            .map_buffer_on_submit(&pixels, MapMode::Read, .., move |result| {
                ready.store(result.is_ok(), Ordering::Release)
            });
        Some(Image {
            pixels,
            mapped,
            inverse: lens.view_projection.inverse(),
            origin,
            size,
            extent,
        })
    }
}

// Bound the 360 × 216 mm study plate and tallest part in its own frame.
fn bounds(
    matrix: Mat4,
    extent: UVec2,
    mount: Mount,
    spatial: Option<&relationship::SpatialPose>,
) -> Option<(UVec2, UVec2)> {
    let mut low = extent.as_vec2();
    let mut high = Vec2::ZERO;
    let mut include = |point: Vec3| {
        let p = matrix * point.extend(1.);
        if p.w <= 0. {
            return None;
        }
        let pixel = (Vec2::new(p.x, -p.y) / p.w + Vec2::ONE) * 0.5 * extent.as_vec2();
        low = low.min(pixel);
        high = high.max(pixel);
        Some(())
    };
    if let Some(shape) = spatial {
        for point in shape.points() {
            include(point)?;
        }
    }
    for x in [-180., 180.] {
        for z in [-108., 108.] {
            for y in [0., 25.] {
                include(mount.point([x, y, z]))?;
            }
        }
    }
    let min = low.floor().as_uvec2();
    let max = high.ceil().as_uvec2().min(extent);
    min.cmplt(max).all().then(|| (min, max - min))
}

pub(super) struct Film<'a> {
    pub reader: Option<&'a mut Reader>,
    pub film: &'a mut dawn::Film,
    pub mount: Mount,
    pub spatial: Option<&'a relationship::SpatialPose>,
    pub image: Option<Image>,
}

impl Layer for Film<'_> {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Film<'_> {
    fn display_linear_output(&self) -> bool {
        true
    }
    fn axial_depth(&self) -> bool {
        self.reader.is_some()
    }
    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        self.image = self
            .reader
            .as_mut()
            .and_then(|r| r.capture(lens, e, self.mount, self.spatial, self.image.take()));
        self.film.resolve(lens, e, source, target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_study_contains_every_visible_contact() {
        let mut sea = Sea::default();
        for tick in [114, 122, 138] {
            let frame = signal(tick).playback();
            for mount in [
                sea.at(tick),
                Mount {
                    at: Vec3::ZERO,
                    axes: Mat3::IDENTITY,
                },
            ] {
                for camera in mount.cameras() {
                    for [w, h] in [SIZE, [321, 181], [640, 1024]] {
                        let extent = UVec2::new(w, h);
                        let matrix = camera.matrix(w as f32 / h as f32);
                        let (origin, size) = bounds(matrix, extent, mount, None).unwrap();
                        assert!((origin + size).cmple(extent).all());
                        for id in frame.layout().ids() {
                            let cap = frame.anchor(id).unwrap().cap_mm(&frame).unwrap();
                            let p = matrix.project_point3(mount.point(cap));
                            let uv = Vec2::new(p.x + 1., 1. - p.y) * 0.5;
                            if uv.min_element() >= 0. && uv.max_element() < 1. {
                                let pixel = (uv * extent.as_vec2()).as_uvec2();
                                assert!(
                                    pixel.cmpge(origin).all() && pixel.cmplt(origin + size).all()
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
