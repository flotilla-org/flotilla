//! Named producers share a solver and mesh, but never a memory or annotation slot.
use super::{Input, Mesh, Module, Output, Pool, Publications, Recipe, SurfaceFrame, World};
use prism_core::instances::{InstanceId, Instances};
use std::mem::swap;

/// Per-observation overrides. The clock and terrain always belong to the world.
#[derive(Default, Clone, Copy)]
pub struct Drive {
    /// Channels 1 through 7. None inherits the corresponding host channel.
    pub channels: [Option<f32>; 7],
    pub fingers: Option<[Option<[f32; 2]>; 2]>,
}

impl Drive {
    fn route<'a>(&self, input: &Input<'a>) -> Input<'a> {
        let mut state = input.state;
        for (dst, src) in state[1..].iter_mut().zip(self.channels) {
            if let Some(value) = src {
                *dst = value;
            }
        }
        Input {
            ground: super::Ground { ..input.ground },
            state,
            fingers: self.fingers.unwrap_or(input.fingers),
        }
    }
}

pub(super) struct Behaviour {
    recipe: &'static Recipe,
    module: &'static Module,
    drive: Drive,
    memory: Publications,
    published: Publications,
}

#[derive(Default)]
pub(super) struct Cast(Instances<Behaviour>);

impl World {
    /// Append to the selected recipe, after its shared modules. A name belongs
    /// to this world. Removing a producer leaves its physical wake to decay.
    pub fn mount_behaviour(
        &mut self,
        recipe: &'static Recipe,
        name: &str,
        module: &'static Module,
    ) -> Result<InstanceId, &'static str> {
        self.cast.0.mount(
            name,
            Behaviour {
                recipe,
                module,
                drive: Drive::default(),
                memory: Publications::default(),
                published: Publications::default(),
            },
        )
    }

    pub fn behaviour(&self, name: &str) -> Option<InstanceId> {
        self.cast.0.resolve(name)
    }

    pub fn drive(&mut self, id: InstanceId) -> Option<&mut Drive> {
        Some(&mut self.cast.0.get_mut(id)?.drive)
    }

    pub fn observations(&self, id: InstanceId) -> Option<&Publications> {
        Some(&self.cast.0.get(id)?.published)
    }

    pub fn unmount_behaviour(&mut self, id: InstanceId) -> bool {
        self.cast.0.remove(id).is_some()
    }
}

#[derive(Default)]
pub(crate) struct Archive {
    pub(super) root: Publications,
    named: Vec<(InstanceId, Publications)>,
}

impl Archive {
    pub(super) fn hold(&mut self, source: &Self) {
        self.root.hold(&source.root);
        self.named.truncate(source.named.len());
        for (i, (id, notes)) in source.named.iter().enumerate() {
            self.slot(i, *id).hold(notes);
        }
    }

    fn slot(&mut self, index: usize, id: InstanceId) -> &mut Publications {
        if self.named.len() == index {
            self.named.push((id, Publications::default()));
        }
        let slot = &mut self.named[index];
        slot.0 = id;
        &mut slot.1
    }

    pub(super) fn notes(&self, scope: Option<InstanceId>) -> &Publications {
        let Some(id) = scope else { return &self.root };
        static EMPTY: Publications = Publications::empty();
        self.named
            .iter()
            .find(|n| n.0 == id)
            .map_or(&EMPTY, |n| &n.1)
    }
}

impl Cast {
    pub(super) fn reset(&mut self) {
        for (_, b) in self.0.entries_mut() {
            b.memory.reset();
        }
    }

    pub(super) fn produce(
        &mut self,
        recipe: &Recipe,
        input: &Input,
        out: &mut Output,
        archive: &mut Archive,
    ) {
        let mut n = 0;
        for (id, b) in self.0.entries_mut() {
            b.published.reset();
            if !std::ptr::eq(b.recipe, recipe) {
                continue;
            }
            let Some(run) = b.module.produce else {
                continue;
            };
            let notes = archive.slot(n, id);
            n += 1;
            notes.reset();
            swap(&mut out.memory, &mut b.memory);
            swap(&mut out.published, &mut b.published);
            swap(&mut out.annotations, notes);
            run(&b.drive.route(input), out);
            swap(&mut out.annotations, notes);
            swap(&mut out.published, &mut b.published);
            swap(&mut out.memory, &mut b.memory);
        }
        archive.named.truncate(n);
    }

    pub(super) fn geometry(&self, recipe: &Recipe, input: &Input, mesh: &mut Mesh) {
        for b in self.0.iter().filter(|b| std::ptr::eq(b.recipe, recipe)) {
            if let Some(build) = b.module.geometry {
                build(&b.drive.route(input), &b.published, mesh);
            }
        }
    }

    pub(super) fn receive(&self, recipe: &Recipe, pool: &Pool, mesh: &mut Mesh) {
        for b in self.0.iter().filter(|b| std::ptr::eq(b.recipe, recipe)) {
            if let Some(receive) = b.module.receive {
                receive(pool, mesh);
            }
        }
    }

    pub(super) fn effects(&mut self, recipe: &Recipe, frame: &SurfaceFrame, mesh: &mut Mesh) {
        for (id, b) in self.0.entries_mut() {
            if !std::ptr::eq(b.recipe, recipe) {
                continue;
            }
            if let Some(effect) = b.module.effect {
                effect(
                    &SurfaceFrame {
                        scope: Some(id),
                        ..*frame
                    },
                    mesh,
                );
            }
        }
    }
}
