//! Participating water between the lens and every surface, resolved from the
//! inverse depth that submerged materials leave in alpha.
use crate::{
    gpu::{self, Slot, Stage},
    Shared,
};
use prism_world::{Layer, LayerEncoder, LayerLayouts, Lens, Resolve};
use wgpu::*;

struct Targets {
    size: [u32; 2],
    raw: gpu::Image,
    calm: gpu::Image,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SampleLighting {
    #[default]
    Neighbours,
    HardwareDepth,
    InverseW,
}

impl std::str::FromStr for SampleLighting {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "0" => Ok(Self::Neighbours),
            "1" => Ok(Self::HardwareDepth),
            "alpha" => Ok(Self::InverseW),
            _ => Err("samples must be 0, 1 or alpha"),
        }
    }
}

pub struct Medium {
    shared: Shared,
    layout: BindGroupLayout,
    gather: RenderPipeline,
    paired: Option<RenderPipeline>,
    use_paired: bool,
    smooth: RenderPipeline,
    immerse: RenderPipeline,
    mode: SampleLighting,
    hardware: Option<(BindGroupLayout, RenderPipeline)>,
    inverse_w: Option<(BindGroupLayout, RenderPipeline)>,
    blank: TextureView,
    targets: Option<Targets>,
}

impl Medium {
    pub fn new(d: &Device, shared: &Shared) -> Self {
        let module = gpu::module(d, "Fathom medium", include_str!("shaders/medium.wgsl"));
        let lens = LayerLayouts::new(d);
        let layout = gpu::layout(
            d,
            "Medium images",
            ShaderStages::FRAGMENT,
            &[(0, Slot::Image), (1, Slot::Image)],
        );
        let make = |fs| {
            gpu::draw(
                d,
                &module,
                "cover",
                Some(fs),
                Stage::Cover,
                None,
                &[Some(&lens.lit), Some(&shared.layout), Some(&layout)],
            )
        };
        Self {
            mode: SampleLighting::default(),
            hardware: None,
            inverse_w: None,
            gather: make("gather"),
            paired: None,
            use_paired: false,
            smooth: make("settle"),
            immerse: make("immerse"),
            blank: gpu::image(d, "Blank", [1; 2], 1, 1, TextureUsages::empty()).view,
            shared: shared.clone(),
            layout,
            targets: None,
        }
    }

    /// Opt into four bilinear comparisons per volumetric step. Prepare before
    /// playback. Surface shadows and the lighting of MSAA edges are unchanged.
    pub fn set_paired_shadows(&mut self, d: &Device, enable: bool) {
        if enable && self.paired.is_none() {
            let module = gpu::module(d, "Fathom medium", include_str!("shaders/medium.wgsl"));
            let lens = LayerLayouts::new(d);
            self.paired = Some(gpu::draw(
                d,
                &module,
                "cover",
                Some("gatherPaired"),
                Stage::Cover,
                None,
                &[
                    Some(&lens.lit),
                    Some(&self.shared.layout),
                    Some(&self.layout),
                ],
            ));
        }
        self.use_paired = enable;
    }

    pub fn sample_lighting(&self) -> SampleLighting {
        self.mode
    }

    pub fn set_sample_lighting(&mut self, d: &Device, mode: SampleLighting) {
        self.mode = mode;
        let (slot, shader) = match mode {
            SampleLighting::Neighbours => return,
            SampleLighting::HardwareDepth => (
                &mut self.hardware,
                include_str!("shaders/medium_samples.wgsl"),
            ),
            SampleLighting::InverseW => (
                &mut self.inverse_w,
                include_str!("shaders/medium_alpha.wgsl"),
            ),
        };
        slot.get_or_insert_with(|| {
            let bindings = [
                (0, Slot::Image),
                (1, Slot::Image),
                (
                    2,
                    Slot::Samples(TextureSampleType::Float { filterable: false }),
                ),
                (3, Slot::Samples(TextureSampleType::Depth)),
            ];
            let count = if mode == SampleLighting::HardwareDepth {
                4
            } else {
                3
            };
            let layout = gpu::layout(
                d,
                "Medium samples",
                ShaderStages::FRAGMENT,
                &bindings[..count],
            );
            let module = gpu::module(d, "Sample lighting", shader);
            let pipeline = gpu::draw(
                d,
                &module,
                "cover",
                Some("immerse"),
                Stage::Cover,
                None,
                &[
                    Some(&LayerLayouts::new(d).lit),
                    Some(&self.shared.layout),
                    Some(&layout),
                ],
            );
            (layout, pipeline)
        });
    }
}

impl Layer for Medium {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Medium {
    fn sample_inputs(&self) -> prism_world::SampleInputs {
        prism_world::SampleInputs {
            color: self.mode != SampleLighting::Neighbours,
            depth: self.mode == SampleLighting::HardwareDepth,
        }
    }

    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let d = lens.device;
        let size = lens.size.map(|n| n.div_ceil(2));
        if self.targets.as_ref().is_none_or(|t| t.size != size) {
            let make = |label| gpu::image(d, label, size, 1, 1, TextureUsages::RENDER_ATTACHMENT);
            self.targets = Some(Targets {
                size,
                raw: make("Shafts"),
                calm: make("Smooth shafts"),
            });
        }
        let t = self.targets.as_ref().unwrap();
        let sampled = match self.mode {
            SampleLighting::Neighbours => None,
            SampleLighting::HardwareDepth => self.hardware.as_ref(),
            SampleLighting::InverseW => self.inverse_w.as_ref(),
        }
        .zip(lens.samples.color);
        let steps = [
            (
                "Fathom shafts",
                if self.use_paired {
                    self.paired.as_ref().unwrap()
                } else {
                    &self.gather
                },
                source,
                &self.blank,
                &t.raw.view,
                None,
            ),
            (
                "Fathom smooth",
                &self.smooth,
                &t.raw.view,
                &self.blank,
                &t.calm.view,
                None,
            ),
            (
                "Fathom immerse",
                &self.immerse,
                source,
                &t.calm.view,
                target,
                sampled,
            ),
        ];
        for (label, pipeline, a, b, to, samples) in steps {
            let lit = (0, gpu::view(a));
            let shafts = (1, gpu::view(b));
            let (pipeline, images) = if let Some(((layout, pipeline), color)) = samples {
                let radiance = (2, gpu::view(color));
                let images = match lens.samples.depth {
                    Some(depth) => {
                        gpu::group(d, layout, &[lit, shafts, radiance, (3, gpu::view(depth))])
                    }
                    None => gpu::group(d, layout, &[lit, shafts, radiance]),
                };
                (pipeline, images)
            } else {
                (pipeline, gpu::group(d, &self.layout, &[lit, shafts]))
            };
            let mut pass = e.draw(label, to, Some(Color::TRANSPARENT));
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, lens.lit, &[]);
            pass.set_bind_group(1, &self.shared.group, &[]);
            pass.set_bind_group(2, &images, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}
