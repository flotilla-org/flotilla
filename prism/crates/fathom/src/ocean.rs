//! A two-sided sea. One wave field shapes the surface from above and below,
//! refracts the evening through Snell's window, and focuses the sunlight
//! that every other layer in the crate samples.
use crate::gpu::{self, GridIndices, SecondCorner, Slot, Stage};
use crate::ocean_grid::{RINGS, SPOKES};
use glam::{Vec2, Vec3};
use prism_world::{DepthPolicy, Layer, LayerEncoder, LayerLayouts, Lens};
use std::f32::consts::TAU;
use wgpu::*;

pub const LAMPS: usize = 24;
/// Metres before the pattern repeats: swell, then ripples.
pub const TILES: [f32; 2] = [40., 5.];
const FIELD: u32 = 512;
const FRONT: u32 = 1024;
const HEAVENS: u32 = 1536;
/// Wavefront cells across a tile, per focal plane. Depth blurs detail away.
const CELLS: [u32; 3] = [200, 160, 120];
/// Focal planes of the caustic layers. Match causticLight in water.slang.
const DEPTHS: [f32; 3] = [3., 10., 30.];
/// Indices of refraction for red, green and blue, spread for visible fringes.
const PRISM: [f32; 3] = [1.322, 1.333, 1.347];
const WAVES: [usize; 2] = [56, 56];

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Lamp {
    /// Position and softening radius in metres.
    pub at: [f32; 4],
    pub glow: [f32; 4],
}

/// Mirrors Water in shaders/water.slang.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Water {
    pub clock: [f32; 4],
    pub air: [f32; 4],
    pub sunlight: [f32; 4],
    pub ambient: [f32; 4],
    pub focus: [f32; 4],
    pub tiles: [f32; 4],
    pub shoal: [f32; 4],
    pub burst: [f32; 4],
    pub vent: [f32; 4],
    pub spiral: [f32; 4],
    pub deep: [f32; 4],
    pub lamps: [Lamp; LAMPS],
    pub profile: [[f32; 4]; 3],
}

/// Direction towards the sun after refraction at a calm surface.
pub fn refracted(air: Vec3) -> Vec3 {
    let side = Vec2::new(air.x, air.z) / 1.333;
    Vec3::new(side.x, (1. - side.length_squared()).sqrt(), side.y)
}

/// Ocean group and lens settings for the layers in the dive.
#[derive(Clone)]
pub struct Shared {
    pub(crate) depth: DepthPolicy,
    pub(crate) optics: prism_world::HdrSettings,
    pub(crate) layout: BindGroupLayout,
    pub(crate) group: BindGroup,
}

#[derive(Clone, Copy)]
struct Wave {
    k: Vec2,
    amplitude: f32,
    omega: f32,
    phase: f32,
}

pub(crate) struct Dice(pub u32);
impl Dice {
    pub fn roll(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut x = self.0;
        x = (x ^ (x >> 16)).wrapping_mul(0x7feb352d);
        x = (x ^ (x >> 15)).wrapping_mul(0x846ca68b);
        ((x ^ (x >> 16)) >> 8) as f32 / 16777216.
    }
}

/// Wavevectors sit on the reciprocal lattice of a tile, so it wraps exactly.
/// Slope variance is shared evenly over a log-uniform band of wavelengths.
fn spectrum(
    dice: &mut Dice,
    tile: f32,
    count: usize,
    lengths: [f32; 2],
    slope: f32,
    wind: f32,
    spread: f32,
) -> Vec<Wave> {
    let each = slope * (2. / count as f32).sqrt();
    (0..count)
        .map(|i| {
            let u = (i as f32 + dice.roll()) / count as f32;
            let length = lengths[0] * (lengths[1] / lengths[0]).powf(u);
            let turn = (dice.roll() + dice.roll() + dice.roll() - 1.5) * spread;
            let cycles = (Vec2::from_angle(wind + turn) * tile / length).round();
            let cycles = if cycles == Vec2::ZERO {
                Vec2::X
            } else {
                cycles
            };
            let k = cycles * TAU / tile;
            Wave {
                k,
                amplitude: each / k.length(),
                omega: (9.81 * k.length() + 7.4e-5 * k.length().powi(3)).sqrt(),
                phase: TAU * dice.roll(),
            }
        })
        .collect()
}

// Inputs of raise and refractFront that can change after construction.
// The spectrum, focal planes and refractive indices belong to this Ocean.
// Observer lighting and exposure are applied downstream.
#[derive(Clone, Copy, PartialEq)]
struct WaveKey {
    seconds: f32,
    air: [f32; 3],
    tiles: [f32; 2],
}

impl From<&Water> for WaveKey {
    fn from(w: &Water) -> Self {
        Self {
            seconds: w.clock[0],
            air: [w.air[0], w.air[1], w.air[2]],
            tiles: [w.tiles[0], w.tiles[1]],
        }
    }
}

pub struct Ocean {
    pub water: Water,
    waves: Vec<Wave>,
    built: Option<WaveKey>,
    shared: Shared,
    sources: BindGroup,
    uniform: Buffer,
    table: Buffer,
    fields: [(BindGroup, gpu::Chain); 2],
    mips: gpu::Mips,
    raise: ComputePipeline,
    evening: Option<(ComputePipeline, BindGroup, gpu::Chain)>,
    refract: [RenderPipeline; 3],
    planes: Vec<([BindGroup; 3], TextureView, GridIndices)>,
    fronts: gpu::Chain,
    sky: gpu::WorldPass,
    surface: gpu::WorldPass,
    sheet: GridIndices,
}

impl Ocean {
    pub fn new(d: &Device, air: Vec3) -> Self {
        Self::with_depth(d, air, DepthPolicy::Forward)
    }

    pub fn with_depth(d: &Device, air: Vec3, depth: DepthPolicy) -> Self {
        let mut dice = Dice(7);
        let wind = air.x.atan2(air.z) + 1.9;
        let mut waves = spectrum(&mut dice, TILES[0], WAVES[0], [19., 1.5], 0.105, wind, 1.5);
        waves.extend(spectrum(
            &mut dice,
            TILES[1],
            WAVES[1],
            [1.5, 0.11],
            0.10,
            wind,
            2.6,
        ));
        let stages = (ShaderStages::COMPUTE, ShaderStages::VERTEX_FRAGMENT);
        let base = [
            (0, Slot::Uniform),
            (1, Slot::Image),
            (2, Slot::Image),
            (5, Slot::Filter),
        ];
        let all = [
            base[0],
            base[1],
            base[2],
            (3, Slot::Images),
            (4, Slot::Image),
            base[3],
            (6, Slot::Filter),
        ];
        let source_layout = gpu::layout(d, "Sea sources", stages.0 | stages.1, &base);
        let layout = gpu::layout(d, "Water", stages.0 | stages.1, &all);
        let store = TextureUsages::STORAGE_BINDING;
        let field = |label| gpu::image(d, label, [FIELD; 2], 1, 10, store);
        let [swell, ripple] = [field("Swell"), field("Ripple")];
        let caustics = gpu::image(
            d,
            "Caustics",
            [FRONT; 2],
            3,
            8,
            store | TextureUsages::RENDER_ATTACHMENT,
        );
        let heavens = gpu::image(d, "Evening", [HEAVENS; 2], 1, 9, store);
        let filter = |mode| {
            d.create_sampler(&SamplerDescriptor {
                address_mode_u: mode,
                address_mode_v: mode,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                anisotropy_clamp: if mode == AddressMode::Repeat { 8 } else { 1 },
                ..Default::default()
            })
        };
        let [tiled, clamped] = [
            filter(AddressMode::Repeat),
            filter(AddressMode::ClampToEdge),
        ];
        let uniform = gpu::buffer(d, "Water", size_of::<Water>() as u64, BufferUsages::UNIFORM);
        let sampler = |s| BindingResource::Sampler(s);
        let entries = [
            (0, uniform.as_entire_binding()),
            (1, gpu::view(&swell.view)),
            (2, gpu::view(&ripple.view)),
            (5, sampler(&tiled)),
        ];
        let sources = gpu::group(d, &source_layout, &entries);
        let mut entries = entries.to_vec();
        entries.extend([
            (3, gpu::view(&caustics.view)),
            (4, gpu::view(&heavens.view)),
            (6, sampler(&clamped)),
        ]);
        let shared = Shared {
            depth,
            optics: prism_world::HdrSettings::new(d),
            group: gpu::group(d, &layout, &entries),
            layout,
        };
        let module = gpu::module(d, "Fathom ocean", include_str!("shaders/ocean.wgsl"));
        let lens = LayerLayouts::new(d);
        let mips = gpu::Mips::new(d);

        let wave_layout = gpu::layout(
            d,
            "Waves",
            stages.0,
            &[(0, Slot::Read), (1, Slot::Store), (2, Slot::Uniform)],
        );
        let table = gpu::buffer(d, "Waves", (waves.len() * 16) as u64, BufferUsages::STORAGE);
        let mut first = 0;
        let fields = [(&swell, 0), (&ripple, 1)].map(|(image, i)| {
            let range = [TILES[i], first as f32, WAVES[i] as f32, 0.];
            first += WAVES[i];
            let tile = gpu::filled(
                d,
                "Wave tile",
                BufferUsages::UNIFORM,
                bytemuck::cast_slice(&range),
            );
            let top = gpu::slice(&image.texture, 0, 0);
            let group = gpu::group(
                d,
                &wave_layout,
                &[
                    (0, table.as_entire_binding()),
                    (1, gpu::view(&top)),
                    (2, tile.as_entire_binding()),
                ],
            );
            (group, mips.chain(d, &image.texture))
        });
        let raise = gpu::compute(d, &module, "raise", &[None, None, Some(&wave_layout)]);

        let sheet_layout = gpu::layout(d, "Evening", stages.0, &[(3, Slot::Store)]);
        let top = gpu::slice(&heavens.texture, 0, 0);
        let evening = Some((
            gpu::compute(
                d,
                &module,
                "evening",
                &[None, Some(&source_layout), Some(&sheet_layout)],
            ),
            gpu::group(d, &sheet_layout, &[(3, gpu::view(&top))]),
            mips.chain(d, &heavens.texture),
        ));

        let plane_layout = gpu::layout(d, "Focal plane", stages.1, &[(4, Slot::Uniform)]);
        let refract = [ColorWrites::RED, ColorWrites::GREEN, ColorWrites::BLUE].map(|mask| {
            gpu::draw(
                d,
                &module,
                "refractFront",
                Some("focusFront"),
                Stage::Add(mask),
                None,
                &[None, Some(&source_layout), Some(&plane_layout)],
            )
        });
        let planes = (0..3)
            .map(|i| {
                let groups = PRISM.map(|index| {
                    let data = [DEPTHS[i], index, CELLS[i] as f32, FRONT as f32];
                    let uniform = gpu::filled(
                        d,
                        "Focal plane",
                        BufferUsages::UNIFORM,
                        bytemuck::cast_slice(&data),
                    );
                    gpu::group(d, &plane_layout, &[(4, uniform.as_entire_binding())])
                });
                (
                    groups,
                    gpu::slice(&caustics.texture, i as u32, 0),
                    GridIndices::new(d, CELLS[i], CELLS[i], SecondCorner::TopRight),
                )
            })
            .collect();
        let world = |vs, fs| {
            gpu::WorldPass::new(
                d,
                &module,
                vs,
                fs,
                None,
                &[Some(&lens.frame), Some(&shared.layout)],
                depth,
            )
        };
        Self {
            water: Water {
                air: air.extend(1.).to_array(),
                tiles: [TILES[0], TILES[1], 1., 0.],
                ..Default::default()
            },
            fronts: mips.chain(d, &caustics.texture),
            sky: world("skyScreen", "openSky"),
            surface: world("sea", "meniscus"),
            sheet: GridIndices::new(d, SPOKES, RINGS, SecondCorner::TopRight),
            waves,
            built: None,
            sources,
            uniform,
            table,
            fields,
            mips,
            raise,
            evening,
            refract,
            planes,
            shared,
        }
    }

    pub fn shared(&self) -> &Shared {
        &self.shared
    }

    /// The same sum the GPU evaluates, for anything that floats.
    pub fn height(&self, q: Vec2, seconds: f64) -> f32 {
        self.waves
            .iter()
            .map(|w| w.amplitude * (w.k.dot(q) - w.at(seconds)).cos())
            .sum()
    }
}

impl Wave {
    // Reduce in f64. A long take would otherwise lose the ripples' phase.
    fn at(self, seconds: f64) -> f32 {
        ((self.omega as f64 * seconds + self.phase as f64) % std::f64::consts::TAU) as f32
    }
}

impl Ocean {
    fn build_waves(&mut self, q: &Queue, e: &mut LayerEncoder<'_>) {
        let seconds = self.water.clock[0] as f64;
        let table: Vec<[f32; 4]> = self
            .waves
            .iter()
            .map(|w| [w.k.x, w.k.y, w.amplitude, w.at(seconds)])
            .collect();
        q.write_buffer(&self.table, 0, bytemuck::cast_slice(&table));
        {
            let mut pass = e.compute("Fathom waves");
            if let Some((bake, sheet, chain)) = self.evening.take() {
                pass.set_pipeline(&bake);
                pass.set_bind_group(1, &self.sources, &[]);
                pass.set_bind_group(2, &sheet, &[]);
                pass.dispatch_workgroups(HEAVENS / 8, HEAVENS / 8, 1);
                self.mips.fill(&mut pass, &chain);
            }
            for (group, chain) in &self.fields {
                pass.set_pipeline(&self.raise);
                pass.set_bind_group(2, group, &[]);
                pass.dispatch_workgroups(FIELD / 8, FIELD / 8, 1);
                self.mips.fill(&mut pass, chain);
            }
        }
        for (groups, target, indices) in &self.planes {
            let mut pass = e.draw("Fathom caustics", target, Some(Color::BLACK));
            pass.set_bind_group(1, &self.sources, &[]);
            let range = indices.bind(&mut pass);
            for (pipeline, group) in self.refract.iter().zip(groups) {
                pass.set_pipeline(pipeline);
                pass.set_bind_group(2, group, &[]);
                pass.draw_indexed(range.clone(), 0, 0..1);
            }
        }
        let mut pass = e.compute("Fathom caustic mips");
        self.mips.fill(&mut pass, &self.fronts);
    }
}

impl Layer for Ocean {
    fn compute(&mut self, lens: &Lens<'_>, e: &mut LayerEncoder<'_>) {
        self.water.profile = lens.medium.rows();
        lens.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&self.water));
        self.shared.optics.update(
            lens.queue,
            self.water.clock[2],
            self.water.focus[3],
            self.water.ambient[3],
        );
        // The first lit observer may arrive after a deep, dark lens. Keep
        // the one-time sky bake on the first draw as in the solo film.
        // A new snapshot may still be a paused shot. Re-rasterizing the
        // same light fronts can perturb half-float accumulation on Metal.
        let key = WaveKey::from(&self.water);
        if self.built != Some(key) && (self.water.clock[3] > 0.001 || self.evening.is_some()) {
            self.build_waves(lens.queue, e);
            self.built = Some(key);
        }
    }

    fn world(&self, lens: &Lens<'_>, pass: &mut RenderPass<'_>) {
        if self.water.clock[3] <= 0.001 {
            return;
        }
        pass.set_bind_group(0, lens.frame, &[]);
        pass.set_bind_group(1, &self.shared.group, &[]);
        if lens.camera.eye.y > -1.2 {
            pass.set_pipeline(self.sky.lens(lens.reversed));
            pass.draw(0..3, 0..1);
        }
        pass.set_pipeline(self.surface.lens(lens.reversed));
        self.sheet.draw(pass, 0..1);
    }
}

#[test]
fn waves_repeat_across_a_tile_and_stay_gentle() {
    let mut dice = Dice(3);
    let waves = spectrum(&mut dice, 40., 56, [19., 1.5], 0.1, 0.4, 1.2);
    let height = |q: Vec2| -> f32 {
        waves
            .iter()
            .map(|w| w.amplitude * (w.k.dot(q) - w.phase).cos())
            .sum()
    };
    for i in 0..20 {
        let q = Vec2::new(i as f32 * 1.7, 9. - i as f32);
        assert!((height(q) - height(q + Vec2::new(40., -80.))).abs() < 1e-3);
        assert!(height(q).abs() < 1.2);
    }
}

#[test]
fn a_low_sun_steepens_under_water() {
    let air = Vec3::new(0.2, 0.3, 0.9).normalize();
    let below = refracted(air);
    assert!((below.length() - 1.).abs() < 1e-5);
    assert!(below.y > 0.65 && below.y > air.y);
}
