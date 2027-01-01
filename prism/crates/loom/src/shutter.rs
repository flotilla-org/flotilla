//! Motion blur by accumulation. Threads cross at many depths and speeds, so
//! one velocity per pixel cannot describe them. Average whole moments in
//! linear HDR instead, then pass the mean on to the optics.
use prism_world::{
    gpu::{self, Slot, Stage},
    Layer, LayerEncoder, Lens, Resolve,
};
use wgpu::*;

pub struct Shutter {
    layout: BindGroupLayout,
    blend: RenderPipeline,
    copy: RenderPipeline,
    mean: Option<([u32; 2], TextureView)>,
    index: u32,
    count: u32,
}

impl Shutter {
    pub fn new(d: &Device) -> Self {
        let layout = gpu::layout(
            d,
            "Loom shutter",
            ShaderStages::FRAGMENT,
            &[(0, Slot::Image)],
        );
        let module = gpu::module(d, "Loom shutter", include_str!("shaders/shutter.wgsl"));
        let groups = [Some(&layout)];
        let make = |stage| gpu::draw(d, &module, "whole", Some("carry"), stage, None, &groups);
        Self {
            blend: make(Stage::Mix),
            copy: make(Stage::Cover),
            layout,
            mean: None,
            index: 0,
            count: 1,
        }
    }

    /// Say which moment of the exposure comes next.
    pub fn expose(&mut self, index: u32, count: u32) {
        (self.index, self.count) = (index, count);
    }

    pub fn single(&self) -> bool {
        self.count == 1
    }

    pub fn closing(&self) -> bool {
        self.index + 1 == self.count
    }
}

impl Layer for Shutter {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Shutter {
    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let d = lens.device;
        if self
            .mean
            .as_ref()
            .is_none_or(|(size, _)| *size != lens.size)
        {
            assert_eq!(self.index, 0, "the lens changed size with the shutter open");
            let view = crate::air::image(d, lens.size);
            self.mean = Some((lens.size, view));
        }
        let mean = &self.mean.as_ref().unwrap().1;
        // A running mean stays in range, unlike a sum of 32 bright moments.
        let weight = f64::from(self.index + 1).recip();
        for (pipeline, from, to) in [(&self.blend, source, mean), (&self.copy, mean, target)] {
            let group = gpu::group(d, &self.layout, &[(0, gpu::view(from))]);
            let mut pass = e.draw("Loom shutter", to, None);
            pass.set_pipeline(pipeline);
            pass.set_blend_constant(Color {
                r: weight,
                g: weight,
                b: weight,
                a: weight,
            });
            pass.set_bind_group(0, &group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
