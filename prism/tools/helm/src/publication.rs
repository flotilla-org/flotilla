//! Local worker proof. The producer never receives a camera, a device or a world.
mod feed;
pub(super) mod pool;
use super::*;
use glam::Mat4;
use prism_panels::MountedPanel;
use prism_world::Assembly;
use std::sync::{mpsc::sync_channel, Arc};

pub(super) fn attach(worker: &mut Option<Snapshot>, mount: Mount, mesh: &mut Mesh, frame: &Frame) {
    if let Some(snapshot) = worker {
        snapshot.refresh(frame.clone());
        snapshot.on_ship(mesh, mount);
    } else {
        mount.attach(mesh, frame);
    }
}

pub(super) fn detach(worker: &Option<Snapshot>, mesh: &mut Mesh) {
    if worker.is_some() && mesh.assemblies.resolve("published").is_some() {
        remove(mesh);
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    panel: MountedPanel,
    frame: Frame,
}

impl Mount {
    fn parent(self) -> Mat4 {
        Mat4::from_translation(self.at) * Mat4::from_mat3(self.axes)
    }
}

impl Snapshot {
    fn new(frame: Frame) -> Self {
        Self {
            panel: MountedPanel::mobile(frame.clone(), Vec3::ZERO, 360. * MM),
            frame,
        }
    }

    pub(super) fn startup() -> Option<std::thread::JoinHandle<Self>> {
        std::env::var_os("HELM_PUBLISH")
            .map(|_| std::thread::spawn(|| Self::new(signal(114).playback())))
    }

    fn refresh(&mut self, frame: Frame) {
        assert!(self.panel.refresh(&frame));
        self.frame = frame;
    }

    fn on_ship(&self, mesh: &mut Mesh, mount: Mount) {
        self.place(mesh, mount.parent());
        mount.guard(mesh, &self.frame);
    }

    fn assembly(&self) -> Assembly {
        Assembly {
            source: self.panel.source().clone(),
            translation: Vec3::ZERO,
            palette: self.panel.poses().to_vec(),
            contacts: Default::default(),
        }
    }
    fn pose(&self, active: &mut Assembly, parent: Mat4) {
        assert!(Arc::ptr_eq(self.panel.source(), &active.source));
        active.palette.clone_from_slice(self.panel.poses());
        for joint in &mut active.palette {
            joint.transform =
                (parent * Mat4::from_cols_array_2d(&joint.transform)).to_cols_array_2d();
        }
    }

    fn place(&self, mesh: &mut Mesh, parent: Mat4) {
        let id = mesh
            .assemblies
            .resolve("published")
            .unwrap_or_else(|| mesh.assemblies.mount("published", self.assembly()).unwrap());
        let active = mesh.assemblies.get_mut(id).unwrap();
        self.pose(active, parent);
        assert!(mesh.set_mounted_materials(id, Some(self.panel.materials())));
    }
}

fn remove(mesh: &mut Mesh) {
    let id = mesh.assemblies.resolve("published").unwrap();
    assert!(mesh.set_mounted_materials(id, None));
    mesh.assemblies.remove(id).unwrap();
}

pub(super) fn verify(
    take: &take::Recording,
    shoot: &mut impl FnMut(&str, &Sea, &[Camera]) -> Vec<Vec<u8>>,
) {
    let worker = {
        let mut ship = Sea::default();
        let mut desk = take::bench();
        let eye = [Camera {
            eye: vec3(0., 1., -0.02),
            target: Vec3::ZERO,
            fov_y: 0.84,
        }];
        let bare = shoot("bare", &desk, &eye);
        let mut held = None;
        let mut receipt = None;
        let mut source = None;
        feed::run(take, |feed| {
            for (name, tick) in [
                ("live", 114),
                ("recorded", 114),
                ("next", 122),
                ("end", 138),
            ] {
                if name == "recorded" {
                    feed.select(feed::Source::Recording);
                }
                let snap = feed.sample(tick);
                assert!(Arc::ptr_eq(
                    source.get_or_insert_with(|| snap.panel.source().clone()),
                    snap.panel.source()
                ));
                let mount = ship.at(tick);
                let cameras = mount.cameras();
                let mesh = &mut ship.world.output.mesh;
                let mark = mesh.geometry_mark();
                snap.on_ship(mesh, mount);
                let count = if tick > 114 { 1 } else { 2 };
                let images = shoot(&format!("ship-{name}"), &ship, &cameras[..count]);
                remove(&mut ship.world.output.mesh);
                ship.world.output.mesh.rewind_geometry(mark);
                snap.place(&mut desk.world.output.mesh, Mat4::IDENTITY);
                let bench = shoot(&format!("bench-{name}"), &desk, &eye);
                if name == "recorded" {
                    let eye = cameras[1].eye;
                    let target = mount.point(
                        snap.frame
                            .anchor("strip-2")
                            .unwrap()
                            .cap_mm(&snap.frame)
                            .unwrap(),
                    );
                    receipt = Some(mount.pick(&snap.frame, 1, eye, target - eye).unwrap());
                    held = Some((snap, images, bench));
                } else if name == "next" {
                    let hit = receipt.as_ref().unwrap();
                    let old = &held.as_ref().unwrap().0.frame;
                    assert_ne!(
                        hit.resolve(&1, old).unwrap().1,
                        hit.resolve(&1, &snap.frame).unwrap().1
                    );
                    assert!(hit.resolve(&2, &snap.frame).is_none());
                }
            }
        });
        // The producer and its mutable state are gone. Use the exact held publication.
        let (snap, images, bench) = held.unwrap();
        let mount = ship.at(114);
        let mesh = &mut ship.world.output.mesh;
        let mark = mesh.geometry_mark();
        snap.on_ship(mesh, mount);
        assert!(shoot("ship-seek", &ship, &mount.cameras()) == images);
        snap.place(&mut desk.world.output.mesh, Mat4::IDENTITY);
        assert!(shoot("bench-seek", &desk, &eye) == bench);
        remove(&mut desk.world.output.mesh);
        assert!(shoot("bench-removed", &desk, &eye) == bare);
        remove(&mut ship.world.output.mesh);
        ship.world.output.mesh.rewind_geometry(mark);
        shoot("ship-removed", &ship, &mount.cameras());
        Arc::downgrade(source.as_ref().unwrap())
    };
    // Host and renderer may cache a resident, but no publication holds it.
    println!("Shared worker geometry, two moving lenses, bench, delayed pick and offline restore passed. Remaining resident refs {}",worker.strong_count());
}
