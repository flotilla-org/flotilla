//! Threads, wires, wood and cloth in one layer. Threads are generated from
//! instance and vertex numbers, so a new moment uploads 48 bytes.
use crate::{
    timber::{Corner, Timber},
    Moment,
};
use prism_world::{
    gpu::{self, Slot, Stage},
    Layer, LayerLayouts, Lens,
};
use wgpu::*;

const ENDS: u32 = 1600;
const DENTS: u32 = 801;

/// The loom is measured in centimetres and its threads are thinner than
/// Prism's usual bias.
const CAST: Stage = Stage::Sun(DepthBiasState {
    constant: 0,
    slope_scale: 0.,
    clamp: 0.,
});
const CORNERS: VertexBufferLayout<'static> = VertexBufferLayout {
    array_stride: size_of::<Corner>() as u64,
    ..gpu::VERTICES
};

/// Vertex count and instances of each generated family.
const WARP: (u32, u32) = (26 * 6, ENDS);
const WEFT: (u32, u32) = (240 * 6, 1);
const WIRES: (u32, u32) = (10 * 6, DENTS + ENDS);
const LINT: (u32, u32) = (5 * 6, 5200);
const DUST: (u32, u32) = (6, 5000);

pub struct Works {
    uniform: Buffer,
    pub(crate) layout: BindGroupLayout,
    pub(crate) group: BindGroup,
    solid: [RenderPipeline; 2],
    threads: [[RenderPipeline; 2]; 3],
    cloth: [RenderPipeline; 2],
    fine: bool,
    far: RenderPipeline,
    lint: RenderPipeline,
    dust: RenderPipeline,
    corners: Buffer,
    indices: Buffer,
    count: u32,
}

impl Works {
    pub fn new(d: &Device) -> Self {
        let lens = LayerLayouts::new(d);
        let uniform = gpu::buffer(d, "Loom", size_of::<Moment>() as u64, BufferUsages::UNIFORM);
        let layout = gpu::layout(
            d,
            "Loom",
            ShaderStages::VERTEX_FRAGMENT,
            &[(0, Slot::Uniform)],
        );
        let group = gpu::group(d, &layout, &[(0, uniform.as_entire_binding())]);
        let module = gpu::module(d, "Loom works", include_str!("shaders/works.wgsl"));
        let draw = |vs: &str, fs, stage, vertices| {
            // The sun map can't be read while it is being drawn.
            let first = if stage == CAST {
                &lens.frame
            } else {
                &lens.lit
            };
            let groups = [Some(first), Some(&layout)];
            gpu::draw(d, &module, vs, fs, stage, vertices, &groups)
        };
        let pair = |name: &str, fs, vertices: Option<VertexBufferLayout<'static>>| {
            [
                draw(name, Some(fs), Stage::World, vertices.clone()),
                draw(&format!("{name}_cast"), None, CAST, vertices),
            ]
        };
        let timber = Timber::build();
        Self {
            solid: pair("solid", "solid_shade", Some(CORNERS)),
            threads: ["warp", "weft", "wire"].map(|name| pair(name, "strand", None)),
            cloth: pair("cloth", "cloth_shade", None),
            fine: true,
            far: draw("far", Some("far_shade"), Stage::World, None),
            lint: draw("lint", Some("lint_shade"), Stage::Glaze, None),
            dust: draw("mote", Some("mote_shade"), Stage::Glaze, None),
            corners: gpu::filled(
                d,
                "Loom timber",
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&timber.corners),
            ),
            indices: gpu::filled(
                d,
                "Loom timber",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&timber.indices),
            ),
            count: timber.indices.len() as u32,
            uniform,
            layout,
            group,
        }
    }

    pub fn update(&mut self, q: &Queue, moment: &Moment) {
        self.fine = moment.fine > 0.;
        q.write_buffer(&self.uniform, 0, bytemuck::bytes_of(moment));
    }

    fn opaque(&self, pass: &mut RenderPass<'_>, cast: usize) {
        pass.set_bind_group(1, &self.group, &[]);
        pass.set_pipeline(&self.solid[cast]);
        pass.set_vertex_buffer(0, self.corners.slice(..));
        pass.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..self.count, 0, 0..1);
        pass.set_pipeline(&self.cloth[cast]);
        pass.draw(0..6, 0..1);
        // Threads are thinner than a texel once the sun map spans the loom.
        if cast == 1 && !self.fine {
            return;
        }
        for (pipeline, (vertices, instances)) in self.threads.iter().zip([WARP, WEFT, WIRES]) {
            pass.set_pipeline(&pipeline[cast]);
            pass.draw(0..vertices, 0..instances);
        }
    }
}

impl Layer for Works {
    fn shadow(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        pass.set_bind_group(0, lens.frame, &[]);
        self.opaque(pass, 1);
    }

    fn world(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        assert!(!lens.reversed, "the loom's pipelines use forward depth");
        pass.set_bind_group(0, lens.lit, &[]);
        self.opaque(pass, 0);
        pass.set_pipeline(&self.far);
        pass.draw(0..3, 0..1);
        for (pipeline, (vertices, instances)) in [(&self.lint, LINT), (&self.dust, DUST)] {
            pass.set_pipeline(pipeline);
            pass.draw(0..vertices, 0..instances);
        }
    }
}
