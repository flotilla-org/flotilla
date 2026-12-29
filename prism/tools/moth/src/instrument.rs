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
        self.emerging.retain(|id, _| self.layout.contains_key(id));
        for &id in self.layout.keys() {
            if !before.contains_key(&id) {
                self.emerging.insert(id, 0.);
            }
        }
        if p != a {
            path.push(p);
        }
        self.refresh();
    }
    pub fn undo(&mut self) {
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
        match f {
            52 => self.begin(vec2(6., 3.55), 0.91, true),
            53..=81 => self.extend(vec2(6., 3.55) - vec2(0.082, 0.041) * (f - 52) as f32),
            96 => self.undo(),
            106 => self.begin(vec2(3.86, -3.6), 0.99, false),
            107..=140 => {
                let a = (f - 106) as f32 * 0.102;
                self.extend(vec2(
                    4.93 - 1.07 * a.cos(),
                    -3.6 + 0.96 * a.sin() + a * 0.56,
                ))
            }
            159 => self.undo(),
            _ => {}
        }
        self.tick(1. / 24.);
    }
}
