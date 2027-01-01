//! Glassy and luminous life over the resolved water. Every shape is grown
//! in its vertex shader from an index and a few words of state.
use crate::{
    gpu::{self, Slot, Stage},
    Shared,
};
use glam::Vec3;
use prism_world::{Layer, LayerEncoder, LayerLayouts, Lens, Resolve};
use wgpu::*;

const SNOW: u32 = 60_000;
const BUBBLES: u32 = 3_100;
const STARS: u32 = 42_000;
const STRANDS: u32 = 22;

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Medusa {
    /// Position and bell radius in metres.
    pub at: [f32; 4],
    /// Unit swimming axis and pulse phase.
    pub lean: [f32; 4],
    pub tint: [f32; 4],
}

/// Centre line of a colony, sampled at an even spacing.
#[derive(Clone, Debug)]
pub struct Thread {
    pub points: Vec<Vec3>,
    pub spacing: f32,
    /// Metres from the free end to the start of the coil.
    pub coil: f32,
}

impl Thread {
    pub fn length(&self) -> f32 {
        (self.points.len() - 1) as f32 * self.spacing
    }

    pub fn at(&self, s: f32) -> Vec3 {
        let i = (s / self.spacing).clamp(0., self.points.len() as f32 - 1.001);
        self.points[i as usize].lerp(self.points[i as usize + 1], i.fract())
    }
}

/// What the current depth calls for. Skipped kinds cost nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cast {
    pub snow: bool,
    pub bubbles: bool,
    pub medusae: bool,
    pub colony: bool,
}

struct Kind {
    pipeline: RenderPipeline,
    vertices: u32,
    instances: u32,
    wanted: fn(Cast) -> bool,
}

pub struct Living {
    pub cast: Cast,
    shared: Shared,
    layout: BindGroupLayout,
    medusae: Buffer,
    thread: Buffer,
    colony: Buffer,
    carry: RenderPipeline,
    kinds: Vec<Kind>,
}

impl Living {
    pub fn new(d: &Device, shared: &Shared, medusae: &[Medusa], thread: &Thread) -> Self {
        let module = gpu::module(d, "Fathom life", include_str!("shaders/living.wgsl"));
        let lens = LayerLayouts::new(d);
        let layout = gpu::layout(
            d,
            "Life",
            ShaderStages::VERTEX_FRAGMENT,
            &[
                (0, Slot::Image),
                (1, Slot::Read),
                (2, Slot::Read),
                (3, Slot::Uniform),
            ],
        );
        let groups = [Some(&lens.lit), Some(&shared.layout), Some(&layout)];
        let length = thread.length();
        let bells = medusae.len() as u32;
        // Far to near in the story. All blending is close to additive, so
        // order within a kind doesn't matter.
        let kinds = [
            ("star", "mote", 6, STARS, (|c| c.colony) as fn(Cast) -> bool),
            ("lure", "filament", 26 * 6, (length / 0.085) as u32, |c| {
                c.colony
            }),
            ("stem", "filament", (length / 0.05) as u32 * 6, 1, |c| {
                c.colony
            }),
            ("zooid", "clone", 6, (length / 0.036) as u32, |c| c.colony),
            ("strand", "filament", 30 * 6, bells * STRANDS, |c| c.medusae),
            ("bell", "veil", 72 * 22 * 6, bells, |c| c.medusae),
            ("snow", "mote", 6, SNOW, |c| c.snow),
            ("bubble", "pearl", 6, BUBBLES, |c| c.bubbles),
        ]
        .into_iter()
        .map(|(vs, fs, vertices, instances, wanted)| Kind {
            pipeline: gpu::draw(d, &module, vs, Some(fs), Stage::Over, None, &groups),
            vertices,
            instances,
            wanted,
        })
        .collect();
        let points: Vec<[f32; 4]> = thread
            .points
            .iter()
            .enumerate()
            .map(|(i, p)| p.extend(i as f32 * thread.spacing).to_array())
            .collect();
        let colony = [points.len() as f32, thread.spacing, length, thread.coil];
        Self {
            cast: Cast::default(),
            carry: gpu::draw(
                d,
                &module,
                "cover",
                Some("carry"),
                Stage::Cover,
                None,
                &groups,
            ),
            medusae: gpu::filled(
                d,
                "Medusae",
                BufferUsages::STORAGE,
                bytemuck::cast_slice(medusae),
            ),
            thread: gpu::filled(
                d,
                "Thread",
                BufferUsages::STORAGE,
                bytemuck::cast_slice(&points),
            ),
            colony: gpu::filled(
                d,
                "Colony",
                BufferUsages::UNIFORM,
                bytemuck::cast_slice(&colony),
            ),
            shared: shared.clone(),
            layout,
            kinds,
        }
    }
}

impl Layer for Living {
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        let c = self.cast;
        (c.snow || c.bubbles || c.medusae || c.colony).then_some(self)
    }
}

impl Resolve for Living {
    fn resolve(
        &mut self,
        lens: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        let state = gpu::group(
            lens.device,
            &self.layout,
            &[
                (0, gpu::view(source)),
                (1, self.medusae.as_entire_binding()),
                (2, self.thread.as_entire_binding()),
                (3, self.colony.as_entire_binding()),
            ],
        );
        let mut pass = e.draw("Fathom life", target, Some(Color::TRANSPARENT));
        pass.set_bind_group(0, lens.lit, &[]);
        pass.set_bind_group(1, &self.shared.group, &[]);
        pass.set_bind_group(2, &state, &[]);
        pass.set_pipeline(&self.carry);
        pass.draw(0..3, 0..1);
        for kind in self.kinds.iter().filter(|k| (k.wanted)(self.cast)) {
            pass.set_pipeline(&kind.pipeline);
            pass.draw(0..kind.vertices, 0..kind.instances);
        }
    }
}
