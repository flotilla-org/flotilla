//! Motion blur from depth, both cameras and the rider's own movement. Prism's
//! develop pass has one for a world that slides along a course axis. It knows
//! nothing of a lens that turns, or of a rider who keeps pace with it.
use glam::Mat4;
use prism_world::{
    gpu::{self, Slot, Stage},
    motion::{self, MotionBlur, MotionField},
    Layer, LayerEncoder, LayerLayouts, Lens, Resolve,
};
use wgpu::*;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Shutter {
    before: [[f32; 4]; 4],
    carried: [[f32; 4]; 4],
    size: [f32; 4],
}

pub enum Source {
    Original,
    Separate(Box<MotionField>),
    Fused,
}

pub struct Blur {
    /// World to clip when the shutter opened.
    pub before: Mat4,
    /// The rider's world position now to then.
    pub carried: Mat4,
    pub source: Source,
    pub cut: bool,
    layout: BindGroupLayout,
    /// Runs before the scene group exists in this module's layout.
    scene: BindGroup,
    uniform: Buffer,
    filter: MotionBlur,
    motion: RenderPipeline,

    /// Sparks and falling needles, drawn as streaks over the finished blur.
    glints: [RenderPipeline; 2],
    pub counts: [u32; 2],
    under: BindGroupLayout,
    images: gpu::LensScratch<TextureView>,
}

fn image(d: &Device, size: [u32; 2]) -> TextureView {
    gpu::image(d, "Motion", size, 1, 1, TextureUsages::RENDER_ATTACHMENT).view
}

impl Blur {
    pub(crate) fn retain_extent(&mut self, size: [u32; 2]) -> usize {
        let mut dropped = self.images.retain_extent(size) + self.filter.retain_extent(size);
        if let Source::Separate(field) = &mut self.source {
            dropped += field.retain_extent(size);
        }
        dropped
    }

    pub fn new(
        d: &Device,
        scene_layout: &BindGroupLayout,
        scene: &BindGroup,
        scene_module: &ShaderModule,
    ) -> Self {
        let lens = LayerLayouts::new(d);
        let layout = gpu::layout(
            d,
            "Motion",
            ShaderStages::FRAGMENT,
            &[(0, Slot::Uniform), (1, Slot::Image), (2, Slot::Image)],
        );
        let module = gpu::module(d, "Motion", include_str!("shaders/blur.wgsl"));
        let groups = [Some(&lens.lit), Some(scene_layout), Some(&layout)];
        let make = |fs| gpu::draw(d, &module, "cover", Some(fs), Stage::Cover, None, &groups);
        let under = gpu::layout(d, "Glints", ShaderStages::FRAGMENT, &[(0, Slot::Image)]);
        let groups = [Some(&lens.lit), Some(scene_layout), Some(&under)];
        let glint = |vs, fs| gpu::draw(d, scene_module, vs, Some(fs), Stage::Over, None, &groups);
        Self {
            glints: [glint("mote", "mote_shade"), glint("streak", "streak_shade")],
            counts: [0; 2],
            under,
            before: Mat4::IDENTITY,
            carried: Mat4::IDENTITY,
            source: Source::Original,
            cut: false,
            motion: make("motion"),
            filter: MotionBlur::new(d),
            scene: scene.clone(),
            uniform: gpu::buffer(
                d,
                "Motion",
                size_of::<Shutter>() as u64,
                BufferUsages::UNIFORM,
            ),
            images: Default::default(),
            layout,
        }
    }
}

impl Layer for Blur {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Blur {
    fn axial_depth(&self) -> bool {
        true
    }

    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let d = lens.device;
        let size = lens.size;
        let moves = self.images.get(lens.first, size, || image(d, size));
        // In field mode, the scene supplies just the visible rider. Prism
        // reconstructs static surfaces and sky from the same shutter.
        let body = || motion::reprojection(lens.view_projection, self.before * self.carried);
        let (mode, before, carried, enabled) = match self.source {
            // Resetting the camera alone still leaves the rider moving across a cut.
            Source::Original => (0., self.before, self.carried, f32::from(!self.cut)),
            Source::Separate(_) => (1., self.before, body(), 1.),
            Source::Fused => (
                2.,
                motion::reprojection(lens.view_projection, self.before),
                body(),
                f32::from(!self.cut),
            ),
        };
        lens.stage_uniform(
            e,
            &self.uniform,
            &Shutter {
                before: before.to_cols_array_2d(),
                carried: carried.to_cols_array_2d(),
                size: [size[0] as f32, size[1] as f32, mode, enabled],
            },
        );
        let depth = lens.samples.axial.expect("axial depth was requested");
        {
            let group = gpu::group(
                d,
                &self.layout,
                &[
                    (0, self.uniform.as_entire_binding()),
                    (1, gpu::view(source)),
                    (2, gpu::view(depth)),
                ],
            );
            let mut pass = e.draw("Motion", moves, Some(Color::TRANSPARENT));
            pass.set_pipeline(&self.motion);
            pass.set_bind_group(0, lens.lit, &[]);
            pass.set_bind_group(1, &self.scene, &[]);
            pass.set_bind_group(2, &group, &[]);
            pass.draw(0..3, 0..1);
        }
        let moves = match &mut self.source {
            Source::Separate(field) => {
                field.encode(lens, e, (!self.cut).then_some(self.before), Some(moves))
            }
            Source::Original | Source::Fused => moves,
        };
        self.filter.apply(lens, e, source, moves, target);
        let group = gpu::group(d, &self.under, &[(0, gpu::view(depth))]);
        let mut pass = e.draw("Glints", target, None);
        pass.set_bind_group(0, lens.lit, &[]);
        pass.set_bind_group(1, &self.scene, &[]);
        pass.set_bind_group(2, &group, &[]);
        for (pipeline, count) in self.glints.iter().zip(self.counts) {
            pass.set_pipeline(pipeline);
            pass.draw(0..6, 0..count);
        }
    }
}
