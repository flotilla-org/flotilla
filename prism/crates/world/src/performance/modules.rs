//! Group the stages of one independently selectable behaviour. A world runs
//! all producers, solves once, then dispatches the visual phases in order.
use super::{Component, Input, Mesh, Receiver, Recipe, SurfaceEffect, World};

#[derive(Clone, Copy)]
pub struct Module {
    pub id: &'static str,
    pub produce: Option<Component>,
    /// Build only visible geometry from this instance's observation.
    pub geometry: Option<fn(&Input, &super::Publications, &mut Mesh)>,
    pub receive: Option<Receiver>,
    pub effect: Option<SurfaceEffect>,
}

impl Module {
    pub const fn new(id: &'static str) -> Self {
        Self {
            id,
            produce: None,
            geometry: None,
            receive: None,
            effect: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Selection {
    overrides: Vec<(&'static Recipe, Vec<&'static Module>)>,
}

impl Selection {
    pub(super) fn for_recipe(&self, recipe: &'static Recipe) -> &[&'static Module] {
        self.overrides
            .iter()
            .find(|(r, _)| std::ptr::eq(*r, recipe))
            .map_or(recipe.modules, |(_, selected)| selected.as_slice())
    }
}

impl World {
    /// Replace one recipe's local selection between ticks. Pass its original
    /// modules to restore defaults. Invalid edits leave the running cast intact.
    /// Producer changes invalidate contacts. Lens and effect changes do not.
    pub fn select(
        &mut self,
        recipe: &'static Recipe,
        next: &[&'static Module],
    ) -> Result<(), &'static str> {
        for (i, module) in next.iter().enumerate() {
            if module.id.is_empty() || next[..i].iter().any(|m| m.id == module.id) {
                return Err("empty or duplicate Prism module ID");
            }
        }
        let previous = self.selection.for_recipe(recipe);
        let producer = |m: &&'static Module| m.produce.map(|_| std::ptr::from_ref(*m));
        let same = |(a, b): (&&Module, &&Module)| std::ptr::eq(*a, *b);
        if previous.len() == next.len() && previous.iter().zip(next).all(same) {
            return Ok(());
        }
        let changed = previous
            .iter()
            .filter_map(producer)
            .ne(next.iter().filter_map(producer));
        if changed && self.recipe.is_some_and(|r| std::ptr::eq(r, recipe)) {
            self.recipe = None;
        }
        self.selection
            .overrides
            .retain(|(r, _)| !std::ptr::eq(*r, recipe));
        if next.len() != recipe.modules.len() || !recipe.modules.iter().zip(next).all(same) {
            self.selection.overrides.push((recipe, next.to_vec()));
        }
        Ok(())
    }
}
