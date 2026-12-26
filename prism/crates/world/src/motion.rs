//! Optional screen-space displacement during an explicit shutter interval.
//! The host owns camera history. Sample poses from simulation time, including
//! on repeated draws. Never use the last invocation as a previous camera.

use crate::{
    gpu::{self, Slot, Stage},
    LayerEncoder, Lens,
};
use glam::Mat4;
use wgpu::*;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Reproject {
    previous: [[f32; 4]; 4],
    options: [f32; 4],
}

// A perspective clip position divided by axial distance has W=1.
// Replace projected Z with world W before that division to get exactly
// (ndc.x, ndc.y, reciprocal distance, 1). This avoids subtracting a large
// absolute camera position from a point on a very close near plane.
/// Map (NDC x, NDC y, reciprocal axial distance, 1) to previous clip
/// space for a perspective lens. For a rigid subject, pass the previous
/// camera matrix times the current-to-previous world transform as previous.
pub fn reprojection(mut current: Mat4, previous: Mat4) -> Mat4 {
    current.x_axis.z = 0.;
    current.y_axis.z = 0.;
    current.z_axis.z = 0.;
    current.w_axis.z = 1.;
    (previous.as_dmat4() * current.as_dmat4().inverse()).as_mat4()
}

/// One RGBA16Float field at the current internal resolution. XY is current
/// minus previous position in pixels (+Y down), Z nearest reciprocal axial
/// distance and W edge isolation. No state is inferred from draw order.
pub struct MotionField {
    layout: BindGroupLayout,
    pipeline: RenderPipeline,
    uniform: Buffer,
    image: gpu::LensScratch<TextureView>,
}

impl MotionField {
    /// Retain scratch only for this internal lens size. Returns the number
    /// of discarded extent slots, regardless of textures per slot.
    pub fn retain_extent(&mut self, size: [u32; 2]) -> usize {
        self.image.retain_extent(size)
    }

    pub fn new(d: &Device) -> Self {
        let layout = gpu::layout(
            d,
            "Velocity",
            ShaderStages::FRAGMENT,
            &[(0, Slot::Uniform), (1, Slot::Image), (2, Slot::Image)],
        );
        let module = gpu::module(d, "Velocity", include_str!("motion.wgsl"));
        let pipeline = gpu::draw(
            d,
            &module,
            "cover",
            Some("velocity"),
            Stage::Cover,
            None,
            &[Some(&layout)],
        );
        Self {
            layout,
            pipeline,
            image: Default::default(),
            uniform: gpu::buffer(
                d,
                "Velocity",
                size_of::<Reproject>() as u64,
                BufferUsages::UNIFORM,
            ),
        }
    }

    /// Call during resolve with axial_depth enabled. Supply the world-to-clip
    /// matrix from shutter open for this lens. None on cut, seek or invalid
    /// history zeros even authored motion. A clear sky only receives rotation.
    ///
    /// Optional overrides have the output layout and extent. Draw the nearest
    /// moving surface per pixel, with zero Z for unclaimed pixels. Z must match
    /// the visible sample within one positive half-float step. A matching zero
    /// XY is an explicit stationary subject. W in [0,1] controls edge isolation.
    /// Consume the returned view before encoding the next lens into this field.
    pub fn encode(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        previous: Option<Mat4>,
        overrides: Option<&TextureView>,
    ) -> &TextureView {
        let size = lens.size;
        let view = self.image.get(lens.first, size, || {
            let usage = TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC;
            gpu::image(lens.device, "Velocity", size, 1, 1, usage).view
        });
        let depth = lens.samples.axial.expect("MotionField needs axial_depth");
        let matrix = previous.map_or(Mat4::IDENTITY, |before| {
            reprojection(lens.view_projection, before)
        });
        lens.stage_uniform(
            e,
            &self.uniform,
            &Reproject {
                previous: matrix.to_cols_array_2d(),
                options: [
                    size[0] as f32,
                    size[1] as f32,
                    f32::from(overrides.is_some()),
                    f32::from(previous.is_some()),
                ],
            },
        );
        let group = gpu::group(
            lens.device,
            &self.layout,
            &[
                (0, self.uniform.as_entire_binding()),
                (1, gpu::view(depth)),
                (2, gpu::view(overrides.unwrap_or(depth))),
            ],
        );
        let mut pass = e.draw("Velocity", view, Some(Color::TRANSPARENT));
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
        view
    }
}

/// HDR blur over a velocity image. Independent of camera history, scene
/// bindings and alpha conventions. The two tile images are reused per size.
pub struct MotionBlur {
    layout: BindGroupLayout,
    sampler: Sampler,
    longest: RenderPipeline,
    spread: RenderPipeline,
    gather: RenderPipeline,
    tiles: gpu::LensScratch<[TextureView; 2]>,
}

impl MotionBlur {
    fn tile_extent(size: [u32; 2]) -> [u32; 2] {
        size.map(|n| n.div_ceil(16))
    }

    /// Retain scratch only for this internal lens size. Returns the number
    /// of discarded extent slots, regardless of textures per slot.
    pub fn retain_extent(&mut self, size: [u32; 2]) -> usize {
        self.tiles.retain_extent(Self::tile_extent(size))
    }

    pub fn new(d: &Device) -> Self {
        let layout = gpu::layout(
            d,
            "Motion blur",
            ShaderStages::FRAGMENT,
            &[
                (0, Slot::Image),
                (1, Slot::Image),
                (2, Slot::Image),
                (3, Slot::Filter),
            ],
        );
        let module = gpu::module(d, "Motion blur", include_str!("motion_blur.wgsl"));
        let make = |fs| {
            gpu::draw(
                d,
                &module,
                "cover",
                Some(fs),
                Stage::Cover,
                None,
                &[Some(&layout)],
            )
        };
        Self {
            longest: make("longest"),
            spread: make("spread"),
            gather: make("gather"),
            sampler: d.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                ..Default::default()
            }),
            layout,
            tiles: Default::default(),
        }
    }

    /// Read a field in [MotionField] units. Filter reach is limited to 56 px.
    /// All three views must be distinct and match the internal lens size.
    /// Alpha passes through unchanged. Draw any streak particles afterwards.
    pub fn apply(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        field: &TextureView,
        target: &TextureView,
    ) {
        let size = Self::tile_extent(lens.size);
        let [longest, around] = self.tiles.get(lens.first, size, || {
            std::array::from_fn(|_| {
                gpu::image(
                    lens.device,
                    "Motion tiles",
                    size,
                    1,
                    1,
                    TextureUsages::RENDER_ATTACHMENT,
                )
                .view
            })
        });
        for (label, pipeline, tiles, to) in [
            ("Motion tiles", &self.longest, field, longest),
            ("Motion reach", &self.spread, longest, around),
            ("Motion gather", &self.gather, around, target),
        ] {
            let group = gpu::group(
                lens.device,
                &self.layout,
                &[
                    (0, gpu::view(source)),
                    (1, gpu::view(field)),
                    (2, gpu::view(tiles)),
                    (3, BindingResource::Sampler(&self.sampler)),
                ],
            );
            let mut pass = e.draw(label, to, Some(Color::TRANSPARENT));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Camera, ClipRange};
    use glam::{Vec3, Vec4};

    #[test]
    fn reproject_turning_camera_and_rigid_body_at_distance() {
        // The trackside failure occurred hundreds of metres from the origin.
        // Compare projected coordinates of known points against the field
        // calculation, including a camera roll and direction at infinity.
        let range = ClipRange::new(0.07, 2600.).unwrap();
        let eye = Vec3::new(127., 23., 419.497);
        let camera = |position: Vec3, yaw: f32| Camera {
            eye: position,
            target: position + Vec3::new(yaw, -0.12, 1.),
            fov_y: 1.1,
        };
        let now = camera(eye, 0.2);
        let then = camera(eye - Vec3::new(0.2, 0., 0.5), 0.18);
        for reverse in [false, true] {
            let current = range.matrix(now, 16. / 9., 0.17, reverse);
            let previous = range.matrix(then, 16. / 9., 0.14, reverse);
            for offset in [Vec3::ZERO, Vec3::new(0.1, -0.2, -0.15)] {
                let body = previous * Mat4::from_translation(offset);
                let transform = reprojection(current, body);
                for point in [
                    (eye + Vec3::new(0., 0., 0.25)).extend(1.),
                    (eye + Vec3::new(-2., 1., 11.)).extend(1.),
                    (eye + Vec3::new(300., -100., 1800.)).extend(1.),
                    Vec4::new(0.15, 0., 1., 0.),
                ] {
                    let clip = current.as_dmat4() * point.as_dvec4();
                    let expected = body.as_dmat4() * point.as_dvec4();
                    let mut input = (clip / clip.w).as_vec4();
                    input.z = (f64::from(point.w) / clip.w) as f32;
                    let result = transform * input;
                    let projected = result.truncate().truncate() / result.w;
                    let reference = (expected / expected.w).as_vec4().truncate().truncate();
                    // Less than one hundredth of a pixel on a 4K image.
                    assert!(projected.distance(reference) * 1920. < 0.01);
                }
            }
        }
    }
}

mod subjects;
pub use subjects::{RigidSubject, SubjectPass};
