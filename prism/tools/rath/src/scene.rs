//! Reads a Duel and draws it. Nothing here can change who wins.
use crate::{
    assets::{self, Model},
    body,
    duel::*,
    herd::{hash, rand, HERD, RIM},
    marks::{clip, Marks},
    shape::*,
    show::{baskets, Emitter, Lamp, Show, EMITTERS, LAMPS, PARTICLES},
};
use glam::{vec2, vec3, Mat4, Vec2, Vec3};
use prism_shot_viewer::Desk;
use prism_world::{
    gpu::{self, Slot, Stage},
    picture, Camera, Composition, Layer, LayerEncoder, LayerLayouts, Lens, Mesh, RendererOptions,
    Resolve, ShadowVolume, Sun, ViewRole,
};
use wgpu::*;

/// Pigs on the ledge are scenery. They are never simulated or counted as herd.
pub const LEDGE_PIGS: usize = 360;
const WALL: f32 = RIM + 0.15;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
    /// Behind one duellist, along the line the stick uses.
    Near(usize),
    Wide,
}

pub fn options() -> RendererOptions {
    RendererOptions {
        host_halo: true,
        defer_effects: true,
        shadow_size: Some(2048),
        ..Default::default()
    }
}

/// A pure function of the duel, so any number of views can share a tick.
pub fn camera(d: &Duel, view: View) -> Camera {
    match view {
        View::Near(i) => {
            let (me, foe) = (&d.who[i], &d.who[1 - i]);
            let y = me.y.max(DEEP - 4.);
            let sunk = (-y / 5.).clamp(0., 1.);
            let face = vec3(me.face.x, 0., me.face.y);
            let right = vec3(me.face.y, 0., -me.face.x);
            let at = vec3(me.at.x, y, me.at.y);
            let mut eye = at - face * (4.7 - 0.9 * sunk)
                + right * 1.86 * (1. - sunk)
                + Vec3::Y * (3.5 + 1.7 * sunk);
            // Come inside the shaft once the floor is above.
            let flat = vec2(eye.x, eye.z);
            let keep = flat.clamp_length_max(RIM - 0.6);
            let flat = flat.lerp(keep, sunk);
            eye = vec3(flat.x, eye.y, flat.y);
            let ahead = at + (vec3(foe.at.x, y, foe.at.y) - at).clamp_length_max(8.) * 0.5;
            Camera {
                eye,
                target: ahead.lerp(at - Vec3::Y * 1.5, sunk) + Vec3::Y * (0.8 - 0.5 * sunk),
                fov_y: 0.95 + 0.12 * sunk,
            }
        }
        View::Wide => {
            // Follow a fall as far as the ledge, then come back for the winner.
            let stay = match d.phase {
                Phase::Point { t, .. } | Phase::Over { t, .. } => 1. - (t as f32 / 70.).min(1.),
                _ => 1.,
            };
            let low = d.who[0].y.min(d.who[1].y).max(LEDGE - 2.) * stay;
            Camera {
                eye: vec3(11.5, 9.5 + low * 0.2, -9.5),
                target: vec3(0.6, -1.2 + low * 0.3, -0.4),
                fov_y: 0.92,
            }
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Placed {
    at: [f32; 3],
    yaw: f32,
    size: f32,
    /// For a pig, 0 quiet, 1 or 2 staring at that duellist's count.
    /// For a stone, which picture it wears.
    stare: u32,
    /// Which duellist called this pig, or lit this stone.
    called: u32,
    seed: u32,
    /// Walk phase and pace of a pig. Lean of a stone.
    step: [f32; 2],
    spare: [f32; 2],
}

fn place(d: &Duel, view: View, eye: Vec3, near: &mut [Vec<Placed>; 3]) {
    for v in near.iter_mut() {
        v.clear();
    }
    let stamp = body::stamp(d);
    // Distance picks the mesh.
    let mut put = |mut p: Placed| {
        if let Some((winner, age)) = stamp {
            let origin = d.who[winner].pos();
            if p.stare != 3 {
                let distance = origin.distance(Vec3::from(p.at));
                let front = age as f32 * (16. / HZ as f32);
                let pulse = (1. - ((front - distance - 0.85) / 0.85).powi(2)).max(0.);
                p.spare[1] = pulse * pulse / (1. + 0.09 * distance);
                let dip = (1. - ((front - distance) / 0.54).powi(2)).max(0.);
                p.at[1] += p.spare[1] * 0.29 - 0.10 * dip * dip;
                if winner == 1 {
                    p.spare[1] = -p.spare[1];
                }
            }
        }
        let far = eye.distance(p.at.into());
        near[if far < 5.4 {
            0
        } else if far < 12. {
            1
        } else {
            2
        }]
        .push(Placed {
            // Fur detail fades out before the mesh changes.
            spare: [((5.4 - far) / 1.2).clamp(0., 1.), p.spare[1]],
            ..p
        });
    };
    // Someone falling must stay in sight to time a whistle, so the drawn herd
    // parts between them and the lens. The simulated one doesn't.
    let part = match view {
        View::Near(i) if d.who[i].y < -0.2 => Some(d.who[i].pos() + Vec3::Y),
        _ => None,
    };
    let open = |p: Vec3| {
        // A falling lens goes through the floor, so pigs clear out of its way.
        let clear = ((p.distance(eye) - 2.4) / 0.7).clamp(0., 1.);
        let Some(to) = part else { return clear };
        let line = to - eye;
        let k = ((p - eye).dot(line) / line.length_squared()).clamp(0., 1.);
        let off = p.distance(eye + line * k);
        ((off - 0.8) / 0.6).clamp(0., 1.).min(clear)
    };
    for (i, p) in d.herd.pigs.iter().enumerate() {
        if p.gone > 0 {
            continue;
        }
        let n = i as u32;
        let own = Vec2::from_angle(rand(n + 5000) * std::f32::consts::TAU);
        let look = match p.stare {
            Some(w) => d.who[w].at - p.at,
            None => own * 0.6 + p.run,
        };
        let at = vec3(p.at.x, p.up * 0.9 - 0.30, p.at.y);
        let open = open(at);
        if open == 0. {
            continue;
        }
        put(Placed {
            at: at.into(),
            yaw: look.x.atan2(look.y),
            size: 0.53 * (0.85 + 0.3 * rand(n + 900)) * open,
            stare: p.stare.map_or(0, |w| w as u32 + 1),
            called: p.called.map_or(0, |(w, _)| w as u32 + 1),
            seed: hash(n),
            step: [
                p.at.dot(p.run.normalize_or(Vec2::X)) * 13. + rand(n) * 6.,
                p.run.length() * 1.4,
            ],
            spare: [0.; 2],
        });
    }
    for i in 0..LEDGE_PIGS as u32 {
        let a = i as f32 * std::f32::consts::TAU / LEDGE_PIGS as f32 * 3.;
        let r = RIM - 0.25 - 0.28 * (i % 3) as f32;
        put(Placed {
            at: [a.sin() * r, LEDGE, a.cos() * r],
            yaw: a + std::f32::consts::PI + rand(i) - 0.5,
            size: 0.5,
            stare: 3,
            called: 0,
            seed: hash(i),
            step: [0.; 2],
            spare: [0.; 2],
        });
    }
}

/// The rounds each side has won stand lit in the ring.
fn stones(d: &Duel, out: &mut [Vec<Placed>; 3]) {
    for v in out.iter_mut() {
        v.clear();
    }
    for i in 0..9u32 {
        let a = i as f32 * std::f32::consts::TAU / 9. + 0.35;
        let kind = (i % 2) as usize;
        let side = (i % 2) as usize;
        out[kind].push(Placed {
            at: [a.sin() * 14.4, 0.75, a.cos() * 14.4],
            yaw: a + std::f32::consts::PI + (rand(i + 40) - 0.5) * 0.5,
            size: [4.3, 3.3][kind] * (0.85 + 0.3 * rand(i + 70)),
            stare: 2 + kind as u32,
            called: if i < 6 && d.who[side].wins as u32 > i / 2 {
                side as u32 + 1
            } else {
                0
            },
            seed: hash(i),
            step: [(rand(i + 7) - 0.5) * 0.16, (rand(i + 17) - 0.5) * 0.16],
            ..Default::default()
        });
    }
    for i in 0..27u32 {
        let a = i as f32 * std::f32::consts::TAU / 27.;
        out[2].push(Placed {
            at: [a.sin() * 9.55, -0.12 + 0.05 * rand(i), a.cos() * 9.55],
            yaw: a + std::f32::consts::PI + (rand(i + 5) - 0.5) * 0.12,
            size: 2.2 + 0.25 * rand(i + 9),
            stare: 4,
            seed: hash(i),
            ..Default::default()
        });
    }
}

fn setting() -> Shape {
    let mut s = Shape::default();
    let o = Vec3::ZERO;
    for i in 0..10 {
        let (a, b) = (0.1 - 4. * i as f32, 0.1 - 4. * (i + 1) as f32);
        s.band(o, [WALL, a], [WALL, b], MASONRY, 96);
    }
    s.band(o, [WALL, -39.8], [0., -39.8], MAGMA, 72);
    s.band(o, [WALL, LEDGE], [RIM - 1.1, LEDGE], 0x3a3230, 72);
    s.band(
        o,
        [RIM - 1.1, LEDGE],
        [RIM - 1.3, LEDGE - 0.7],
        0x2b2322,
        72,
    );
    s.band(
        o,
        [RIM - 1.3, LEDGE - 0.7],
        [WALL, LEDGE - 1.6],
        0x2b2322,
        72,
    );
    s.band(o, [WALL, 0.1], [WALL + 0.5, 0.45], EARTH, 72);
    s.band(o, [WALL + 0.5, 0.45], [13., 0.3], EARTH, 72);
    s.band(o, [13., 0.3], [15., 1.5], EARTH, 72);
    s.band(o, [15., 1.5], [17., 0.], EARTH, 72);
    s.band(o, [17., 0.], [90., -1.], EARTH, 72);
    for at in baskets() {
        let out = vec3(at.x, 0., at.z).normalize();
        let side = vec3(out.z, 0., -out.x);
        let top = at + Vec3::Y * 0.95;
        for k in 0..3 {
            let a = Vec2::from_angle(k as f32 * std::f32::consts::TAU / 3.);
            let leg = (out * a.x + side * a.y) * 0.34;
            s.cone(
                at + leg - Vec3::Y * 0.1,
                top + leg * 0.5,
                0.035,
                0.03,
                IRON,
                6,
            );
        }
        for k in 0..8 {
            let a = Vec2::from_angle(k as f32 * std::f32::consts::TAU / 8.);
            let r = out * a.x + side * a.y;
            s.cone(
                top + r * 0.16,
                top + r * 0.36 + Vec3::Y * 0.42,
                0.022,
                0.018,
                IRON,
                5,
            );
        }
        s.band(top, [0.36, 0.40], [0.38, 0.46], IRON, 20);
        s.band(top, [0.24, 0.16], [0.27, 0.21], IRON, 20);
        s.oval(top + Vec3::Y * 0.2, vec3(0.24, 0.13, 0.24), IRON, 8);
    }
    s
}

/// A forged model on the GPU.
struct Cast {
    vertices: Buffer,
    indices: Buffer,
    count: u32,
}
impl Cast {
    fn new(d: &Device, m: &Model) -> Self {
        Self {
            vertices: gpu::filled(d, "Model", BufferUsages::VERTEX, &m.vertices),
            indices: gpu::filled(
                d,
                "Model",
                BufferUsages::INDEX,
                bytemuck::cast_slice(&m.indices),
            ),
            count: m.indices.len() as u32,
        }
    }
    fn draw(&self, p: &mut RenderPass<'_>, who: std::ops::Range<u32>) {
        if who.is_empty() {
            return;
        }
        p.set_vertex_buffer(0, self.vertices.slice(..));
        p.set_index_buffer(self.indices.slice(..), IndexFormat::Uint32);
        p.draw_indexed(0..self.count, 0, who);
    }
}

struct Pipes {
    sky: RenderPipeline,
    solid: RenderPipeline,
    solid_sun: RenderPipeline,
    herd: RenderPipeline,
    herd_sun: RenderPipeline,
    body: RenderPipeline,
    body_sun: RenderPipeline,
    stand: RenderPipeline,
    stand_sun: RenderPipeline,
    grass: RenderPipeline,
    air: RenderPipeline,
    burn: RenderPipeline,
    shrink: RenderPipeline,
    spread: RenderPipeline,
    finish: RenderPipeline,
    pen: RenderPipeline,
}

/// The picture on its way to the screen, and its halo in halves.
struct Plates {
    size: [u32; 2],
    lit: gpu::Image,
    steps: Vec<TextureView>,
}

pub struct Scene {
    pipes: Pipes,
    still: Buffer,
    still_count: u32,
    models: [Model; 2],
    figures: [Cast; 2],
    spear: Cast,
    pigs: [Cast; 3],
    stones: [Cast; 3],
    near: [Vec<Placed>; 3],
    shadow_only: Vec<Placed>,
    ring: [Vec<Placed>; 3],
    all: Vec<Placed>,
    /// Spears to draw this frame, by instance number.
    spears: Vec<u32>,
    crowd: Buffer,
    bones: Buffer,
    lamps: Buffer,
    holes: Buffer,
    emitters: Buffer,
    particles: Buffer,
    world: BindGroup,
    image: BindGroupLayout,
    smooth: Sampler,
    plates: Option<Plates>,
    letters: Buffer,
    pub marks: Marks,
    pub show: Show,
    /// Hold the lens still when the ground goes.
    pub calm: bool,
    mesh: Mesh,
}
const VERTEX: VertexBufferLayout<'static> = VertexBufferLayout {
    array_stride: 16,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![0 => Float32x3, 1 => Uint32],
};
const FORGED: VertexBufferLayout<'static> = VertexBufferLayout {
    array_stride: assets::VERTEX,
    step_mode: VertexStepMode::Vertex,
    attributes: &vertex_attr_array![
        0 => Float32x3, 1 => Snorm8x4, 2 => Unorm16x2, 3 => Unorm8x4, 4 => Uint8x4, 5 => Unorm8x4
    ],
};
const LETTERS: u64 = 32 * 6_000;
const SLOTS: u32 = body::BONES as u32 + 1;
const SPEARS: usize = 16;
const HOLES: usize = 16;
const GRASS: u32 = 26_000;
/// The halo reaches a sixty-fourth of the picture.
const STEPS: u32 = 6;

impl Scene {
    pub fn new(d: &Device, q: &Queue) -> Self {
        let lens = LayerLayouts::new(d);
        let module = gpu::module(d, "Miscount", include_str!("miscount.wgsl"));
        let world_layout = gpu::layout(
            d,
            "World",
            ShaderStages::VERTEX_FRAGMENT,
            &[
                (0, Slot::Read),
                (1, Slot::Read),
                (2, Slot::Read),
                (3, Slot::Read),
                (4, Slot::Read),
                (5, Slot::Images),
                (6, Slot::Images),
                (7, Slot::Filter),
            ],
        );
        let image = gpu::layout(
            d,
            "Plate",
            ShaderStages::FRAGMENT,
            &[(0, Slot::Image), (1, Slot::Image), (2, Slot::Filter)],
        );
        let store = |label, size: usize| gpu::buffer(d, label, size as u64, BufferUsages::STORAGE);
        let crowd = store("Crowd", (HERD + LEDGE_PIGS + 64) * size_of::<Placed>());
        let bones = store("Bones", (2 * SLOTS as usize + SPEARS) * size_of::<Mat4>());
        let lamps = store("Lamps", LAMPS * size_of::<Lamp>());
        let holes = store("Holes", HOLES * 16);
        let emitters = store("Emitters", EMITTERS * size_of::<Emitter>());
        let sampler = |mode| {
            d.create_sampler(&SamplerDescriptor {
                label: Some("Pictures"),
                address_mode_u: mode,
                address_mode_v: mode,
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                anisotropy_clamp: if mode == AddressMode::Repeat { 8 } else { 1 },
                ..Default::default()
            })
        };
        let load = |chains: &[_]| picture::upload_array(d, q, chains).expect("matching pictures");
        let (large, small) = std::thread::scope(|s| {
            let large = s.spawn(assets::large);
            let small = assets::small();
            (load(&large.join().unwrap()), load(&small))
        });
        let world = gpu::group(
            d,
            &world_layout,
            &[
                (0, crowd.as_entire_binding()),
                (1, bones.as_entire_binding()),
                (2, lamps.as_entire_binding()),
                (3, holes.as_entire_binding()),
                (4, emitters.as_entire_binding()),
                (5, gpu::view(&large)),
                (6, gpu::view(&small)),
                (7, BindingResource::Sampler(&sampler(AddressMode::Repeat))),
            ],
        );
        let lit = &[Some(&lens.lit), Some(&world_layout)];
        let post = &[Some(&lens.lit), Some(&world_layout), Some(&image)];
        let solid = |vs, fs, v| gpu::draw(d, &module, vs, Some(fs), Stage::World, v, lit);
        let sun = |vs, v| {
            gpu::draw(
                d,
                &module,
                vs,
                None,
                Stage::Sun(gpu::SUN_BIAS),
                Some(v),
                &[Some(&lens.frame), Some(&world_layout)],
            )
        };
        let screen = |fs, stage| gpu::draw(d, &module, "cover", Some(fs), stage, None, post);
        let pipes = Pipes {
            sky: solid("cover", "sky", None),
            solid: solid("place", "solid", Some(VERTEX)),
            solid_sun: sun("placeSun", VERTEX),
            herd: solid("herd", "pigs", Some(FORGED)),
            herd_sun: sun("herdSun", FORGED),
            body: solid("body", "dressed", Some(FORGED)),
            body_sun: sun("bodySun", FORGED),
            stand: solid("stand", "stones", Some(FORGED)),
            stand_sun: sun("standSun", FORGED),
            grass: solid("grow", "blades", None),
            air: screen("air", Stage::Cover),
            burn: gpu::draw(
                d,
                &module,
                "burn",
                Some("glow"),
                Stage::Over,
                Some(VertexBufferLayout {
                    array_stride: 4,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0 => Uint32],
                }),
                post,
            ),
            shrink: screen("shrink", Stage::Cover),
            spread: screen("spread", Stage::Add(ColorWrites::COLOR)),
            finish: screen("finish", Stage::Cover),
            pen: gpu::draw(
                d,
                &module,
                "rule",
                Some("letter"),
                Stage::Over,
                Some(VertexBufferLayout {
                    array_stride: 32,
                    step_mode: VertexStepMode::Instance,
                    attributes: &vertex_attr_array![0 => Float32x4, 1 => Float32, 2 => Uint32],
                }),
                &[Some(&lens.lit)],
            ),
        };
        let set = setting();
        let models = assets::duellists();
        Self {
            pipes,
            still: gpu::filled(
                d,
                "Setting",
                BufferUsages::VERTEX,
                bytemuck::cast_slice(&set.0),
            ),
            still_count: set.0.len() as u32,
            figures: std::array::from_fn(|i| Cast::new(d, &models[i])),
            models,
            spear: Cast::new(d, &assets::spear()),
            pigs: assets::pigs().map(|m| Cast::new(d, &m)),
            stones: assets::stones().map(|m| Cast::new(d, &m)),
            near: Default::default(),
            shadow_only: vec![],
            ring: Default::default(),
            all: vec![],
            spears: vec![],
            crowd,
            bones,
            lamps,
            holes,
            emitters,
            particles: gpu::buffer(d, "Particles", 4 * PARTICLES as u64, BufferUsages::VERTEX),
            world,
            image,
            smooth: sampler(AddressMode::ClampToEdge),
            plates: None,
            letters: gpu::buffer(d, "Marks", LETTERS, BufferUsages::VERTEX),
            marks: Marks::default(),
            show: Show::default(),
            calm: false,
            mesh: Mesh::default(),
        }
    }

    pub fn draw(&mut self, desk: &mut Desk<'_>, d: &Duel, view: View) {
        self.show.see(d);
        let mut camera = camera(d, view);
        if !self.calm {
            let k = if view == View::Wide { 1.6 } else { 1. };
            let shake = self.show.shake(d) * k;
            camera.eye += shake;
            camera.target += shake * 0.3;
        }
        let q = desk.queue;

        let mut bones = vec![];
        let mut hands = [Vec3::ZERO; 2];
        let mut spears = vec![];
        self.spears.clear();
        for i in 0..2 {
            let me = &d.who[i];
            let pose = &self.show.bodies[i].pose;
            let point = match me.act {
                Act::Count { .. } => {
                    let ahead = me.at + me.face * 3.;
                    Some(vec3(ahead.x, 6.5, ahead.y))
                }
                Act::Cast { .. } | Act::Loose { .. } => Some(d.who[1 - i].pos() + Vec3::Y * 1.3),
                // Raised arms hold it upright.
                _ if pose.fore[0].y > 0.6 => Some(me.pos() + Vec3::Y * 40.),
                _ => None,
            };
            let m = body::frame(&self.models[i], pose, me.pos(), me.face, point);
            let held = m[body::BONES];
            bones.extend_from_slice(&m);
            // A spear in the hand means a cast is ready.
            let armed = me.cast_rest == 0 || matches!(me.act, Act::Cast { t } if t < CAST_WINDUP);
            hands[i] = held.transform_point3(if armed { Vec3::Z * 0.5 } else { Vec3::ZERO });
            if armed {
                self.spears.push(2 + i as u32);
            }
            spears.push(held);
        }
        for (n, s) in d.sticks.iter().take((SPEARS - 2) / 2).enumerate() {
            let dir = vec3(s.dir.x, 0., s.dir.y);
            let spin = glam::Quat::from_axis_angle(dir, s.t as f32 * 0.5);
            let point = spin * glam::Quat::from_rotation_arc(Vec3::Z, dir);
            let slot = 2 + 2 * n + s.owner;
            spears.resize(spears.len().max(slot + 1), Mat4::IDENTITY);
            spears[slot] = Mat4::from_scale_rotation_translation(
                Vec3::splat(body::SPEAR),
                point,
                vec3(s.at.x, 1.15, s.at.y) - dir * 0.4,
            );
            self.spears.push(2 + slot as u32);
        }
        bones.extend(spears);
        q.write_buffer(&self.bones, 0, bytemuck::cast_slice(&bones));

        place(d, view, camera.eye, &mut self.near);
        // Keep every shadow caster. Only the colour pass can omit pigs
        // outside the shaken lens, even when the two views face away.
        let aspect = desk.size[0] as f32 / desk.size[1].max(1) as f32;
        let matrix = clip().matrix(camera, aspect, 0., false);
        let side = [matrix.row(0), -matrix.row(0), matrix.row(1), -matrix.row(1)].map(|v| {
            let plane = matrix.row(3) + v;
            plane / plane.truncate().length()
        });
        self.shadow_only.clear();
        for group in &mut self.near {
            group.retain(|p| {
                let center = Vec3::from(p.at).extend(1.);
                // Space for the extended trot, lifted ears and stare pose.
                let visible = side.iter().all(|plane| plane.dot(center) >= -1.5 * p.size);
                if !visible {
                    self.shadow_only.push(*p);
                }
                visible
            });
        }
        stones(d, &mut self.ring);
        self.all.clear();
        for list in self
            .near
            .iter()
            .chain([&self.shadow_only])
            .chain(&self.ring)
        {
            self.all.extend_from_slice(list);
        }
        q.write_buffer(&self.crowd, 0, bytemuck::cast_slice(&self.all));

        self.show.light(d, camera.eye, &d.herd.hollows, hands);
        let mut lamps = [Lamp::default(); LAMPS];
        lamps[..self.show.lamps.len()].copy_from_slice(&self.show.lamps);
        q.write_buffer(&self.lamps, 0, bytemuck::cast_slice(&lamps));
        q.write_buffer(&self.emitters, 0, bytemuck::cast_slice(&self.show.emitters));
        q.write_buffer(
            &self.particles,
            0,
            bytemuck::cast_slice(&self.show.particles),
        );
        let mut holes = [[0f32; 4]; HOLES];
        for (to, h) in holes
            .iter_mut()
            .zip(d.herd.hollows.iter().filter(|h| h.edge() > 0.12))
        {
            *to = [h.at.x, 0., h.at.y, h.edge()];
        }
        q.write_buffer(&self.holes, 0, bytemuck::cast_slice(&holes));

        self.marks.lay(d, view, camera, desk.size);
        q.write_buffer(&self.letters, 0, bytemuck::cast_slice(&self.marks.lines));
        let mut e = desk.device.create_command_encoder(&Default::default());
        desk.renderer.clip[0] = Some(clip());
        desk.renderer.prepare_with_shadow(
            desk.device,
            q,
            &mut e,
            &self.mesh,
            Sun {
                direction: vec3(-0.45, 0.62, 0.62).normalize(),
                time: d.time(),
                speed: 0.,
                shaft: [0.; 4],
                bend: Default::default(),
            },
            Some(ShadowVolume {
                center: vec3(0., -1., 0.),
                half: vec3(15., 15., 24.),
            }),
        );
        assert!(desk.renderer.compose_layered(
            desk.device,
            q,
            &mut e,
            desk.target,
            desk.size,
            None,
            Composition::Single {
                camera,
                original: false
            },
            ViewRole::Primary,
            &mut [self]
        ));
        q.submit([e.finish()]);
    }
    fn pig_count(&self) -> u32 {
        self.near.iter().map(|n| n.len() as u32).sum::<u32>() + self.shadow_only.len() as u32
    }
    fn solids(&self, p: &mut RenderPass<'_>) {
        p.set_vertex_buffer(0, self.still.slice(..));
        p.draw(0..self.still_count, 0..1);
    }
    fn people(&self, p: &mut RenderPass<'_>) {
        for i in 0..2 {
            self.figures[i].draw(p, i as u32..i as u32 + 1);
        }
        for &i in &self.spears {
            self.spear.draw(p, i..i + 1);
        }
    }
    fn stones(&self, p: &mut RenderPass<'_>) {
        let mut at = self.pig_count();
        for (cast, list) in self.stones.iter().zip(&self.ring) {
            let end = at + list.len() as u32;
            cast.draw(p, at..end);
            at = end;
        }
    }
    fn plates(&mut self, d: &Device, size: [u32; 2]) {
        if self.plates.as_ref().is_some_and(|p| p.size == size) {
            return;
        }
        let make = |label, size, mips| {
            gpu::image(d, label, size, 1, mips, TextureUsages::RENDER_ATTACHMENT)
        };
        let half = size.map(|x| (x / 2).max(1));
        // Tiny windows can't be halved six times.
        let steps = STEPS.min(half[0].max(half[1]).ilog2() + 1);
        let halo = make("Halo", half, steps);
        self.plates = Some(Plates {
            size,
            lit: make("Lit", size, 1),
            steps: (0..steps)
                .map(|n| gpu::slice(&halo.texture, 0, n))
                .collect(),
        });
    }
}
impl Layer for Scene {
    fn fills_sky(&self) -> bool {
        true
    }
    fn shadow(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.frame, &[]);
        p.set_bind_group(1, &self.world, &[]);
        p.set_pipeline(&self.pipes.solid_sun);
        self.solids(p);
        p.set_pipeline(&self.pipes.herd_sun);
        self.pigs[2].draw(p, 0..self.pig_count());
        p.set_pipeline(&self.pipes.body_sun);
        self.people(p);
        p.set_pipeline(&self.pipes.stand_sun);
        self.stones(p);
    }
    fn world(&self, l: &Lens<'_>, p: &mut RenderPass<'_>) {
        p.set_bind_group(0, l.lit, &[]);
        p.set_bind_group(1, &self.world, &[]);
        p.set_pipeline(&self.pipes.body);
        self.people(p);
        p.set_pipeline(&self.pipes.herd);
        let mut at = 0;
        for (cast, list) in self.pigs.iter().zip(&self.near) {
            let end = at + list.len() as u32;
            cast.draw(p, at..end);
            at = end;
        }
        p.set_pipeline(&self.pipes.stand);
        self.stones(p);
        p.set_pipeline(&self.pipes.solid);
        self.solids(p);
        p.set_pipeline(&self.pipes.grass);
        p.draw(0..9, 0..GRASS);
        p.set_pipeline(&self.pipes.sky);
        p.draw(0..3, 0..1);
    }
    fn resolver(&mut self) -> Option<&mut dyn Resolve> {
        Some(self)
    }
}

impl Resolve for Scene {
    fn display_linear_output(&self) -> bool {
        true
    }
    fn resolve(
        &mut self,
        l: &Lens<'_>,
        e: &mut LayerEncoder<'_>,
        source: &TextureView,
        target: &TextureView,
    ) {
        self.plates(l.device, l.size);
        let plates = self.plates.as_ref().unwrap();
        let read = |plate: &TextureView, halo: &TextureView| {
            gpu::group(
                l.device,
                &self.image,
                &[
                    (0, gpu::view(plate)),
                    (1, gpu::view(halo)),
                    (2, BindingResource::Sampler(&self.smooth)),
                ],
            )
        };
        let start = |p: &mut RenderPass<'_>, from: &BindGroup| {
            p.set_bind_group(0, l.lit, &[]);
            p.set_bind_group(1, &self.world, &[]);
            p.set_bind_group(2, from, &[]);
        };
        {
            // The world's alpha is one over distance, so fire can fade into it.
            let from = read(source, source);
            let mut p = e.draw("Air and fire", &plates.lit.view, Some(Color::TRANSPARENT));
            start(&mut p, &from);
            p.set_pipeline(&self.pipes.air);
            p.draw(0..3, 0..1);
            p.set_pipeline(&self.pipes.burn);
            p.set_vertex_buffer(0, self.particles.slice(..));
            p.draw(0..6, 0..self.show.particles.len() as u32);
        }
        let steps = &plates.steps;
        for n in 0..steps.len() {
            let from = if n == 0 {
                &plates.lit.view
            } else {
                &steps[n - 1]
            };
            let from = read(from, from);
            let mut p = e.draw("Halo down", &steps[n], Some(Color::TRANSPARENT));
            start(&mut p, &from);
            p.set_pipeline(&self.pipes.shrink);
            p.draw(0..3, 0..1);
        }
        for n in (1..steps.len()).rev() {
            let from = read(&steps[n], &steps[n]);
            let mut p = e.draw("Halo up", &steps[n - 1], None);
            start(&mut p, &from);
            p.set_pipeline(&self.pipes.spread);
            p.draw(0..3, 0..1);
        }
        let from = read(&plates.lit.view, &steps[0]);
        let mut p = e.draw("Finish", target, Some(Color::TRANSPARENT));
        start(&mut p, &from);
        p.set_pipeline(&self.pipes.finish);
        p.draw(0..3, 0..1);
        p.set_pipeline(&self.pipes.pen);
        p.set_vertex_buffer(0, self.letters.slice(..));
        p.draw(0..6, 0..self.marks.lines.len() as u32);
    }
}
