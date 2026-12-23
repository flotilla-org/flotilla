//! One shared reciprocal-depth field per rendered lens, before optical effects.
use super::*;
use crate::gpu::{self, Slot, Stage};

const FORMAT: TextureFormat = TextureFormat::Rg16Float;

pub(super) struct Projector {
    layout: BindGroupLayout,
    pipelines: [RenderPipeline; 2],
}

pub(super) struct Field {
    depth: BindGroup,
    pub image: TextureView,
}

impl Projector {
    pub fn new(d: &Device) -> Self {
        let (source, slot) = match AA {
            1 => (
                include_str!("../axial-1.wgsl"),
                Slot::Texel(TextureSampleType::Depth),
            ),
            4 => (
                include_str!("../axial-4.wgsl"),
                Slot::Samples(TextureSampleType::Depth),
            ),
            _ => unreachable!("unsupported world sample count"),
        };
        let layout = gpu::layout(d, "Axial depth", ShaderStages::FRAGMENT, &[(0, slot)]);
        let lens = LayerLayouts::new(d);
        let module = gpu::module(d, "Axial depth", source);
        let pipelines = ["forwardZ", "reverseZ"].map(|entry| {
            gpu::draw(
                d,
                &module,
                "cover",
                Some(entry),
                Stage::CoverTo(FORMAT),
                None,
                &[Some(&lens.frame), Some(&layout)],
            )
        });
        Self { layout, pipelines }
    }

    pub fn field(&self, d: &Device, depth: &TextureView, w: u32, h: u32) -> Field {
        Field {
            depth: gpu::group(d, &self.layout, &[(0, gpu::view(depth))]),
            image: target_view(
                d,
                w,
                h,
                FORMAT,
                1,
                TextureUsages::TEXTURE_BINDING
                    | if cfg!(test) {
                        TextureUsages::COPY_SRC
                    } else {
                        TextureUsages::empty()
                    },
            ),
        }
    }

    pub fn resolve(&self, field: &Field, lens: &Lens<'_>, encoder: &mut LayerEncoder<'_>) {
        let mut pass = encoder.draw("Axial depth", &field.image, Some(Color::TRANSPARENT));
        pass.set_pipeline(&self.pipelines[usize::from(lens.reversed)]);
        pass.set_bind_group(0, lens.frame, &[]);
        pass.set_bind_group(1, &field.depth, &[]);
        pass.draw(0..3, 0..1);
    }
}
