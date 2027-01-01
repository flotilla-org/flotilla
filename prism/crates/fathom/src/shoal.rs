//! Many thousands of fish on the GPU. A grid carries the local velocity and
//! density, so cost grows with the fish and not with their neighbours.
use crate::{
    gpu::{self, Slot, Stage},
    Shared,
};
use glam::Vec3;
use prism_world::{Layer, LayerEncoder, LayerLayouts, Lens, Mesh};
use std::f32::consts::PI;
use wgpu::*;

const SIDE: u32 = 64;
const LEVELS: usize = 3;
pub const STEP: f32 = 1. / 60.;
/// Every n-th fish casts into the sun map, drawn larger to match.
const CASTERS: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Swim {
    step: [f32; 4],
    centre: [f32; 4],
    shape: [f32; 4],
    threats: [[f32; 4]; 4],
    darts: [[f32; 4]; 4],
    lens: [f32; 4],
    grid: [f32; 4],
}

/// Something the school flees from.
#[derive(Clone, Copy, Debug, Default)]
pub struct Threat {
    pub at: Vec3,
    pub velocity: Vec3,
    pub reach: f32,
}

/// A single simulation step's avoidance sources, in priority order.
/// The diver has a separate slot. A full list never displaces an earlier input.
#[derive(Default)]
pub struct Threats {
    items: [Threat; 4],
    len: usize,
}

impl Threats {
    /// Position and reach in metres, velocity in metres per second.
    pub fn push(&mut self, t: Threat) -> bool {
        if !t.at.is_finite() || !t.velocity.is_finite() || !t.reach.is_finite() || t.reach <= 0. {
            return false;
        }
        let Some(slot) = self.items.get_mut(self.len) else {
            return false;
        };
        *slot = t;
        self.len += 1;
        true
    }

    pub(crate) fn active(&self) -> &[Threat] {
        &self.items[..self.len]
    }
}

/// A hollow mill around a vertical axis.
#[derive(Clone, Copy, Debug)]
pub struct Mill {
    pub centre: Vec3,
    pub half: Vec3,
    pub hollow: f32,
}

struct Level {
    vertices: Buffer,
    indices: Buffer,
    count: u32,
    group: BindGroup,
}

pub(crate) struct Tick<'a> {
    pub seconds: f32,
    pub interval: f32,
    pub mill: Mill,
    pub threats: &'a [Threat],
    pub diver: Option<Threat>,
}

pub struct Shoal {
    pub visible: bool,
    count: u32,
    shared: Shared,
    swim: Buffer,
    fish: Buffer,
    draws: Buffer,
    #[cfg(feature = "school-audit")]
    selection: Buffer,
    blank: Buffer,
    state: BindGroup,
    clear: ComputePipeline,
    deposit: ComputePipeline,
    advance: ComputePipeline,
    choose: ComputePipeline,
    offsets: ComputePipeline,
    scatter: ComputePipeline,
    spawn: ComputePipeline,
    view: gpu::WorldPass,
    shadow: RenderPipeline,
    levels: Vec<Level>,
    casters: BindGroup,
}

impl Shoal {
    /// `bodies` are unit-length meshes along +Z, finest first.
    pub fn new(
        d: &Device,
        q: &Queue,
        shared: &Shared,
        count: u32,
        mill: Mill,
        bodies: [&Mesh; LEVELS],
    ) -> Self {
        let module = gpu::module(d, "Fathom shoal", include_str!("shaders/shoal.wgsl"));
        let lens = LayerLayouts::new(d);
        let state_layout = gpu::layout(
            d,
            "Shoal state",
            ShaderStages::COMPUTE,
            &[
                (0, Slot::Uniform),
                (1, Slot::Write),
                (2, Slot::Write),
                (3, Slot::Write),
                (4, Slot::Write),
            ],
        );
        let draw_layout = gpu::layout(
            d,
            "Shoal draw",
            ShaderStages::VERTEX,
            &[(5, Slot::Read), (6, Slot::Read), (7, Slot::Uniform)],
        );
        let storage = BufferUsages::STORAGE;
        let swim = gpu::buffer(
            d,
            "Shoal swim",
            size_of::<Swim>() as u64,
            BufferUsages::UNIFORM,
        );
        let fish = gpu::buffer(
            d,
            "Shoal",
            u64::from(count) * 32,
            storage | BufferUsages::COPY_SRC,
        );
        let cells = gpu::buffer(d, "Shoal cells", u64::from(SIDE.pow(3)) * 16, storage);
        #[cfg(feature = "school-audit")]
        let storage = storage | BufferUsages::COPY_SRC;
        let draws = gpu::buffer(
            d,
            "Shoal draws",
            20 * LEVELS as u64,
            storage | BufferUsages::INDIRECT,
        );
        let visible = gpu::buffer(
            d,
            "Shoal visible",
            // Visible indices, packed ranks, then one offset per block and LOD.
            4 * (u64::from(count) * (LEVELS as u64 + 1)
                + u64::from(count.div_ceil(64)) * LEVELS as u64),
            storage,
        );
        let state = gpu::group(
            d,
            &state_layout,
            &[
                (0, swim.as_entire_binding()),
                (1, fish.as_entire_binding()),
                (2, cells.as_entire_binding()),
                (3, draws.as_entire_binding()),
                (4, visible.as_entire_binding()),
            ],
        );
        let batch = |data: [f32; 4]| {
            let uniform = gpu::filled(
                d,
                "Shoal batch",
                BufferUsages::UNIFORM,
                bytemuck::cast_slice(&data),
            );
            gpu::group(
                d,
                &draw_layout,
                &[
                    (5, fish.as_entire_binding()),
                    (6, visible.as_entire_binding()),
                    (7, uniform.as_entire_binding()),
                ],
            )
        };
        let mut blank = Vec::new();
        let levels = bodies
            .iter()
            .enumerate()
            .map(|(i, body)| {
                blank.extend([body.geometry.indices.len() as u32, 0, 0, 0, 0]);
                Level {
                    vertices: gpu::filled(
                        d,
                        "Fish",
                        BufferUsages::VERTEX,
                        bytemuck::cast_slice(&body.geometry.vertices),
                    ),
                    indices: gpu::filled(
                        d,
                        "Fish",
                        BufferUsages::INDEX,
                        bytemuck::cast_slice(&body.geometry.indices),
                    ),
                    count: body.geometry.indices.len() as u32,
                    group: batch([(i as u32 * count) as f32, 1., 1., 0.]),
                }
            })
            .collect();
        let local = |name| gpu::compute(d, &module, name, &[None, None, Some(&state_layout)]);
        let shoal = Self {
            visible: true,
            clear: local("clearCells"),
            deposit: local("deposit"),
            advance: local("advance"),
            spawn: local("spawn"),
            offsets: local("offsets"),
            scatter: local("scatterFish"),
            choose: gpu::compute(
                d,
                &module,
                "choose",
                &[Some(&lens.frame), Some(&shared.layout), Some(&state_layout)],
            ),
            view: gpu::WorldPass::new(
                d,
                &module,
                "fishView",
                "silver",
                Some(gpu::VERTICES),
                &[Some(&lens.lit), Some(&shared.layout), Some(&draw_layout)],
                shared.depth,
            ),
            shadow: gpu::draw(
                d,
                &module,
                "fishShadow",
                None,
                Stage::Sun(gpu::SUN_BIAS),
                Some(gpu::VERTICES),
                &[Some(&lens.frame), Some(&shared.layout), Some(&draw_layout)],
            ),
            casters: batch([0., 1.35, CASTERS as f32, 0.]),
            blank: gpu::filled(
                d,
                "Shoal blank",
                BufferUsages::COPY_SRC,
                bytemuck::cast_slice(&blank),
            ),
            shared: shared.clone(),
            count,
            swim,
            fish,
            draws,
            #[cfg(feature = "school-audit")]
            selection: visible,
            state,
            levels,
        };
        shoal.reset(d, q, mill);
        shoal
    }

    /// Scatter the school again. The same seed gives the same school.
    pub fn reset(&self, d: &Device, q: &Queue, mill: Mill) {
        self.write(
            q,
            &Tick {
                seconds: 0.,
                interval: STEP,
                mill,
                threats: &[],
                diver: None,
            },
        );
        let mut e = d.create_command_encoder(&Default::default());
        {
            let mut pass = e.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.spawn);
            pass.set_bind_group(2, &self.state, &[]);
            pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
        }
        q.submit([e.finish()]);
    }

    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// GPU state, for readback in tests.
    pub fn buffer(&self) -> &Buffer {
        &self.fish
    }

    /// Indirect commands and the selection workspace, for offscreen readback only.
    #[cfg(feature = "school-audit")]
    pub fn audit_buffers(&self) -> (&Buffer, &Buffer) {
        (&self.draws, &self.selection)
    }

    fn write(&self, q: &Queue, tick: &Tick<'_>) {
        let Tick {
            seconds,
            interval,
            mill,
            threats,
            diver,
        } = *tick;
        let mut swim = Swim {
            step: [seconds, interval, self.count as f32, mill.hollow],
            centre: mill.centre.extend(1.).to_array(),
            lens: diver.map_or([0.; 4], |t| t.at.extend(t.reach).to_array()),
            ..Default::default()
        };
        // Rest density follows from the volume, so any school fills its mill.
        let h = mill.half;
        let volume = PI * (4. / 3. * h.x * h.y * h.z - 1.6 * mill.hollow.powi(2) * h.y);
        swim.shape = h
            .extend(self.count as f32 / volume * 0.55f32.powi(3) * 1.15)
            .to_array();
        for (i, t) in threats.iter().take(4).enumerate() {
            swim.threats[i] = t.at.extend(t.reach).to_array();
            swim.darts[i] = t.velocity.extend(0.).to_array();
        }
        let mut dice = crate::ocean::Dice((seconds / STEP).round() as u32 * 97 + 5);
        let (sin, cos) = (std::f32::consts::TAU * dice.roll()).sin_cos();
        swim.grid = [dice.roll(), dice.roll(), cos, sin];
        q.write_buffer(&self.swim, 0, bytemuck::bytes_of(&swim));
    }

    /// One fixed step in its own submission. Call in order, once per tick.
    pub fn step(
        &self,
        d: &Device,
        q: &Queue,
        seconds: f32,
        mill: Mill,
        threats: &[Threat],
        diver: Option<Threat>,
    ) {
        self.tick(
            d,
            q,
            Tick {
                seconds,
                interval: STEP,
                mill,
                threats,
                diver,
            },
            None,
        )
    }

    pub(crate) fn tick(
        &self,
        d: &Device,
        q: &Queue,
        tick: Tick<'_>,
        meter: Option<(&mut prism_world::meter::GpuMeter, bool)>,
    ) {
        self.write(q, &tick);
        let mut e = d.create_command_encoder(&Default::default());
        let timestamp_writes = meter.and_then(|(m, first)| {
            if first {
                m.begin(&mut e);
            }
            m.mark().map(|w| ComputePassTimestampWrites {
                query_set: w.query_set,
                beginning_of_pass_write_index: w.beginning_of_pass_write_index,
                end_of_pass_write_index: w.end_of_pass_write_index,
            })
        });
        {
            let mut pass = e.begin_compute_pass(&ComputePassDescriptor {
                label: Some("Fathom shoal step"),
                timestamp_writes,
            });
            self.record(&mut pass);
        }
        q.submit([e.finish()]);
    }

    fn record(&self, pass: &mut ComputePass<'_>) {
        pass.set_bind_group(2, &self.state, &[]);
        pass.set_pipeline(&self.clear);
        pass.dispatch_workgroups(SIDE.pow(3) * 4 / 64, 1, 1);
        pass.set_pipeline(&self.deposit);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
        pass.set_pipeline(&self.advance);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
    }
}

impl Layer for Shoal {
    fn compute(&mut self, lens: &Lens<'_>, e: &mut LayerEncoder<'_>) {
        if !self.visible {
            return;
        }
        e.encoder
            .copy_buffer_to_buffer(&self.blank, 0, &self.draws, 0, self.blank.size());
        let mut pass = e.compute("Fathom shoal choose");
        pass.set_pipeline(&self.choose);
        pass.set_bind_group(1, &self.shared.group, &[]);
        pass.set_bind_group(0, lens.frame, &[]);
        pass.set_bind_group(2, &self.state, &[]);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
        // The scan uses a different pipeline layout. Keep the frame-bound
        // classification in its own pass before reading the block counts.
        drop(pass);
        let mut pass = e.compute("Fathom shoal offsets");
        pass.set_pipeline(&self.offsets);
        pass.set_bind_group(2, &self.state, &[]);
        pass.dispatch_workgroups(LEVELS as u32, 1, 1);
        pass.set_pipeline(&self.scatter);
        pass.set_bind_group(2, &self.state, &[]);
        pass.dispatch_workgroups(self.count.div_ceil(64), 1, 1);
    }

    fn shadow(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        if !self.visible {
            return;
        }
        let body = &self.levels[LEVELS - 1];
        pass.set_pipeline(&self.shadow);
        pass.set_bind_group(1, &self.shared.group, &[]);
        pass.set_bind_group(0, lens.frame, &[]);
        pass.set_bind_group(2, &self.casters, &[]);
        pass.set_vertex_buffer(0, body.vertices.slice(..));
        pass.set_index_buffer(body.indices.slice(..), IndexFormat::Uint32);
        pass.draw_indexed(0..body.count, 0, 0..self.count / CASTERS);
    }

    fn world(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        if !self.visible {
            return;
        }
        pass.set_pipeline(self.view.lens(lens.reversed));
        pass.set_bind_group(0, lens.lit, &[]);
        pass.set_bind_group(1, &self.shared.group, &[]);
        for (i, body) in self.levels.iter().enumerate() {
            pass.set_bind_group(2, &body.group, &[]);
            pass.set_vertex_buffer(0, body.vertices.slice(..));
            pass.set_index_buffer(body.indices.slice(..), IndexFormat::Uint32);
            pass.draw_indexed_indirect(&self.draws, i as u64 * 20);
        }
    }
}
