//! Sunlit dust between the lens and the threads. Marches the sun map at half
//! size, then blends by distance so thin threads keep clean edges.
use crate::works::Works;
use prism_world::{
    gpu::{self, Slot, Stage},
    Layer, LayerEncoder, LayerLayouts, Lens, Resolve, SampleInputs,
};
use wgpu::*;

pub struct Air {
    loom: BindGroup,
    layout: BindGroupLayout,
    gather: RenderPipeline,
    mingle: RenderPipeline,
    blank: TextureView,
    half: Option<([u32; 2], TextureView)>,
}

pub(crate) fn image(d: &Device, size: [u32; 2]) -> TextureView {
    gpu::image(d, "Loom air", size, 1, 1, TextureUsages::RENDER_ATTACHMENT).view
}

impl Air {
    pub fn new(d: &Device, works: &Works) -> Self {
        let lens = LayerLayouts::new(d);
        let layout = gpu::layout(
            d,
            "Loom air",
            ShaderStages::FRAGMENT,
            &[
                (0, Slot::Image),
                (1, Slot::Samples(TextureSampleType::Depth)),
                (2, Slot::Image),
            ],
        );
        let module = gpu::module(d, "Loom air", include_str!("shaders/air.wgsl"));
        let groups = [Some(&lens.lit), Some(&works.layout), Some(&layout)];
        let make = |fs| gpu::draw(d, &module, "cover", Some(fs), Stage::Cover, None, &groups);
        Self {
            loom: works.group.clone(),
            gather: make("gather"),
            mingle: make("mingle"),
            blank: image(d, [1; 2]),
            half: None,
            layout,
        }
    }
}

impl Layer for Air {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Air {
    fn sample_inputs(&self) -> SampleInputs {
        SampleInputs {
            color: false,
            depth: true,
        }
    }

    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let depth = lens.samples.depth.expect("multisampled world depth");
        let size = lens.size.map(|n| n.div_ceil(2));
        if self.half.as_ref().is_none_or(|(old, _)| *old != size) {
            self.half = Some((size, image(lens.device, size)));
        }
        let half = &self.half.as_ref().unwrap().1;
        for (label, pipeline, haze, to) in [
            ("Loom shafts", &self.gather, &self.blank, half),
            ("Loom air", &self.mingle, half, target),
        ] {
            let images = [(0, source), (1, depth), (2, haze)].map(|(n, v)| (n, gpu::view(v)));
            let images = gpu::group(lens.device, &self.layout, &images);
            let mut pass = e.draw(label, to, Some(Color::TRANSPARENT));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, lens.lit, &[]);
            pass.set_bind_group(1, &self.loom, &[]);
            pass.set_bind_group(2, &images, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
