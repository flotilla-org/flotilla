//! Stable object paths, parent-first evaluation and reusable frame storage.
//! The adapter owns asset handles, coordinate units and the meaning of a driver.
use glam::Mat4;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Id(usize);

#[derive(Default, Clone)]
pub struct Layout {
    names: HashMap<String, Id>,
    parents: Vec<Option<Id>>,
}

impl Layout {
    /// Parents must already exist. A failed insert leaves the dense order intact.
    pub fn add(&mut self, name: &str, parent: Option<&str>) -> Result<Id, String> {
        if name.is_empty() || self.names.contains_key(name) {
            return Err(format!("invalid or duplicate object {name}"));
        }
        let parent = parent
            .map(|key| self.id(key).ok_or_else(|| format!("missing parent {key}")))
            .transpose()?;
        let id = Id(self.parents.len());
        self.names.insert(name.into(), id);
        self.parents.push(parent);
        Ok(id)
    }

    pub fn id(&self, name: &str) -> Option<Id> {
        self.names.get(name).copied()
    }
    pub fn parent(&self, id: Id) -> Option<Id> {
        self.parents.get(id.0).copied().flatten()
    }
    pub fn objects(&self) -> impl Iterator<Item = (&str, Id)> {
        self.names.iter().map(|(name, id)| (name.as_str(), *id))
    }
}

/// World overrides are absolute. A detached part must not inherit a second
/// translation when a renderer stages an exploded assembly.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub local: Mat4,
    pub absolute: Option<Mat4>,
    pub visible: bool,
    pub driver: Option<f64>,
    pub emission: Option<f32>,
}
impl Default for Pose {
    fn default() -> Self {
        Self {
            local: Mat4::IDENTITY,
            absolute: None,
            visible: true,
            driver: None,
            emission: None,
        }
    }
}

#[derive(Default)]
pub struct Frame {
    world: Vec<Mat4>,
    visible: Vec<bool>,
    drivers: Vec<Option<f64>>,
    emission: Vec<f32>,
}

impl Frame {
    /// The same indices serve every column. Retain capacity between ticks.
    pub fn resolve(&mut self, layout: &Layout, mut pose: impl FnMut(usize) -> Pose) {
        self.world.clear();
        self.visible.clear();
        self.drivers.clear();
        self.emission.clear();
        for (i, parent) in layout.parents.iter().enumerate() {
            let p = pose(i);
            let m = p
                .absolute
                .unwrap_or_else(|| parent.map_or(p.local, |id| self.world[id.0] * p.local));
            self.world.push(m);
            self.visible
                .push(p.visible && parent.is_none_or(|id| self.visible[id.0]));
            self.drivers.push(p.driver);
            self.emission.push(p.emission.unwrap_or(-1.));
        }
    }
    pub fn world(&self, id: Id) -> Option<Mat4> {
        self.world.get(id.0).copied()
    }
    pub fn visible(&self, id: Id) -> bool {
        self.visible.get(id.0).copied().unwrap_or(false)
    }
    pub fn driver(&self, id: Id) -> Option<f64> {
        self.drivers.get(id.0).copied().flatten()
    }
    pub fn emission(&self, id: Id) -> Option<f32> {
        self.emission.get(id.0).copied().filter(|x| *x >= 0.)
    }
    pub fn transforms(&self) -> &[Mat4] {
        &self.world
    }
    /// Negative means no emission override. Zero explicitly extinguishes a light.
    pub fn emissions(&self) -> &[f32] {
        &self.emission
    }
    pub fn visibility(&self) -> &[bool] {
        &self.visible
    }
    pub fn drivers(&self) -> &[Option<f64>] {
        &self.drivers
    }
}

#[test]
fn workspace_hierarchy_and_detached_overlay() {
    use glam::Vec3;
    let mut layout = Layout::default();
    let desk = layout.add("desk", None).unwrap();
    let monitor = layout.add("display", Some("desk")).unwrap();
    let window = layout.add("document", Some("display")).unwrap();
    assert_eq!(layout.parent(window), Some(monitor));
    assert_eq!(layout.parent(monitor), Some(desk));
    assert!(layout.add("document", None).is_err());
    assert!(layout.add("panel", Some("missing")).is_err());
    let mut data = Frame::default();
    data.resolve(&layout, |i| Pose {
        local: Mat4::from_translation(Vec3::X * (i + 1) as f32),
        driver: Some(0.2),
        emission: Some(0.),
        ..Default::default()
    });
    assert_eq!(data.world(window).unwrap().w_axis.x, 6.);
    assert_eq!(data.emission(window), Some(0.));
    data.resolve(&layout, |i| Pose {
        absolute: (i == 2).then_some(Mat4::IDENTITY),
        visible: i != 1,
        ..Default::default()
    });
    assert!(!data.visible(window));
    assert_eq!(data.world(window), Some(Mat4::IDENTITY));
    assert_eq!(data.driver(window), None);
    assert_eq!(data.emission(window), None);
}
