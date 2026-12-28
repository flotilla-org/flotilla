//! Independent analytic surface. The host supplies the lens and opaque depth test.
use super::*;
use prism_world::{LayerLayouts, ViewRole};

pub(super) struct Pearl {
    pipelines: [Option<RenderPipeline>; 2],
    shape: BindGroup,
}

impl Pearl {
    pub(super) fn new(device: &Device, depth: prism_world::DepthPolicy, center: Vec3) -> Self {
        let shader = gpu::module(device, "Pearl", include_str!("pearl.wgsl"));
        let frame = LayerLayouts::new(device);
        let layout = gpu::layout(
            device,
            "Pearl",
            ShaderStages::FRAGMENT,
            &[(0, gpu::Slot::Uniform)],
        );
        let buffer = gpu::filled(
            device,
            "Pearl",
            BufferUsages::UNIFORM,
            bytemuck::cast_slice(&center.extend(0.025).to_array()),
        );
        let shape = gpu::group(device, &layout, &[(0, buffer.as_entire_binding())]);
        let pipelines = [false, true].map(|reversed| {
            [ViewRole::Primary, ViewRole::Observer]
                .iter()
                .any(|role| depth.reversed(*role) == reversed)
                .then(|| {
                    gpu::draw_with_lens_depth(
                        device,
                        &shader,
                        "full",
                        Some("surface"),
                        gpu::Stage::World,
                        None,
                        &[Some(&frame.frame), Some(&layout)],
                        Default::default(),
                        reversed,
                    )
                })
        });
        Self { pipelines, shape }
    }
}

impl Layer for Pearl {
    fn world(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        pass.set_pipeline(self.pipelines[lens.reversed as usize].as_ref().unwrap());
        pass.set_bind_group(0, lens.frame, &[]);
        pass.set_bind_group(1, &self.shape, &[]);
        pass.draw(0..3, 0..1);
    }
}
