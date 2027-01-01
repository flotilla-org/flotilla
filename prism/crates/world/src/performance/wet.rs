use super::{Fluid, Ground, Impulse, Mesh, Probe};
use glam::Vec3;

#[derive(Clone, Copy)]
struct Emission {
    profiles: [[f32; 256]; 2],
    area: [f32; 2],
}

// Match the 240 ms contribution window, measured in scene ticks.
const HANDOVER: f32 = 0.24 * 60.;

/// Identity of a continuous stretch of source audio. Older journals
/// identify the load but cannot distinguish cue recalls within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BankSource {
    pub generation: u32,
    pub epoch: Option<u64>,
}

/// Observation after advancing the shared water simulation.
#[derive(Clone, Copy, Debug)]
pub struct SwellFrame {
    pub sources: [BankSource; 2],
    pub positions: [f32; 2],
    pub history_ticks: usize,
}

impl BankSource {
    /// Match the deck's 4x playback limit when continuity is known.
    /// Legacy sources keep the conservative 2x motion heuristic.
    pub fn travel_limit(before: Option<Self>, after: Option<Self>, seconds: f64) -> Option<f64> {
        if before != after {
            return None;
        }
        let speed = if before.and_then(|s| s.epoch).is_some() {
            4.
        } else {
            2.
        };
        Some(speed * seconds)
    }
}

/// Pressure profiles at the two waveform banks, in 20 ms deck bins.
pub struct BankWaves {
    current: Emission,
    sizes: [f32; 2],
    mix: bool,
    handover: Option<(u64, [f32; 2])>,
    sources: Option<[BankSource; 2]>,
    positions: [f32; 2],
    prior: std::collections::VecDeque<Emission>,
    tick: u64,
}

impl BankWaves {
    /// Longest travel from one bank to the far edge of the simulated strip.
    pub fn history_ticks() -> usize {
        use super::{BANK, SPEED};
        let reach = (STANDARD.width / 2) as f32 * STANDARD.step + BANK;
        (reach * 60. / SPEED).ceil() as usize
    }

    pub fn new(decks: [(&[f32; 256], &[[f32; 3]; 256]); 2], sizes: [f32; 2]) -> Self {
        let profiles = std::array::from_fn(|side| {
            let (level, bands) = decks[side];
            let sea = Ground::sea(level, bands);
            std::array::from_fn(|i| sea.swell(0., (i as f32 - 60.) * 0.2))
        });
        Self {
            current: Emission {
                profiles,
                area: sizes.map(|s| s * s),
            },
            sizes,
            mix: false,
            handover: None,
            sources: None,
            positions: [0.; 2],
            prior: Default::default(),
            tick: 0,
        }
    }

    /// Only a display policy switch starts a handover. A fader cut
    /// within Mix still uses the instantaneous area supplied by the stage.
    pub fn with_mix(mut self, mix: bool) -> Self {
        self.mix = mix;
        self
    }

    pub fn with_sources(mut self, sources: Option<[BankSource; 2]>) -> Self {
        self.sources = sources;
        self
    }

    pub fn frame(&self) -> Option<SwellFrame> {
        Some(SwellFrame {
            sources: self.sources?,
            positions: self.positions,
            history_ticks: self.prior.len(),
        })
    }

    pub fn sizes(&self) -> [f32; 2] {
        if self.handover.is_some() {
            self.current.area.map(f32::sqrt)
        } else {
            self.sizes
        }
    }

    fn area(&self, tick: u64) -> [f32; 2] {
        let target = self.sizes.map(|v| v * v);
        let Some((start, from)) = self.handover else {
            return target;
        };
        // Interpolate squared radii to conserve total area.
        let t = ((tick - start) as f32 / HANDOVER).min(1.);
        let blend = t * t * (3. - 2. * t);
        std::array::from_fn(|i| from[i] + (target[i] - from[i]) * blend)
    }

    /// Keep each emission on the scene clock even if a deck stops or seeks.
    pub fn propagate(mut self, seconds: f32, positions: [f32; 2], previous: Option<Self>) -> Self {
        self.tick = (seconds * 60.).round() as u64;
        self.positions = positions;
        let Some(mut old) = previous else { return self };
        let Some(gap) = self.tick.checked_sub(old.tick) else {
            return self;
        };
        let limit = Self::history_ticks();
        if gap > limit as u64 {
            return self;
        }
        self.handover = if self.mix != old.mix {
            Some((self.tick, old.current.area))
        } else {
            old.handover
                .filter(|(start, _)| ((self.tick - start) as f32) < HANDOVER)
        };
        self.current.area = self.area(self.tick);
        self.prior = std::mem::take(&mut old.prior);

        if gap == 0 {
            return self;
        }
        self.prior.truncate(limit - gap as usize);
        self.prior.reserve_exact(limit - self.prior.len());
        self.prior.push_front(old.current);
        if gap > 1 {
            // Hold across relocations. Allow one bin of timing noise
            // only when the source stayed continuous.
            let delta = [0, 1].map(|side| {
                let change = positions[side] - old.positions[side];
                let limit = BankSource::travel_limit(
                    old.sources.map(|s| s[side]),
                    self.sources.map(|s| s[side]),
                    gap as f64 / 60.,
                );
                if limit.is_some_and(|max| change.abs() <= max as f32 + 0.02) {
                    change * 50. / gap as f32
                } else {
                    0.
                }
            });
            for step in 1..gap {
                // Continue only the handover already in progress at the last
                // observation. A new target cannot change past emissions.
                let area = old.area(old.tick + step);
                self.prior.push_front(Emission {
                    area,
                    profiles: std::array::from_fn(|side| {
                        let shift = step as f32 * delta[side];
                        std::array::from_fn(|i| {
                            Self::sample(&old.current.profiles[side], i as f32 + shift, 1.)
                        })
                    }),
                });
            }
        }
        self
    }

    fn sample(lane: &[f32; 256], u: f32, share: f32) -> f32 {
        let u = u.clamp(0., 255.);
        let j = (u as usize).min(254);
        let a = lane[j] * share;
        a + (lane[j + 1] * share - a) * (u - j as f32)
    }

    fn height(&self, x: f32, z: f32) -> f32 {
        use super::{BANK, SPEED};
        let wave = |side: usize, distance: f32| {
            let ticks = distance.abs() * (60. / SPEED);
            let known = self.prior.len();
            // Beyond the recorded front, continue the oldest profile using
            // source distance. With no history this is the original view.
            let lookup = |age: usize, offset: f32| {
                let pair = if age == 0 {
                    &self.current
                } else {
                    &self.prior[age - 1]
                };
                Self::sample(
                    &pair.profiles[side],
                    (z + 12. - offset) * 5.,
                    0.5 * pair.area[side],
                )
            };
            if ticks >= known as f32 {
                return lookup(known, distance.abs() - known as f32 * (SPEED / 60.));
            }
            let age = ticks as usize;
            let a = lookup(age, 0.);
            a + (lookup(age + 1, 0.) - a) * (ticks - age as f32)
        };
        (wave(0, BANK + x) + wave(1, BANK - x)) * (1. - x.abs() * 0.045).max(0.)
    }
}

impl<'a> Ground<'a> {
    pub fn road(wave: &'a [f32; 256]) -> Self {
        Self::spectrum(wave, &[[0.; 3]; 256])
    }
    pub fn spectrum(wave: &'a [f32; 256], bands: &'a [[f32; 3]; 256]) -> Self {
        Self {
            wave,
            bands,
            twin: None,
            single_bank: None,
            travel: 0.,
            banks: None,
            walls: None,
            basin: false,
            sea: false,
            launch: false,
            course: Default::default(),
        }
    }
    pub fn with_twin(mut self, twin: Option<&'a crate::TwinRoad>) -> Self {
        self.twin = twin;
        self
    }

    pub fn with_course(mut self, bend: crate::Bend) -> Self {
        self.course = bend;
        self
    }

    pub fn basin() -> Ground<'static> {
        Ground {
            wave: &[0.; 256],
            twin: None,
            single_bank: None,
            travel: 0.,
            banks: None,
            walls: None,
            basin: true,
            sea: false,
            launch: false,
            course: Default::default(),
            bands: &[[0.; 3]; 256],
        }
    }

    pub fn sea(wave: &'a [f32; 256], bands: &'a [[f32; 3]; 256]) -> Self {
        Self {
            sea: true,
            ..Self::spectrum(wave, bands)
        }
    }

    pub fn with_banks(mut self, banks: &'a BankWaves) -> Self {
        self.sea = true;
        self.banks = Some(banks);
        self
    }

    pub fn launch(wave: &'a [f32; 256], bands: &'a [[f32; 3]; 256]) -> Self {
        Self {
            launch: true,
            ..Self::sea(wave, bands)
        }
    }

    pub fn swell(&self, x: f32, z: f32) -> f32 {
        if let Some(banks) = self.banks {
            return banks.height(x, z);
        }
        let u = ((z + 12.) * 5.).clamp(0., 255.);
        let sample = |offset: f32| {
            let i = (u + offset).clamp(0., 255.);
            let j = (i as usize).min(254);
            self.bands[j][0] + (self.bands[j + 1][0] - self.bands[j][0]) * (i - j as f32)
        };
        let bass =
            (sample(-2.) + 2. * sample(-1.) + 3. * sample(0.) + 2. * sample(1.) + sample(2.)) / 9.;
        // Leave the instrument at its calibrated waterline. Grow the
        // travelling swell beyond the controls, along the outgoing course.
        let t = if self.launch {
            ((z - 1.5) / 5.).clamp(0., 1.)
        } else {
            1.
        };
        t * t
            * (3. - 2. * t)
            * (1.65 * bass / (1. + 2.5 * bass) + 0.045 * self.wave[u as usize])
            * (1. - x.abs() * 0.045).max(0.)
    }

    pub fn height(&self, x: f32, z: f32) -> f32 {
        self.height_with(x, z, || crate::twin::outcrop(x, z + self.travel))
    }

    fn spectral_row(&self, z: f32, bed: &mut Vec<f32>) {
        let rock = crate::twin::outcrops(z + self.travel);
        for (i, value) in rock.iter().enumerate() {
            let x = (i as i32 - crate::twin::HALF as i32) as f32 * crate::twin::DX;
            bed.push(self.height_with(x, z, || *value));
        }
    }

    fn height_with(&self, x: f32, z: f32, rock: impl FnOnce() -> f32) -> f32 {
        if self.sea {
            return -2.;
        }
        if self.basin {
            let radius = x.hypot(z);
            return -0.65 + 0.85 * ((radius - 4.7) / 0.6).clamp(0., 1.);
        }
        let u = ((z + 12.) * 5.).clamp(0., 255.);
        let i = (u as usize).min(254);
        if let Some(twin) = self.twin {
            return twin.height(x, i, u - i as f32, rock);
        }
        let wave = self.wave[i] + (self.wave[i + 1] - self.wave[i]) * (u - i as f32);
        let road = -0.19 + 0.23 * wave;
        let bank = x.abs() - 4.5;
        if bank <= 0. {
            return road;
        }
        // Two folded ridges carry the same envelope as the road.
        let ridge = (1. - (bank - 3.).abs() / 3.).max(0.);
        let outer = (1. - (bank - 6.75).abs() / 2.75).max(0.);
        let base = road + bank * 0.45 + (ridge + outer * 1.35) * (0.7 + 4.8 * wave);
        if let Some(profile) = self.single_bank.filter(|_| bank > 1.125) {
            let blend = ((bank - 1.125) / 0.75).min(1.);
            let cliff = profile.height(x, i, u - i as f32, rock);
            return base + (cliff - base) * blend;
        }
        base
    }
}

// The simulation keeps its fixed 10 cm pitch. Outside it, take one more
// sample at that pitch, then grade the surface out to the far plane.
const OFFSHORE: [f32; 14] = [
    0.1, 0.22, 0.37, 0.56, 0.80, 1.1, 1.5, 2., 2.7, 3.6, 4.8, 6.4, 12., 32.,
];
const PAD: usize = OFFSHORE.len() + 1;
const HORIZON: f32 = 110.;
const OPEN_WATER: f32 = 0.875;

fn axis(count: usize, step: f32, origin: f32) -> Vec<f32> {
    let end = origin + (count - 1) as f32 * step;
    std::iter::once(-HORIZON)
        .chain(OFFSHORE.iter().rev().map(|d| origin - d))
        .chain((0..count).map(|j| origin + j as f32 * step))
        .chain(OFFSHORE.iter().map(|d| end + d))
        .chain(std::iter::once(HORIZON))
        .collect()
}

struct Ocean<'a> {
    xs: &'a [f32],
    zs: &'a [f32],
    // Contact height and aeration, excluding the musical swell.
    wake: &'a [[f32; 2]],
}

fn ocean(mesh: &mut Mesh, pool: &Pool, ground: &Ground, coverage: &[f32]) {
    let Lattice { width, rows, step } = pool.lattice;
    let xs = axis(width, step, -6.);
    let zs = axis(rows, step, -12.);
    let count = xs.len() * zs.len();
    let mut heights = Vec::with_capacity(count);
    let mut wake = Vec::with_capacity(count);
    for (j, &z) in zs.iter().enumerate() {
        let row = j.saturating_sub(PAD).min(rows - 1);
        for (i, &x) in xs.iter().enumerate() {
            let col = i.saturating_sub(PAD).min(width - 1);
            let index = row * width + col;
            let source = pool.baseline.height(xs[PAD + col], col, row, width);
            if i == PAD + col && j == PAD + row {
                heights.push(pool.levels[index]);
                wake.push([pool.levels[index] - source, coverage[index]]);
            } else {
                // Continue the banks at their actual propagation delay.
                // Fade the unsupported fringe to mean sea level over 6 m.
                let outside = ((x - xs[PAD + col]).powi(2) + (z - zs[PAD + row]).powi(2)).sqrt();
                let t = (1. - outside / 6.).max(0.);
                let gain = t * t * (3. - 2. * t);
                let music = if gain > 0. {
                    ground.swell(x, z) * gain
                } else {
                    0.
                };
                let residual = (1. - outside / 0.8).max(0.);
                let lift = (pool.levels[index] - source) * residual;
                heights.push(music + lift);
                wake.push([lift, coverage[index] * residual]);
            }
        }
    }
    grid(
        mesh,
        xs.len(),
        &heights,
        [step, step],
        -12.,
        true,
        Some(Ocean {
            xs: &xs,
            zs: &zs,
            wake: &wake,
        }),
    );
}

fn grid(
    mesh: &mut Mesh,
    width: usize,
    heights: &[f32],
    [dx, dz]: [f32; 2],
    start_z: f32,
    water: bool,
    sea: Option<Ocean>,
) {
    let base = mesh.geometry.vertices.len() as u32;
    let stride = width as u32;
    for (j, row) in heights.chunks_exact(width).enumerate() {
        let z = j as f32 * dz + start_z;
        for (i, &y) in row.iter().enumerate() {
            let x = (i as f32 - (width / 2) as f32) * dx;
            let k = j * width + i;
            let l = i.saturating_sub(1);
            let r = (i + 1).min(width - 1);
            let prev = j.saturating_sub(1);
            let next = (j + 1).min(heights.len() / width - 1);
            let (x, z, span_x, span_z) = if let Some(o) = &sea {
                (o.xs[i], o.zs[j], o.xs[r] - o.xs[l], o.zs[next] - o.zs[prev])
            } else {
                (x, z, 2. * dx, 2. * dz)
            };
            let sx = (row[r] - row[l]) / span_x;
            let sz = (heights[next * width + i] - heights[prev * width + i]) / span_z;
            let normal = Vec3::new(-sx, 1., -sz).normalize();
            if water {
                let foam = if let Some(o) = &sea {
                    let [wake, trace] = o.wake[k];
                    let crest = (wake * 5.4 + (1. - normal.y) * 1.8 - 0.04).clamp(0., 1.);
                    crest + (1. - crest) * trace
                } else {
                    (y * 7. + (1. - normal.y) * 1.3 - 0.12).clamp(0., 1.)
                };
                let color = Vec3::new(0.006, 0.28, 0.34).lerp(Vec3::new(0.74, 1., 0.96), foam);
                mesh.vertex(
                    Vec3::new(x, y, z),
                    normal,
                    color,
                    0., // wake coverage for the road material
                    0.28 * foam,
                    if sea.is_some() { OPEN_WATER } else { 1. },
                );
            } else {
                let color = Vec3::new(0.048, 0.037, 0.10)
                    .lerp(Vec3::new(0.40, 0.22, 0.58), (y * 0.12).clamp(0., 1.));
                mesh.vertex(Vec3::new(x, y, z), normal, color, 0.72, 0., 0.);
            }
            if i > 0 && j > 0 {
                let d = base + k as u32;
                mesh.geometry.indices.extend_from_slice(&[
                    d - stride - 1,
                    d - 1,
                    d,
                    d,
                    d - stride,
                    d - stride - 1,
                ]);
            }
        }
    }
}

const STANDARD: Lattice = Lattice::new(10);
const ROAD: Lattice = Lattice::new(15);

#[derive(Clone, Copy)]
struct Lattice {
    step: f32,
    width: usize,
    rows: usize,
}
impl Lattice {
    const fn new(per_metre: usize) -> Self {
        Self {
            step: 1. / per_metre as f32,
            width: 12 * per_metre + 1,
            rows: 51 * per_metre + 1,
        }
    }
}

enum Background {
    Flat,
    Rows(Vec<f32>),
    Crossed(Vec<f32>),
}

impl Background {
    fn height(&self, x: f32, i: usize, j: usize, width: usize) -> f32 {
        match self {
            Self::Flat => 0.,
            Self::Rows(level) => level[j] * (1. - x.abs() * 0.045),
            Self::Crossed(grid) => grid[j * width + i],
        }
    }
}

/// Sample the very triangles sent to the GPU, including the grid diagonal.
pub struct Pool {
    levels: Vec<f32>,
    baseline: Background,
    lattice: Lattice,
    // Present only for a rendered basin. Empty means no foam.
    basin_coverage: Option<Vec<f32>>,
}
/// Borrowed, solved basin. A subscriber can rebuild the exact water pass
/// without advancing contacts, simulating spray or owning the input clock.
#[derive(Clone, Copy)]
pub struct BasinSurface<'a> {
    levels: &'a [f32],
    coverage: &'a [f32],
}

impl<'a> BasinSurface<'a> {
    pub const WIDTH: usize = STANDARD.width;
    pub const MAX_SAMPLES: usize = STANDARD.width * STANDARD.rows;

    /// Validate a complete row-major snapshot before changing a mesh.
    /// External observers may receive these samples across a process boundary.
    /// Heights must be finite and within ±1,000,000 metres to bound normal
    /// arithmetic. Optional foam is fractional coverage from zero to one.
    pub fn from_samples(levels: &'a [f32], coverage: &'a [f32]) -> Option<Self> {
        let n = levels.len();
        if !(2 * Self::WIDTH..=Self::MAX_SAMPLES).contains(&n)
            || !n.is_multiple_of(Self::WIDTH)
            || !(coverage.is_empty() || coverage.len() == n)
            // Bound slopes before finite differences and squared normal lengths.
            || !levels.iter().all(|h| h.abs() <= 1.0e6)
            || !coverage.iter().all(|v| (0.0..=1.0).contains(v))
        {
            return None;
        }
        Some(Self { levels, coverage })
    }

    pub fn samples(self) -> (&'a [f32], &'a [f32]) {
        (self.levels, self.coverage)
    }

    /// Append the basin floor and its single water pass to a dry scene.
    pub fn append(self, mesh: &mut Mesh) -> Result<(), &'static str> {
        if !mesh.water_indices.is_empty() {
            return Err("scene already contains water");
        }
        super::basin::basin(mesh);
        let start = mesh.geometry.indices.len() as u32;
        STANDARD.append_sheet(mesh, self.levels, self.coverage);
        if self.levels.len() < Self::MAX_SAMPLES {
            extend_flat_row(mesh, Self::WIDTH);
        }
        mesh.water_indices = start..mesh.geometry.indices.len() as u32;
        Ok(())
    }
}

impl Lattice {
    fn append_sheet(self, mesh: &mut Mesh, levels: &[f32], coverage: &[f32]) {
        let base = mesh.geometry.vertices.len();
        grid(mesh, self.width, levels, [self.step; 2], -12., true, None);
        for (vertex, &foam) in mesh.geometry.vertices[base..].iter_mut().zip(coverage) {
            vertex.normal[3] = foam;
        }
    }
}

fn extend_flat_row(mesh: &mut Mesh, width: usize) {
    for v in mesh.geometry.vertices.iter_mut().rev().take(width) {
        v.position[2] = 39.;
    }
}

impl Pool {
    pub fn basin_surface(&self) -> Option<BasinSurface<'_>> {
        Some(BasinSurface {
            levels: &self.levels,
            coverage: self.basin_coverage.as_deref()?,
        })
    }

    pub const FRONT_SPEED: f32 = 4.;
    pub fn height(&self, x: f32, z: f32) -> f32 {
        self.sample(x, z, false)
    }
    /// Remove the moving musical surface at the same three grid vertices
    /// used by the renderer. Only contact waves may release a waiting shot.
    pub fn displacement(&self, x: f32, z: f32) -> f32 {
        self.sample(x, z, true)
    }
    fn sample(&self, x: f32, z: f32, residual: bool) -> f32 {
        let Lattice { width, step, .. } = self.lattice;
        let u = ((x + 6.) / step).clamp(0., (width - 1) as f32);
        let v = ((z + 12.) / step).max(0.);
        let j = v as usize;
        if j >= self.levels.len() / width - 1 {
            return 0.;
        }
        let i = (u as usize).min(width - 2);
        let k = j * width + i;
        let (fx, fz) = (u - i as f32, v - j as f32);
        let h = |n: usize| {
            let mut y = self.levels[n];
            if residual {
                let x = (n % width) as f32 * step - 6.;
                y -= self.baseline.height(x, n % width, n / width, width);
            }
            y
        };
        let common = h(k) * (1. - fx.max(fz)) + h(k + width + 1) * fx.min(fz);
        common + h(k + 1) * (fx - fz).max(0.) + h(k + width) * (fz - fx).max(0.)
    }
}
fn pulse(
    Lattice { width, step, .. }: Lattice,
    water: &mut [f32],
    x: f32,
    z: f32,
    front: f32,
    half: f32,
    amplitude: f32,
) {
    let reach = front + half;
    let left = ((x + 6. - reach) / step) as usize;
    let right = (((x + 6. + reach) / step) as usize).min(width - 1);
    let top = ((z + 12. - reach) / step) as usize;
    let bottom = (((z + 12. + reach) / step) as usize).min(water.len() / width - 1);
    if left > right || top > bottom {
        return;
    }
    // Reuse each column's squared distance across the rows. A tyre
    // wake fits in one block at road pitch. Denser grids use more.
    const BLOCK: usize = 64;
    for left in (left..=right).step_by(BLOCK) {
        let right = right.min(left + BLOCK - 1);
        let mut scratch = [0.; BLOCK];
        let dx2 = &mut scratch[..right + 1 - left];
        for (k, d) in dx2.iter_mut().enumerate() {
            *d = ((left + k) as f32 * step - 6. - x).powi(2);
        }
        for j in top..=bottom {
            let dz2 = (j as f32 * step - 12. - z).powi(2);
            let row = &mut water[j * width + left..=j * width + right];
            for (height, &dx_squared) in row.iter_mut().zip(dx2.iter()) {
                let distance = (dx_squared + dz2).sqrt();
                let q = ((distance - front) / half).clamp(-1., 1.);
                *height += amplitude * 3.5 * q * (1. - q * q).powi(2);
            }
        }
    }
}

// Use the descending branch between the apex and the mean waterline.
// The archived origin already includes course travel. A common bracket for
// all ages keeps the landing tied to the road as the camera passes it.
fn asphalt_hit(ground: &Ground, origin: Vec3, launch: Vec3, flight: f32) -> Option<(Vec3, f32)> {
    let at = |t: f32| origin + launch * t - Vec3::Y * (4.905 * t * t);
    let mut upper = flight;
    let mut lower = flight * 0.5;
    let end = at(upper);
    if end.x.abs() >= 4.5 || ground.height(end.x, end.z) <= 0. {
        return None;
    }
    // A low sheet already below the raised road at its apex has no
    // descending intersection bracket. Do not paint a fictitious hit.
    let apex = at(lower);
    if apex.y <= ground.height(apex.x, apex.z) {
        return None;
    }
    for _ in 0..6 {
        let t = 0.5 * (lower + upper);
        let p = at(t);
        if p.y > ground.height(p.x, p.z) {
            lower = t;
        } else {
            upper = t;
        }
    }
    Some((at(upper), upper))
}

impl Fluid {
    // Only shade local vertices. Roughness stores the accumulated coverage,
    // so repeated overlapping deposits saturate without another grid.
    fn wet_asphalt(&self, bed: &mut [crate::Vertex], width: usize, dx: f32) {
        let rows = bed.len() / width;
        for &[x, z, radius, alpha] in &self.film {
            let column = |u: f32| ((u / dx + (width / 2) as f32) as usize).min(width - 1);
            let row = |v: f32| (((v + 12.) * 5.) as usize).min(rows - 1);
            let first = column(x - radius);
            let end = column(x + radius) + 1;
            for j in row(z - radius)..=row(z + radius) {
                for v in &mut bed[j * width + first..j * width + end] {
                    let [vx, y, vz, _] = v.position;
                    if y <= 0. || vx.abs() >= 4.5 || v.color[3] != 0. {
                        continue;
                    }
                    let distance2 = (vx - x).powi(2) + (vz - z).powi(2);
                    if distance2 >= radius * radius {
                        continue;
                    }
                    let coverage = alpha * (1. - distance2 / (radius * radius)).powi(2);
                    let before = v.normal[3];
                    let after = before - (before - 0.22) * coverage;
                    // From .72 dry to .22 wet, diffuse reflectance halves.
                    for channel in &mut v.color[..3] {
                        *channel *= (after + 0.28) / (before + 0.28);
                    }
                    v.normal[3] = after;
                }
            }
        }
    }

    pub fn solve(&mut self, ground: &Ground, probes: &[Probe], tick: u64) {
        self.foam.clear();
        self.film.clear();
        self.drops.clear();
        self.spray.clear();
        self.landings.clear();
        self.impulses.clear();
        self.strikes.clear();
        for (
            index,
            &Probe {
                sole,
                velocity,
                age,
            },
        ) in probes.iter().enumerate()
        {
            let depth = -sole.y;
            let vertical = velocity.x == 0. && velocity.z == 0.;
            if vertical && ground.walls.is_some_and(|w| !w.contains(sole.x, sole.z)) {
                continue;
            }
            let lifetime = if vertical { 1.6 } else { 0.6 };
            let trace = ground.sea && !vertical && (0.0..1.2).contains(&age);
            if depth <= 0. || (!trace && !(0.0..lifetime).contains(&age)) {
                continue;
            }
            let speed = velocity.length();
            if speed <= 0.001 {
                continue;
            }
            let birth = tick.saturating_sub((age * 60.).round() as u64);
            let road = !ground.sea && !ground.basin;
            let step = velocity.with_y(0.).clamp_length_max(30.) / 60.;
            let power = if vertical {
                // Trigger on entry. A sustained driver rings on absolute ticks
                // so its cadence survives eviction of the first contact.
                let continuing = probes[..index]
                    .iter()
                    .rev()
                    .take_while(|p| p.age - age < 0.02)
                    .any(|p| {
                        p.sole.y < 0.
                            && p.velocity.y < 0.
                            && (p.sole.x - sole.x).powi(2) + (p.sole.z - sole.z).powi(2) < 0.16
                    });
                if velocity.y >= 0. || (continuing && (speed < 10. || !birth.is_multiple_of(24))) {
                    continue;
                }
                let power = (speed / 4.).min(1.4);
                self.strikes.push([sole.x, sole.z, age, power]);
                if age > 1.4 {
                    continue;
                }
                power
            } else {
                let power = (speed * 0.1).min(1.4) * (depth / 0.12).min(1.);
                if age < lifetime {
                    self.impulses.push(Impulse {
                        x: sole.x,
                        z: sole.z,
                        age,
                        power,
                        sweep: road.then_some([step.x, step.z]),
                    });
                }
                if trace {
                    // The archived point has already moved with the course. Fade
                    // the aerated core before it leaves the 72-tick history.
                    self.foam.push([
                        sole.x,
                        sole.z,
                        0.19 + 0.17 * age,
                        power * 0.66 * (1. - age / 1.2).powi(2),
                    ]);
                }
                power
            };

            // Eject a fan on both sides of the tyre. Reconstruct from impact
            // time so seeking and frame rate do not change the trajectory.
            let across = Vec3::Y.cross(velocity).try_normalize();
            if road {
                if let Some(axis) = across {
                    Self::spindrift(
                        &mut self.spray,
                        ground,
                        (sole.with_y(0.), step, axis),
                        age,
                        power,
                        birth,
                    );
                    // Entrained air in the tread and two lateral sheets. Contacts
                    // are already advected by the course. The width spans the
                    // distance between successive samples at 60 Hz.
                    let width = (speed / 60.).clamp(0.25, 0.45);
                    let strength = (power * 0.68) * (1. - age / lifetime).powi(2);
                    self.foam
                        .push([sole.x, sole.z, width + 0.18 * age, strength * 0.72]);
                    for sign in [-1., 1.] {
                        let rim = sole + axis * sign * (0.13 + age * 2.2);
                        self.foam.push([rim.x, rim.z, width + 0.26 * age, strength]);
                    }
                }
            }
            for (side, lift, radius) in [
                (-1.0_f32, 2.7, 0.032),
                (1., 2.3, 0.04),
                (-0.55, 1.65, 0.05),
                (0.6, 1.45, 0.057),
            ] {
                // Vertical strikes (bell or touch) throw spray radially.
                let direction = match across {
                    Some(axis) => axis,
                    None if side.abs() < 0.8 => Vec3::Z,
                    None => Vec3::X,
                };
                // Use emission time, not draw time, to vary each jet without
                // changing the flight of an already airborne particle.
                let angle = (birth % 4096) as f32 * 2.39996 + side * 8. + sole.x * 5.;
                let (spread, loft) = angle.sin_cos();
                let launch = direction * (side * (2.6 + spread * 0.7) * power)
                    + velocity.with_y(0.) * 0.14
                    + Vec3::Y * ((lift + loft * 0.65) * power);
                // Solve the descending crossing of the mean surface. The
                // emitter already includes the moving world's displacement.
                let flight = launch.y / 4.905;
                if road && !vertical && age >= flight * 0.5 {
                    if let Some((hit, time)) = asphalt_hit(ground, sole.with_y(0.), launch, flight)
                    {
                        let elapsed = age - time;
                        if elapsed >= 0. {
                            // Fan out on impact and fade before the source leaves
                            // history. A deposited parcel cannot also excite the pool.
                            let fade = ((lifetime - age) / 0.12).min(1.);
                            let spread = (elapsed / 0.12).min(1.);
                            let area = radius * (4. + 2. * spread);
                            let coverage = (power * radius * 17.).min(1.) * fade;
                            self.film.push([hit.x, hit.z, area, coverage]);
                            continue;
                        }
                    }
                }
                let elapsed = age - flight;
                let surface = if ground.sea {
                    ground.swell(sole.x, sole.z)
                } else {
                    0.
                };
                let origin = Vec3::new(sole.x, surface, sole.z);
                if elapsed >= 0. {
                    if trace {
                        // The spray leaves a widening patch at re-entry, with
                        // residual horizontal motion damped by the water.
                        let hit = origin + launch * (flight + 0.12 * elapsed.min(0.5));
                        let fade = (1. - age / 1.2) * (elapsed * 25.).min(1.);
                        self.foam.push([
                            hit.x,
                            hit.z,
                            radius * 3. + 0.17 * elapsed,
                            (power * fade * (1. - elapsed).max(0.) * 0.82).min(1.),
                        ]);
                    }
                    if age < lifetime && elapsed < 0.4 {
                        let hit = origin + launch * flight;
                        if ground.height(hit.x, hit.z) < 0.
                            && ground.walls.is_none_or(|w| w.contains(hit.x, hit.z))
                        {
                            // Normal momentum relative to a 5 cm drop at 2 m/s.
                            let momentum = (radius * power / 0.05).powi(3) * launch.y * 0.5;
                            let fade = ((lifetime - age) / 0.08).min(1.);
                            self.landings.push([hit.x, hit.z, elapsed, momentum * fade]);
                            if road && across.is_some() {
                                let strength =
                                    (momentum / (1. + momentum)) * fade * (1. - elapsed / 0.4);
                                self.foam.push([
                                    hit.x,
                                    hit.z,
                                    radius * 3. + elapsed * 0.38,
                                    strength,
                                ]);
                            }
                        }
                    }
                    continue;
                }
                if age >= lifetime {
                    continue;
                }
                let p = origin + launch * age - Vec3::Y * (4.905 * age * age);
                if p.y > 0. && p.y > ground.height(p.x, p.z) {
                    // Momentum uses the entire ejected parcel. Only the
                    // dense core stays together in a tyre or hull fan.
                    let core = if (road || ground.sea) && !vertical {
                        0.22
                    } else {
                        1.
                    };
                    self.drops
                        .push([p.x, p.y, p.z, core * radius * power * (1. - age)]);
                }
            }
        }
    }

    // The thin edge of each sheet breaks into small drops. Air drag
    // limits their range. Only the heavier primary drops excite the pool.
    pub(super) fn spindrift(
        spray: &mut Vec<crate::Spray>,
        ground: &Ground,
        (sole, step, axis): (Vec3, Vec3, Vec3),
        age: f32,
        power: f32,
        birth: u64,
    ) {
        if age >= 0.43 {
            return;
        }
        for j in 0..32 {
            // Stratify releases within the swept contact. Birth and the
            // archived lateral position stay fixed as the course scrolls.
            let seed =
                (birth as u32).wrapping_mul(0x9e3779b9) ^ (j as u32).wrapping_mul(0x85ebca6b);
            let hash = (seed ^ (seed >> 16)).wrapping_mul(0x7feb352d);
            let phase = (hash >> 8) as f32 * (std::f32::consts::TAU / 16777216.) + sole.x * 3.27;
            let (a, b) = phase.sin_cos();
            let sign = if j % 2 == 0 { -1. } else { 1. };
            let fraction = (j as f32 + 0.5) / 32.;
            let time = age + fraction / 60.;
            let start = sole - step * fraction + axis * sign * 0.115;
            let cloud = j % 8 < 2;
            let drag = if cloud { 7.5 } else { 4.8 };
            let launch =
                (axis * sign * (3.42 + 1.14 * a) + Vec3::Y * (2.74 + 1.45 * b)) * power + step * 5.;
            let terminal = -Vec3::Y * (9.81 / drag);
            let decay = (-drag * time).exp();
            let p = start + (launch - terminal) * ((1. - decay) / drag) + terminal * time;
            if p.y <= 0. || p.y <= ground.height(p.x, p.z) {
                continue;
            }
            let fade = ((0.43 - time) / 0.16).clamp(0., 1.);
            let (radius, density) = if cloud {
                // Spreading mist conserves integrated extinction.
                let r = 0.065 + time * (0.49 + 0.13 * a);
                (r, 0.14 * (0.085 / r).powi(2))
            } else {
                (0.007 + 0.003 * a, 2.1)
            };
            let velocity = (launch - terminal) * decay + terminal;
            spray.push(crate::Spray {
                center_radius: p.extend(radius).to_array(),
                velocity_density: velocity.extend(density * power * fade).to_array(),
            });
        }
    }

    // Accumulate the union of the bubbles, independently of the wave solver.
    fn coverage(&self, Lattice { width, step, .. }: Lattice, rows: usize) -> Vec<f32> {
        let mut coverage = vec![0.; width * rows];
        for &[x, z, radius, alpha] in &self.foam {
            let left = (((x + 6. - radius) / step) as usize).max(1);
            let right = (((x + 6. + radius) / step) as usize).min(width - 2);
            let first = ((z + 12. - radius) / step) as usize;
            let last = (((z + 12. + radius) / step) as usize).min(rows - 1);
            for j in first..=last {
                let dz = j as f32 * step - 12. - z;
                for i in left..=right {
                    let dx = i as f32 * step - 6. - x;
                    let weight = (1. - (dx * dx + dz * dz) / (radius * radius)).max(0.);
                    let value = &mut coverage[j * width + i];
                    *value += (1. - *value) * alpha * weight * weight;
                }
            }
        }
        coverage
    }

    pub fn surfaces(&self, ground: &Ground, mesh: &mut Mesh) -> Pool {
        if ground.sea {
            // Keep the floor under reverse lenses too. A single enormous
            // triangle crossing the near plane lost coverage on Metal.
            const N: usize = 23;
            let pitch = 2. * HORIZON / (N - 1) as f32;
            grid(mesh, N, &[-2.; N * N], [pitch; 2], -HORIZON, false, None);
        } else if ground.basin {
            super::basin::basin(mesh);
        } else {
            let spectral = ground.twin.is_some() || ground.single_bank.is_some();
            let (half, dx) = if spectral {
                (crate::twin::HALF, crate::twin::DX)
            } else {
                (32, 0.375)
            };
            let width = half * 2 + 1;
            let mut bed = Vec::with_capacity(width * 256);
            for j in 0..256 {
                let z = j as f32 * 0.2 - 12.;
                if spectral {
                    ground.spectral_row(z, &mut bed);
                } else {
                    for i in -(half as i32)..=half as i32 {
                        bed.push(ground.height(i as f32 * dx, z));
                    }
                }
            }
            let start = mesh.geometry.vertices.len();
            grid(mesh, width, &bed, [dx, 0.2], -12., false, None);
            if spectral {
                let road = &mut mesh.geometry.vertices[start..];
                for v in road.iter_mut() {
                    v.position[3] = -4.;
                }
                crate::TwinRoad::shade_rock(road);
                if let Some(twin) = ground.twin {
                    twin.inlay(road);
                }
            } else {
                for vertex in &mut mesh.geometry.vertices[start..] {
                    vertex.position[3] = -5.;
                }
            }
            self.wet_asphalt(&mut mesh.geometry.vertices[start..], width, dx);
        }

        let mut pool = self.pool(ground);
        let Lattice {
            width,
            rows: max_rows,
            ..
        } = pool.lattice;
        let start_water = mesh.geometry.indices.len() as u32;
        let rows = pool.levels.len() / width;
        let coverage = if ground.sea || !self.foam.is_empty() {
            self.coverage(pool.lattice, rows)
        } else {
            Vec::new()
        };
        if ground.sea {
            ocean(mesh, &pool, ground, &coverage);
        } else {
            let base = mesh.geometry.vertices.len();
            pool.lattice.append_sheet(mesh, &pool.levels, &coverage);
            if ground.twin.is_some() {
                // Water over the two raised lanes has a finite wash line.
                for v in &mut mesh.geometry.vertices[base..] {
                    v.position[3] = 1.25;
                }
            } else if ground.basin && ground.course.is_straight() && width == STANDARD.width {
                pool.basin_coverage = Some(coverage);
            }
        }
        if rows < max_rows && !ground.course.is_straight() {
            // Continue the flat sheet in metre-long chords beyond the last
            // disturbance. A single long triangle cuts across the inside rail.
            let mut z = mesh.geometry.vertices.last().unwrap().position[2];
            while z < 39. {
                z = (z + 1.).min(39.);
                let next = mesh.geometry.vertices.len();
                mesh.geometry.vertices.extend_from_within(next - width..);
                for (i, vertex) in mesh.geometry.vertices[next..].iter_mut().enumerate() {
                    vertex.position[2] = z;
                    if i > 0 {
                        let d = (next + i) as u32;
                        let prev = d - width as u32;
                        mesh.geometry.indices.extend_from_slice(&[
                            prev - 1,
                            d - 1,
                            d,
                            d,
                            prev,
                            prev - 1,
                        ]);
                    }
                }
            }
        } else if rows < max_rows {
            extend_flat_row(mesh, width);
        }
        mesh.water_indices = start_water..mesh.geometry.indices.len() as u32;
        pool
    }

    pub(crate) fn pool(&self, ground: &Ground) -> Pool {
        let road = ground.single_bank.is_some() || ground.twin.is_some();
        self.solve_grid(ground, if road { ROAD } else { STANDARD })
    }
    fn solve_grid(&self, ground: &Ground, lattice: Lattice) -> Pool {
        let Lattice {
            width,
            step,
            rows: max_rows,
        } = lattice;
        // Leave a flat row beyond the furthest front and normal stencil.
        let end = self.impulses.iter().map(|v| v.z).fold(-12.0_f32, f32::max);
        let end = self.landings.iter().map(|v| v[1]).fold(end, f32::max);
        let end = self
            .strikes
            .iter()
            .map(|v| v[1] + Pool::FRONT_SPEED * v[2] + 0.5)
            .fold(end + 2.2, f32::max);
        let rows = (((end + 12.) / step).ceil() as usize + 1).min(max_rows);
        let rows = if ground.sea { max_rows } else { rows };
        let mut water = vec![0.; width * rows];
        let baseline = if let Some(banks) = ground.banks {
            for (j, row) in water.chunks_exact_mut(width).enumerate() {
                let z = j as f32 * step - 12.;
                for (i, y) in row.iter_mut().enumerate() {
                    *y = banks.height(i as f32 * step - 6., z);
                }
            }
            Background::Crossed(water.clone())
        } else if ground.sea {
            let mut levels = Vec::with_capacity(rows);
            for (j, row) in water.chunks_exact_mut(width).enumerate() {
                let level = ground.swell(0., j as f32 * step - 12.);
                levels.push(level);
                for (i, y) in row.iter_mut().enumerate() {
                    *y = level * (1. - (i as f32 * step - 6.).abs() * 0.045);
                }
            }
            Background::Rows(levels)
        } else {
            Background::Flat
        };
        for &Impulse {
            x,
            z,
            age,
            power,
            sweep,
        } in &self.impulses
        {
            let front = 0.19 + age * 2.2;
            let half = 0.23 + age * 0.18;
            let amplitude =
                (if ground.sea { 0.049 } else { 0.085 }) * power * (1. - age / 0.6).powi(2);
            // Sample at less than half the narrowest 23 cm pulse width. Each
            // sample receives its share of the original pressure budget.
            if let Some([dx, dz]) = sweep {
                let count = (dx.hypot(dz) / 0.1).ceil().clamp(1., 5.) as usize;
                for i in 0..count {
                    let t = (i as f32 + 0.5) / count as f32;
                    pulse(
                        lattice,
                        &mut water,
                        x - t * dx,
                        z - t * dz,
                        front + 2.2 * t / 60.,
                        half,
                        amplitude / count as f32,
                    );
                }
            } else {
                pulse(lattice, &mut water, x, z, front, half, amplitude);
            }
        }
        if let Some(walls) = ground.walls {
            walls.solve(&self.strikes, &self.landings, &mut water);
        } else {
            for &[x, z, age, momentum] in &self.landings {
                // Small depressions push a rim outwards. Saturate to bound
                // overlapping impacts from neighbouring tyre probes.
                let front = 0.09 + age * 1.5;
                let rise = (age * 40.).min(1.);
                let amplitude =
                    0.035 * momentum / (1. + momentum) * rise * (1. - age / 0.4).powi(2);
                pulse(lattice, &mut water, x, z, front, 0.21, amplitude);
            }
            for &[x, z, age, power] in &self.strikes {
                // Damped cylindrical waves, 4 m/s and 5 Hz (8 samples per cycle).
                // Smooth the leading lip and taper before the history expires.
                let front = age * Pool::FRONT_SPEED;
                let reach = front + 0.2;
                let amplitude = 0.065 * power * ((1.6 - age) / 0.5).min(1.).powi(2);
                let left = ((x + 6. - reach) / step) as usize;
                let right = (((x + 6. + reach) / step) as usize).min(width - 1);
                let top = ((z + 12. - reach) / step) as usize;
                let bottom = (((z + 12. + reach) / step) as usize).min(rows - 1);
                for j in top..=bottom {
                    let dz2 = (j as f32 * step - 12. - z).powi(2);
                    for i in left..=right {
                        let r = ((i as f32 * step - 6. - x).powi(2) + dz2).sqrt();
                        let lag = front - r;
                        if (-0.2..3.2).contains(&lag) {
                            let edge = (1. + lag * 5.).min(1.);
                            let tail = (1. - (lag.max(0.) / 3.2).powi(2)).powi(2);
                            let crest = (lag * std::f32::consts::TAU / 0.8).cos();
                            water[j * width + i] +=
                                amplitude * edge * tail * crest / (1. + 3. * r).sqrt();
                        }
                    }
                }
            }
        }
        Pool {
            levels: water,
            basin_coverage: None,
            baseline,
            lattice,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rock_rows_match_point_samples_along_both_roads() {
        let wave = std::array::from_fn(|i| 0.5 + 0.45 * (i as f32 * 0.11).sin());
        let banks = crate::TwinRoad::new([
            (&wave, &[[0., 0.35, 0.4]; 256]),
            (&wave, &[[0.4, 0.1, 0.]; 256]),
        ]);
        let mut row = Vec::new();
        for twin in [false, true] {
            let mut ground = Ground::road(&wave);
            if twin {
                ground.twin = Some(&banks);
            } else {
                ground.single_bank = Some(&banks);
            }
            for travel in [-15.2, 0., 9.51, 3521.38] {
                ground.travel = travel;
                for j in 0..256 {
                    let z = j as f32 * 0.2 - 12.;
                    row.clear();
                    ground.spectral_row(z, &mut row);
                    assert_eq!(row.len(), 2 * crate::twin::HALF + 1);
                    for (i, y) in row.iter().enumerate() {
                        let x = (i as i32 - crate::twin::HALF as i32) as f32 * crate::twin::DX;
                        assert_eq!(y.to_bits(), ground.height(x, z).to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn pulse_matches_radial_profile_at_both_pitches() {
        for lattice in [STANDARD, ROAD] {
            let Lattice { width, step, .. } = lattice;
            let mut levels = vec![0.; width * 67];
            let mut expected = levels.clone();
            // Include clipped and overlapping wakes and columns on either
            // side of the pulse. Compare the entire accumulated field.
            for (x, z, front, half) in [
                (-6.03, -11.93, 0.19, 0.23),
                (5.7, -10.28, 1.18, 0.31),
                (0.27, -9.35, 1.43, 0.32),
                (0.33, -9.42, 1.41, 0.32),
                (0., -9., 0.27, 0.21),
                (0., -9., 3.9, 0.28),
                (1., 2., 0.25, 0.23),
            ] {
                pulse(lattice, &mut levels, x, z, front, half, 0.085);
                for (k, y) in expected.iter_mut().enumerate() {
                    let dx = (k % width) as f32 * step - 6. - x;
                    let dz = (k / width) as f32 * step - 12. - z;
                    let distance = (dx * dx + dz * dz).sqrt();
                    let q = ((distance - front) / half).clamp(-1., 1.);
                    *y += 0.085 * 3.5 * q * (1. - q * q).powi(2);
                }
                assert_eq!(levels, expected);
            }
        }
    }

    #[test]
    fn solved_basin_rebuilds_water_and_foam_for_an_independent_observer() {
        let mut fluid = Fluid::default();
        for t in [0., 0.12, 0.44, 0.85] {
            let mut original = Mesh::default();
            if t > 0. {
                fluid.strikes = vec![[0., -1., t, 0.75], [0.5, -1., t * 0.7, 0.4]];
                fluid.foam = vec![[0.2, -1., 0.52, 0.7]];
            }
            let pool = fluid.surfaces(&Ground::basin(), &mut original);
            let (h, c) = pool.basin_surface().unwrap().samples();
            if t > 0. {
                assert!(c.iter().any(|v| *v > 0.));
                assert!(h.iter().any(|v| *v != 0.));
            }
            let mut other = Mesh::default();
            let heights = h.to_vec();
            let foam = c.to_vec();
            drop(pool);
            let received = BasinSurface::from_samples(&heights, &foam).unwrap();
            received.append(&mut other).unwrap();
            assert!(received.append(&mut other).is_err());
            assert_eq!(other.water_indices, original.water_indices);
            assert!(
                bytemuck::cast_slice::<_, u8>(&other.geometry.vertices)
                    == bytemuck::cast_slice::<_, u8>(&original.geometry.vertices)
            );
            assert!(other.geometry.indices == original.geometry.indices);
        }
        assert!(fluid
            .surfaces(&Ground::road(&[0.; 256]), &mut Mesh::default())
            .basin_surface()
            .is_none());
        let h = [0.; BasinSurface::WIDTH * 2];
        assert!(BasinSurface::from_samples(&[f32::MAX; BasinSurface::WIDTH * 2], &[]).is_none());
        assert!(BasinSurface::from_samples(&h, &[1.1; BasinSurface::WIDTH * 2]).is_none());
        assert!(BasinSurface::from_samples(&h[1..], &[]).is_none());
        assert!(BasinSurface::from_samples(&h, &h[1..]).is_none());
        assert!(BasinSurface::from_samples(&[f32::NAN; BasinSurface::WIDTH * 2], &[]).is_none());
    }

    #[test]
    fn moving_tread_converges_toward_a_continuous_pass() {
        let ground = Ground::road(&[0.; 256]);
        // Compare the same contact over 36 ticks against 32 point samples
        // per tick. Isolate the primary pressure from spray re-entry.
        for velocity in [
            Vec3::Z * 22.,
            Vec3::new(3., 0., 18.),
            Vec3::new(-2., 0., 27.),
        ] {
            let probes: Vec<_> = (0..36)
                .map(|tick| {
                    let age = tick as f32 / 60.;
                    Probe {
                        sole: -velocity * age - Vec3::Y * 0.15,
                        velocity,
                        age,
                    }
                })
                .collect();
            let mut fluid = Fluid::default();
            fluid.solve(&ground, &probes, 36);
            assert!(!fluid.foam.is_empty());
            assert!(fluid.drops.iter().all(|p| p[1] > 0. && p[3] > 0.));
            fluid.landings.clear();
            let swept = fluid.pool(&ground);
            let mut dense = Fluid::default();
            for hit in &mut fluid.impulses {
                hit.sweep = None;
                for j in 0..32 {
                    let dt = (j as f32 + 0.5) / (32. * 60.);
                    dense.impulses.push(Impulse {
                        x: hit.x - velocity.x * dt,
                        z: hit.z - velocity.z * dt,
                        age: hit.age + dt,
                        power: hit.power / 32.,
                        sweep: None,
                    });
                }
            }
            let radial = fluid.pool(&ground);
            let reference = dense.pool(&ground);
            let rms = |p: &Pool| {
                let error: f32 = p
                    .levels
                    .iter()
                    .zip(&reference.levels)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum();
                (error / reference.levels.len() as f32).sqrt() * 1000.
            };
            println!(
                "wake RMS mm {velocity:?}: point {:.3} swept {:.3}",
                rms(&radial),
                rms(&swept)
            );
            assert!(rms(&swept) < rms(&radial));
        }
    }

    #[test]
    fn tyre_mesh_tracks_the_swept_wave_between_original_samples() {
        let wave = [0.; 256];
        let twin = crate::TwinRoad::new([(&wave, &[[0.; 3]; 256]); 2]);
        let ground = Ground::road(&wave).with_twin(Some(&twin));
        let mut fluid = Fluid::default();
        for tick in 0..36 {
            let age = tick as f32 / 60.;
            fluid.impulses.push(Impulse {
                x: 0.37 - 2. * age,
                z: 1. - 22. * age,
                age,
                power: 1.,
                sweep: Some([2. / 60., 22. / 60.]),
            });
        }
        let coarse = fluid.solve_grid(&ground, STANDARD);
        let mut mesh = Mesh::default();
        let actual = fluid.surfaces(&ground, &mut mesh);
        let dense = fluid.solve_grid(&ground, Lattice::new(60));
        let mut errors = [0.; 2];
        let mut samples = 0;
        for (index, &y) in dense.levels.iter().enumerate() {
            if y.abs() < 0.001 {
                continue;
            }
            let x = (index % dense.lattice.width) as f32 * dense.lattice.step - 6.;
            let z = (index / dense.lattice.width) as f32 * dense.lattice.step - 12.;
            errors[0] += (coarse.height(x, z) - y).powi(2);
            errors[1] += (actual.height(x, z) - y).powi(2);
            samples += 1;
        }
        let [old, new] = errors.map(|e| (e / samples as f32).sqrt() * 1000.);
        println!("Swept surface over {samples} wet samples: {old:.3} -> {new:.3} mm RMS");
        assert!(new < old * 0.6);
        // Receiver queries and the GPU must see the same diagonal.
        for face in mesh.geometry.indices
            [mesh.water_indices.start as usize..mesh.water_indices.end as usize]
            .as_chunks::<3>()
            .0
        {
            let center = face
                .iter()
                .map(|&i| Vec3::from_slice(&mesh.geometry.vertices[i as usize].position))
                .sum::<Vec3>()
                / 3.;
            assert!((center.y - actual.height(center.x, center.z)).abs() < 1e-5);
        }
    }

    #[test]
    fn wet_tyre_fan_stains_exposed_road_without_moving_it() {
        let dry = Ground::road(&[1.; 256]);
        let mut fluid = Fluid::default();
        let mut reference = Mesh::default();
        fluid.surfaces(&dry, &mut reference);
        let mut sample = |tick: u64, depth: f32| {
            let age = tick as f32 / 60.;
            // A wet contact on an earlier road profile, now behind the axle.
            let contact = Probe {
                sole: Vec3::new(-1.5, -depth, -12. * age),
                velocity: Vec3::Z * 12.,
                age,
            };
            fluid.solve(&dry, &[contact], tick);
            let mut mesh = Mesh::default();
            let after = fluid.surfaces(&dry, &mut mesh);
            // A historical impact still sends waves through the pool.
            // Rendering its film must leave that same impact field untouched.
            let deposits = std::mem::take(&mut fluid.film);
            let uncoated = fluid.surfaces(&dry, &mut Mesh::default());
            assert!(uncoated.levels == after.levels);
            let mut marks = vec![];
            for (a, b) in reference
                .geometry
                .vertices
                .iter()
                .zip(&mesh.geometry.vertices)
            {
                if a.position[3] != -5. {
                    continue;
                }
                assert_eq!(a.position, b.position);
                assert_eq!(a.normal[..3], b.normal[..3]);
                if a.normal[3] != b.normal[3] {
                    assert!(b.normal[3] < a.normal[3] && b.color[0] < a.color[0]);
                    assert!(deposits
                        .iter()
                        .any(|&[x, z, r, _]| { (b.position[0] - x).hypot(b.position[2] - z) < r }));
                    marks.push((b.position[0], b.position[2], b.normal[3]));
                }
            }
            marks
        };
        assert!(sample(5, 0.09).is_empty());
        let first = sample(32, 0.09);
        assert!(!first.is_empty());
        assert_eq!(first, sample(32, 0.09));
        let moved = sample(33, 0.09);
        let mean_z =
            |marks: &[(f32, f32, f32)]| marks.iter().map(|m| m.1).sum::<f32>() / marks.len() as f32;
        assert!((mean_z(&first) - mean_z(&moved) - 0.2).abs() < 0.01);
        assert!(sample(36, 0.09).is_empty());
        assert!(sample(32, -0.04).is_empty());
        assert_eq!(first, sample(32, 0.09));
    }

    #[test]
    fn film_leaves_twin_lights_and_submerged_lane_intact() {
        let low = (&[0.; 256], &[[0.; 3]; 256]);
        let high = (&[1.; 256], &[[0.6; 3]; 256]);
        let twin = crate::TwinRoad::new([low, high]);
        let ground = Ground::road(low.0).with_twin(Some(&twin));
        let mut fluid = Fluid::default();
        let mut before = Mesh::default();
        fluid.surfaces(&ground, &mut before);
        fluid.film.extend([[-2., 0., 1.2, 1.], [2., 0., 1.2, 1.]]);
        let mut after = Mesh::default();
        fluid.surfaces(&ground, &mut after);
        let mut changed = false;
        for (a, b) in before
            .geometry
            .vertices
            .iter()
            .zip(&after.geometry.vertices)
        {
            if a.position[3] != -4. {
                continue;
            }
            if a.position[1] <= 0. || a.color[3] != 0. {
                assert_eq!(a.color, b.color);
                assert_eq!(a.normal, b.normal);
            } else {
                changed |= a.color != b.color;
            }
        }
        assert!(changed);
    }

    #[test]
    fn road_foam_follows_impact_and_never_moves_the_receiver() {
        let ground = Ground::road(&[0.; 256]);
        let mut fluid = Fluid::default();
        for age in [0.1, 0.35, 0.6] {
            let p = Probe {
                sole: Vec3::new(-2., -0.14, -1.),
                velocity: Vec3::Z * 22.,
                age,
            };
            fluid.solve(&ground, &[p], 60);
            let mut mesh = Mesh::default();
            let pool = fluid.surfaces(&ground, &mut mesh);
            let mut aerated = false;
            for v in mesh
                .geometry
                .vertices
                .iter()
                .filter(|v| v.position[3] == 1.)
            {
                assert!((0.0..=1.).contains(&v.normal[3]));
                if v.normal[3] > 0. {
                    assert!(v.position[0] < 0.);
                    aerated = true;
                }
            }
            assert_eq!(aerated, age < 0.6);
            fluid.foam.clear();
            assert_eq!(pool.levels, fluid.pool(&ground).levels);
        }
    }

    #[test]
    fn bend_extends_the_flat_tail_without_changing_the_solved_water() {
        let ground = Ground::road(&[0.; 256]);
        let mut f = Fluid::default();
        f.impulses.push(Impulse {
            z: 1.,
            age: 0.1,
            power: 0.01,
            ..Impulse::default()
        });
        let flat = f.surfaces(&ground, &mut Mesh::default());
        let mut mesh = Mesh::default();
        let curved = f.surfaces(&ground.with_course(crate::Bend::race(0., 1.)), &mut mesh);
        assert_eq!(flat.levels, curved.levels);
        let water: Vec<_> = mesh
            .geometry
            .vertices
            .iter()
            .filter(|v| v.position[3] == 1.)
            .step_by(STANDARD.width)
            .map(|v| v.position[2])
            .collect();
        assert_eq!(water.last(), Some(&39.));
        assert!(water
            .windows(2)
            .all(|pair| pair[1] > pair[0] && pair[1] - pair[0] <= 1.00001));
        assert!(mesh
            .geometry
            .indices
            .iter()
            .all(|&i| (i as usize) < mesh.geometry.vertices.len()));
    }

    #[test]
    fn music_alone_never_looks_like_a_contact() {
        let ground = Ground::launch(&[1.; 256], &[[1.; 3]; 256]);
        let mut fluid = Fluid::default();
        let flat = fluid.surfaces(&ground, &mut Mesh::default());
        assert!(flat.height(0., 2.9) > 0.05);
        for i in 0..120 {
            let x = -5.9 + i as f32 * 0.099;
            let z = 1.5 + i as f32 * 0.047;
            assert!(flat.displacement(x, z).abs() < 1e-6);
        }
        fluid.solve(
            &ground,
            &[Probe {
                sole: Vec3::new(0., -0.14, 0.),
                velocity: -Vec3::Y * 4.,
                age: 0.75,
            }],
            45,
        );
        let hit = fluid.surfaces(&ground, &mut Mesh::default());
        assert!(hit.displacement(0., 3.) > 0.004);
        assert!((hit.height(0., 3.) - flat.height(0., 3.) - hit.displacement(0., 3.)).abs() < 1e-5);
    }

    #[test]
    fn offshore_extension_preserves_the_pool_and_closes_both_ends() {
        let bands = std::array::from_fn(|j| [0.5 + 0.45 * (j as f32 * 0.27).sin(), 0., 0.]);
        let wave = [0.25; 256];
        let banks = BankWaves::new([(&wave, &bands), (&wave, &[[0.; 3]; 256])], [1., 1.]);
        let ground = Ground::sea(&wave, &bands).with_banks(&banks);
        let mut fluid = Fluid::default();
        fluid.solve(
            &ground,
            &[Probe {
                sole: Vec3::new(-5.9, -0.1, 1.),
                velocity: Vec3::Z * 10.,
                age: 0.1,
            }],
            60,
        );
        let mut mesh = Mesh::default();
        let pool = fluid.surfaces(&ground, &mut mesh);
        let (bed, surface) = mesh
            .geometry
            .vertices
            .split_at(mesh.geometry.indices[mesh.water_indices.start as usize] as usize);
        let width = STANDARD.width + 2 * PAD;
        assert_eq!(surface.len(), width * (STANDARD.rows + 2 * PAD));
        for (j, row) in surface.chunks_exact(width).enumerate() {
            for (i, v) in row.iter().enumerate() {
                let [x, y, z, tag] = v.position;
                assert_eq!(tag, OPEN_WATER);
                assert!(Vec3::from_slice(&v.normal).is_normalized());
                if x.abs() >= 12. || z <= -18. || z >= 45. {
                    assert_eq!(y, 0.);
                    assert_eq!(v.color[3], 0.);
                }
                if (PAD..PAD + STANDARD.width).contains(&i)
                    && (PAD..PAD + STANDARD.rows).contains(&j)
                {
                    assert_eq!(y, pool.levels[(j - PAD) * STANDARD.width + i - PAD]);
                }
            }
            assert_eq!(row[0].position[0], -HORIZON);
            assert_eq!(row[width - 1].position[0], HORIZON);
        }
        for end in [-HORIZON, HORIZON] {
            assert!(bed.iter().any(|v| v.position[2] == end));
            assert!(surface.iter().any(|v| v.position[2] == end));
        }
    }

    #[test]
    fn sea_foam_outlasts_displacement_without_altering_buoyancy() {
        let sea = Ground::sea(&[0.; 256], &[[0.; 3]; 256]);
        let mut fluid = Fluid::default();
        let mut render = |tick: u64| {
            let age = tick as f32 / 60.;
            let z = -super::super::SPEED * age;
            fluid.solve(
                &sea,
                &[Probe {
                    sole: Vec3::new(0., -0.12, z),
                    velocity: Vec3::Z * super::super::SPEED,
                    age,
                }],
                tick,
            );
            let mut mesh = Mesh::default();
            let pool = fluid.surfaces(&sea, &mut mesh);
            assert!(pool.levels.iter().all(|&y| y == 0.));
            let sample = |at: f32| {
                mesh.geometry
                    .vertices
                    .iter()
                    .find(|v| {
                        v.position[3] == OPEN_WATER
                            && v.position[0].abs() < 0.001
                            && (v.position[2] - at).abs() < 0.001
                    })
                    .unwrap()
                    .color[3]
            };
            assert_eq!(sample(0.), 0.);
            sample(z)
        };
        let first = render(42);
        assert!(first > 0.);
        assert_eq!(first, render(42));
        assert!(render(60) < first);
        assert_eq!(render(72), 0.);
        assert_eq!(first, render(42));
    }

    #[test]
    fn landing_changes_the_pool_only_after_drops_reach_wet_ground() {
        let wet = Ground::road(&[0.; 256]);
        let dry = Ground::road(&[1.; 256]);
        let residual = |t: u64, ground: &Ground| {
            let mut fluid = Fluid::default();
            fluid.solve(
                ground,
                &[Probe {
                    sole: Vec3::NEG_Y * 0.15,
                    velocity: Vec3::NEG_Y * 4.,
                    age: t as f32 / 60.,
                }],
                t,
            );
            let primary = Fluid {
                strikes: fluid.strikes.clone(),
                ..Fluid::default()
            };
            let pool = fluid.surfaces(ground, &mut Mesh::default());
            let control = primary.surfaces(ground, &mut Mesh::default());
            pool.levels
                .iter()
                .zip(&control.levels)
                .map(|(a, b)| (a - b).abs())
                .fold(0_f32, f32::max)
        };
        assert_eq!(residual(5, &wet), 0.);
        assert!(residual(29, &wet) > 0.001);
        assert_eq!(residual(29, &dry), 0.);
        assert_eq!(residual(80, &wet), 0.);
    }

    #[test]
    fn spray_only_lands_on_open_water_in_a_mounted_basin() {
        let wall = super::super::BasinWalls::new(|x, _| x < 0.05);
        let mounted = Ground {
            walls: Some(&wall),
            ..Ground::basin()
        };
        let run = |ground: &Ground| {
            let mut fluid = Fluid::default();
            fluid.solve(
                ground,
                &[Probe {
                    sole: Vec3::NEG_Y * 0.15,
                    velocity: Vec3::NEG_Y * 4.,
                    age: 0.6,
                }],
                36,
            );
            fluid.landings
        };
        let mut expected = run(&Ground::basin());
        assert!(expected.iter().any(|hit| !wall.contains(hit[0], hit[1])));
        expected.retain(|hit| wall.contains(hit[0], hit[1]));
        assert!(!expected.is_empty());
        assert_eq!(run(&mounted), expected);
    }

    #[test]
    fn spray_ripples_displace_water_without_crossing_a_thin_divider() {
        let wall = super::super::BasinWalls::new(|x, _| x.abs() > 0.05);
        let ground = Ground {
            walls: Some(&wall),
            ..Ground::basin()
        };
        for tick in [0, 3, 12, 23, 24] {
            let age = tick as f32 / 60.;
            let fluid = Fluid {
                landings: vec![[-0.1, 0., age, 1.], [-0.1, 0.6, age, 1.]],
                ..Fluid::default()
            };
            let pool = fluid.pool(&ground);
            assert!(pool
                .levels
                .chunks_exact(STANDARD.width)
                .all(|row| row[STANDARD.width / 2..].iter().all(|&y| y == 0.)));
            assert!(pool.levels.iter().sum::<f32>().abs() < 1e-6);
            if tick == 0 {
                for z in [0., 0.6] {
                    assert!((pool.height(-0.1, z) + 0.0045).abs() < 1e-6);
                }
            }
            assert_eq!(pool.levels.iter().any(|&y| y != 0.), tick < 24);
        }
    }

    #[test]
    fn opposite_strikes_reinforce_and_cancel_at_the_centre() {
        let strike = |x, age| Probe {
            sole: Vec3::new(x, -0.1, 0.),
            velocity: -Vec3::Y * 4.,
            age,
        };
        let sample = |probes: &[Probe]| {
            let mut fluid = Fluid::default();
            let ground = Ground::road(&[0.; 256]);
            fluid.solve(&ground, probes, 90);
            fluid.surfaces(&ground, &mut Mesh::default()).height(0., 0.)
        };
        let left = strike(-3.2, 1.);
        let right = strike(3.2, 1.);
        let single = sample(&[left]);
        assert!(single > 0.01, "no crest crossed the centre: {single}");
        assert!((sample(&[left, right]) - 2. * single).abs() < 1e-5);
        let delayed = strike(3.2, 0.9);
        assert!(sample(&[delayed]) < -0.01);
        assert!(sample(&[left, delayed]).abs() < single * 0.25);
    }

    #[test]
    fn held_touch_does_not_freeze_as_history_rolls() {
        let ground = Ground::basin();
        let held: Vec<_> = (0..96)
            .rev()
            .map(|n| Probe {
                sole: Vec3::NEG_Y * 0.12,
                velocity: Vec3::NEG_Y * 14.,
                age: n as f32 / 60.,
            })
            .collect();
        let sample = |tick| {
            let mut fluid = Fluid::default();
            fluid.solve(&ground, &held, tick);
            fluid
                .surfaces(&ground, &mut Mesh::default())
                .height(0.8, 0.)
        };
        assert!((sample(120) - sample(126)).abs() > 0.01);
    }

    #[test]
    fn road_follows_wave_between_samples() {
        let mut wave = [0.; 256];
        wave[1] = 1.;
        let ground = Ground::road(&wave);
        assert!((ground.height(0., -11.9) + 0.075).abs() < 1e-5);
        assert!(ground.height(4.5, -11.8) > 0.);
        assert!(ground.height(-7.5, -11.8) > 6.);
    }

    #[test]
    fn spray_drifts_with_the_course_and_decays_before_history_eviction() {
        let ground = Ground::road(&[0.; 256]);
        let mut fluid = Fluid::default();
        let emit = |tick: u64| {
            let age = (tick - 60) as f32 / 60.;
            Probe {
                sole: Vec3::new(1., -0.12, -22. * age),
                velocity: Vec3::Z * 22.,
                age,
            }
        };
        fluid.solve(&ground, &[emit(62)], 62);
        let first = fluid.spray.clone();
        assert!(first.iter().any(|p| p.center_radius[0] < 1.));
        assert!(first.iter().any(|p| p.center_radius[0] > 1.));
        fluid.solve(&ground, &[emit(63)], 63);
        assert_eq!(first.len(), fluid.spray.len());
        for (p, q) in first.iter().zip(&fluid.spray) {
            let delta = Vec3::from_slice(&q.center_radius) - Vec3::from_slice(&p.center_radius);
            let avg = (Vec3::from_slice(&p.velocity_density)
                + Vec3::from_slice(&q.velocity_density))
                * 0.5;
            assert!((delta - (avg - 22. * Vec3::Z) / 60.).length() < 0.001);
        }
        fluid.solve(&ground, &[emit(87)], 87);
        assert!(fluid.spray.is_empty());
        assert!(!fluid.impulses.is_empty());
    }

    #[test]
    fn only_moving_submerged_contacts_displace_water() {
        let wet = Ground::road(&[0.; 256]);
        let dry = Ground::road(&[1.; 256]);
        let wheel = Probe {
            sole: Vec3::NEG_Y * 0.15,
            velocity: Vec3::Z * 10.,
            age: 0.1,
        };
        let mut fluid = Fluid::default();
        fluid.solve(&wet, &[wheel], 6);
        assert_eq!(fluid.impulses.len(), 1);
        assert!(fluid.drops.iter().any(|p| p[1] > 0.2));
        fluid.solve(
            &dry,
            &[Probe {
                sole: Vec3::Y * dry.height(0., 0.),
                ..wheel
            }],
            6,
        );
        assert_eq!(fluid, Fluid::default());
        fluid.solve(
            &wet,
            &[
                Probe {
                    velocity: Vec3::ZERO,
                    ..wheel
                },
                Probe {
                    sole: Vec3::Y,
                    ..wheel
                },
                Probe { age: 0.7, ..wheel },
            ],
            6,
        );
        assert_eq!(fluid, Fluid::default());
    }

    #[test]
    fn vertical_impact_ejects_drops_outward() {
        let mut fluid = Fluid::default();
        fluid.solve(
            &Ground::road(&[0.; 256]),
            &[Probe {
                sole: Vec3::NEG_Y * 0.12,
                velocity: Vec3::NEG_Y * 10.,
                age: 0.1,
            }],
            6,
        );
        for axis in [0, 2] {
            assert!(fluid.drops.iter().any(|p| p[axis] > 0.));
            assert!(fluid.drops.iter().any(|p| p[axis] < 0.));
        }
    }

    #[test]
    fn crest_travels_outward_and_leaves_a_trough() {
        let ground = Ground::road(&[0.; 256]);
        let mut fluid = Fluid::default();
        let mut mesh = Mesh::default();
        for age in [0., 0.2] {
            fluid.impulses = vec![Impulse {
                age,
                power: 1.,
                ..Impulse::default()
            }];
            mesh.geometry.vertices.clear();
            mesh.geometry.indices.clear();
            fluid.surfaces(&ground, &mut mesh);
            let sample = |x: f32| {
                mesh.geometry
                    .vertices
                    .iter()
                    .find(|v| {
                        v.position[3] == 1.
                            && v.position[2].abs() < 0.001
                            && (v.position[0] - x).abs() < 0.001
                    })
                    .unwrap()
            };
            let x = if age == 0. { 0.3 } else { 0.7 };
            assert!(sample(x).position[1] > 0.);
            assert!(sample(x - 0.2).position[1] < 0.);
            assert!(sample(x).color[3] > 0.);
            assert_eq!(sample(2.).position[1], 0.);
        }
    }
}
