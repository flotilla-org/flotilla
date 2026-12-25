//! Prism's layer vocabulary plus the mip chains of the sea.
pub(crate) use prism_world::gpu::*;
use prism_world::{DepthPolicy, ViewRole};
use wgpu::*;

/// Only build the lens variants used by this dive. Light maps stay forward.
pub(crate) struct WorldPass([Option<RenderPipeline>; 2]);

impl WorldPass {
    pub fn new(
        d: &Device,
        module: &ShaderModule,
        vs: &str,
        fs: &str,
        vertices: Option<VertexBufferLayout<'_>>,
        groups: &[Option<&BindGroupLayout>],
        depth: DepthPolicy,
    ) -> Self {
        Self([false, true].map(|reverse| {
            [ViewRole::Primary, ViewRole::Observer]
                .iter()
                .any(|role| depth.reversed(*role) == reverse)
                .then(|| {
                    draw_with_lens_depth(
                        d,
                        module,
                        vs,
                        Some(fs),
                        Stage::World,
                        vertices.clone(),
                        groups,
                        Default::default(),
                        reverse,
                    )
                })
        }))
    }

    pub fn lens(&self, reversed: bool) -> &RenderPipeline {
        self.0[usize::from(reversed)]
            .as_ref()
            .expect("Fathom and renderer must use matching lens depth policies")
    }
}

/// Box-filtered mip chains, bound once.
pub(crate) struct Mips {
    pipeline: ComputePipeline,
    layout: BindGroupLayout,
}

pub(crate) struct Chain(Vec<(BindGroup, u32)>);

impl Mips {
    pub fn new(d: &Device) -> Self {
        let layout = layout(
            d,
            "Mips",
            ShaderStages::COMPUTE,
            &[(0, Slot::Image), (1, Slot::Store)],
        );
        let module = module(d, "Mips", include_str!("shaders/mips.wgsl"));
        Self {
            pipeline: compute(d, &module, "halve", &[Some(&layout)]),
            layout,
        }
    }

    pub fn chain(&self, d: &Device, texture: &Texture) -> Chain {
        let mut steps = Vec::new();
        for mip in 1..texture.mip_level_count() {
            for layer in 0..texture.depth_or_array_layers() {
                let [from, to] = [slice(texture, layer, mip - 1), slice(texture, layer, mip)];
                let group = group(d, &self.layout, &[(0, view(&from)), (1, view(&to))]);
                steps.push((group, (texture.width() >> mip).max(1).div_ceil(8)));
            }
        }
        Chain(steps)
    }

    pub fn fill(&self, pass: &mut ComputePass<'_>, chain: &Chain) {
        pass.set_pipeline(&self.pipeline);
        for (group, n) in &chain.0 {
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(*n, *n, 1);
        }
    }
}
