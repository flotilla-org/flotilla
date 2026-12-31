use crate::{layout::*, shape::*};
use glam::{vec2, Vec2};
use std::collections::BTreeMap;

pub struct Instrument {
    pub wax: Wax,
    pub layout: Layout,
    pub growth: BTreeMap<Id, f32>,
    pub values: BTreeMap<Id, f32>,
    pub routes: [Option<Id>; 3],
    pub selected: Option<Id>,
    pub phase: f32,
    pub bands: glam::Vec3,
    pub time: f32,
    pub revision: u64,
    pub preset: u8,
    history: Vec<Stroke>,
    preview: Vec<Patch>,
    home: Layout,
    emerging: BTreeMap<Id, f32>,
}
impl Instrument {
    pub fn new(n: u8) -> Self {
        let wax = crate::shape::preset(n);
        let layout = fit(&wax);
        let mut s = Self {
            wax,
            layout,
            growth: Default::default(),
            values: Default::default(),
            routes: [None; 3],
            selected: None,
            phase: 0.91,
            bands: glam::Vec3::ZERO,
            time: 0.,
            revision: 1,
            preset: n,
            history: vec![],
            preview: vec![],
            home: Layout::new(),
            emerging: BTreeMap::new(),
        };
        s.routes[0] = s
            .layout
            .iter()
            .filter(|(_, p)| p.kind == Kind::Vertical)
            .max_by_key(|(k, _)| k.3)
            .map(|(&k, _)| k);
        s
    }
    pub fn value(&self, k: Id) -> f32 {
        self.values
            .get(&k)
            .copied()
            .unwrap_or((self.layout[&k].seed % 83 + 9) as f32 / 100.)
    }
    pub fn channel(&self, i: usize) -> f32 {
        self.routes[i]
            .filter(|k| self.layout.contains_key(k))
            .map(|k| self.value(k))
            .unwrap_or([0.31, 0.6, 0.45][i])
    }
    pub fn tick(&mut self, dt: f32) {
        self.phase += dt * (0.16 + 4.5 * self.channel(0));
        self.time += dt;
        self.emerging.retain(|_, age| {
            *age += dt.max(0.);
            *age < Self::RISE
        });
    }
    // One short lift after a refit. An unchanged seat keeps its own age
    // through successive dabs. Flights supply their own absolute poses.
    const RISE: f32 = 0.20;
    pub fn size(&self, id: Id) -> f32 {
        if let Some(&life) = self.growth.get(&id) {
            return life;
        }
        self.emerging.get(&id).map_or(1., |age| {
            let u = age / Self::RISE;
            0.03 + 0.97 * u * u * (3. - 2. * u)
        })
    }
    pub fn pick(&self, p: Vec2) -> Option<Id> {
        self.layout
            .iter()
            .find(|(id, v)| {
                ((v.centre - p).abs() - (v.half - 0.015) * self.size(**id)).max_element() < 0.
            })
            .map(|(&k, _)| k)
    }
    pub fn play(&mut self, k: Id, p: Vec2) {
        let part = self.layout[&k];
        let q = (p - part.centre) / (part.half * self.size(k));
        let v = match part.kind {
            Kind::Vertical => 0.5 + q.y * 0.71,
            Kind::Horizontal => 0.5 + q.x * 0.71,
            Kind::Dial => 0.5 + q.x.atan2(q.y) / 5.,
            Kind::Switch => {
                if self.value(k) > 0.5 {
                    0.
                } else {
                    1.
                }
            }
        };
        self.selected = Some(k);
        self.values.insert(k, v.clamp(0., 1.));
    }
    pub fn bind(&mut self, i: usize) {
        if let Some(k) = self.selected {
            self.routes[i] = Some(k);
        }
    }
    fn refresh(&mut self) {
        self.selected = self.selected.filter(|k| self.layout.contains_key(k));
        self.revision += 1;
    }
    pub fn begin(&mut self, p: Vec2, r: f32, cut: bool) {
        if !self.preview.is_empty() {
            self.preview.clear();
            self.home.clear();
            let before = std::mem::replace(&mut self.layout, fit(&self.wax));
            self.settle(&before);
        }
        self.history.push((vec![p], r, cut));
        self.extend(p);
    }
    pub fn extend(&mut self, p: Vec2) {
        let Some((path, r, cut)) = self.history.last_mut() else {
            return;
        };
        let a = *path.last().unwrap();
        let before = self.layout.clone();
        self.wax.dab(a, p, *r, *cut);
        refit(&mut self.layout, &self.wax, a, p, *r);
        if p != a {
            path.push(p);
        }
        self.settle(&before);
    }
    fn settle(&mut self, before: &Layout) {
        self.emerging.retain(|id, _| self.layout.contains_key(id));
        for &id in self.layout.keys() {
            if !before.contains_key(&id) {
                self.emerging.insert(id, 0.);
            }
        }
        self.refresh();
    }
    pub fn undo(&mut self) {
        self.preview.clear();
        self.home.clear();
        if self.history.pop().is_some() {
            self.wax = crate::shape::preset(self.preset);
            for stroke in &self.history {
                self.wax.apply(stroke);
            }
            self.emerging.clear();
            self.layout = fit(&self.wax);
            self.refresh();
        }
    }
    // Keep one editable stroke in history. If replay is interrupted, the
    // next gesture or ordinary undo sees exactly the currently visible edit.
    fn preview_stroke(&mut self, stroke: Stroke, returning: bool) {
        if self.preview.is_empty() {
            self.home = self.layout.clone();
        }
        let (path, r, cut) = &stroke;
        // Batch neighbouring dabs. Only complete blocks in the common
        // prefix are reusable, including their truncated distance halo.
        const BLOCK: usize = 4;
        let mut keep = 0;
        if !self.preview.is_empty() {
            let (old, radius, cutting) = self.history.pop().unwrap();
            if *r == radius && *cut == cutting {
                keep = old.iter().zip(path).take_while(|(a, b)| a == b).count() / BLOCK;
            }
            for dab in self.preview.drain(keep..).rev() {
                dab.restore(&mut self.wax);
            }
        }
        if *r > 0. && !path.is_empty() {
            let mut last = path[(keep * BLOCK).saturating_sub(1)];
            for chunk in path[keep * BLOCK..].chunks(BLOCK) {
                let lo = chunk.iter().copied().fold(last, Vec2::min);
                let hi = chunk.iter().copied().fold(last, Vec2::max);
                self.preview.push(self.wax.snapshot(lo, hi, *r));
                for &p in chunk {
                    self.wax.dab(last, p, *r, *cut);
                    last = p;
                }
            }
            self.history.push(stroke);
        }
        let next = if self.preview.is_empty() {
            std::mem::take(&mut self.home)
        } else if returning {
            restoring(&self.wax, &self.layout, &self.home)
        } else {
            fit(&self.wax)
        };
        let before = std::mem::replace(&mut self.layout, next);
        self.settle(&before);
    }
    pub const REPLAY_TICKS: usize = 180;
    pub const REPLAY_FPS: usize = 24;
    pub fn demo(&mut self, f: usize) {
        if f < 52 {
            let k = self
                .layout
                .iter()
                .filter(|(_, p)| p.kind == Kind::Vertical && p.centre.x < 0.)
                .max_by_key(|(k, _)| k.3)
                .map(|(&k, _)| k)
                .unwrap();
            let part = self.layout[&k];
            self.play(
                k,
                part.centre + vec2(0., part.half.y * (f as f32 / 38. - 0.65)),
            );
            self.bind(0);
        }
        let edit = match f {
            52..=96 => Some((f - 52, 29, 44, 0.91, true)),
            106..=159 => Some((f - 106, 34, 53, 0.99, false)),
            _ => None,
        };
        if let Some((frame, peak, end, radius, cut)) = edit {
            let progress = if frame <= peak {
                (frame + 1) as f32 / (peak + 1) as f32
            } else {
                (end - frame) as f32 / (end - peak) as f32
            };
            let length = progress * peak as f32;
            let mut path = Vec::with_capacity(peak + 1);
            for i in 0..=length.ceil() as usize {
                let t = (i as f32).min(length);
                let a = t * 0.102;
                path.push(if cut {
                    // Enter from free space so the eraser never punches
                    // an isolated hole before it reaches the outer rim.
                    let start = vec2(6.6, 3.85);
                    let tip = vec2(6., 3.55) - vec2(0.082, 0.041) * peak as f32;
                    start.lerp(tip, t / peak as f32)
                } else {
                    vec2(4.93 - 1.07 * a.cos(), -3.6 + 0.96 * a.sin() + a * 0.56)
                });
            }
            let pressure = ((progress * 3.).min(1.) * std::f32::consts::FRAC_PI_2).sin();
            self.preview_stroke((path, radius * pressure, cut), frame > peak);
        }
        self.tick(1. / Self::REPLAY_FPS as f32);
    }
}
