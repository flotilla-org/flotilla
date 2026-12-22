//! Local workspaces as the host's own entities (`.workspace`), each placed
//! by its one home, so the sidebar shows them in their groups and projects.
//! See docs/design/drag-model.md, "Sections and groups as data".

use std::collections::BTreeMap;

use crate::{
    lifecycle::EffectiveHome, presentation::system, EntityRef, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate,
    WorkspaceId,
};

/// The source every published workspace fact carries.
pub const SOURCE: &str = "wheelhouse.local";
const LABEL: &str = "display.label";
const POSITION: &str = ".position";
const PROJECT: &str = "flotilla.project";

/// One open local workspace as it is published: its tab's name, its place
/// among the local workspaces in tab order, and its home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    pub name: String,
    pub position: u64,
    pub home: EffectiveHome,
}

fn set(value: MetadataValue) -> MetadataValueUpdate {
    MetadataValueUpdate { value, ttl_ms: None, precedence: None, ordinal: None }
}

fn entity(id: WorkspaceId) -> MetadataTarget {
    MetadataTarget::Entity(EntityRef::new("", system::WORKSPACE, id.to_string()))
}

/// The patch publishing a workspace's entity: its label, position and home
/// (a project, else a group), with the other kind of home unset.
pub fn entity_patch(id: WorkspaceId, published: &Published) -> MetadataPatch {
    let mut facts = BTreeMap::from([
        (LABEL.to_owned(), set(MetadataValue::Text(published.name.as_str().into()))),
        (POSITION.to_owned(), set(MetadataValue::Text(published.position.to_string().into()))),
    ]);
    let unset = match &published.home {
        EffectiveHome::Project(project) => {
            facts.insert(PROJECT.to_owned(), set(MetadataValue::Text(project.as_str().into())));
            system::GROUP
        }
        EffectiveHome::Group(group) => {
            facts.insert(system::GROUP.to_owned(), set(MetadataValue::EntityRefs(vec![EntityRef::local(system::GROUP, group)])));
            PROJECT
        }
    };
    MetadataPatch { target: entity(id), source_id: SOURCE.to_owned(), set: facts, unset: vec![unset.to_owned()] }
}

/// The patch naming a workspace's entity on its tab, so its rows are live
/// there.
pub fn tab_patch(id: WorkspaceId) -> MetadataPatch {
    let facts = BTreeMap::from([
        (system::HOST_KIND.to_owned(), set(MetadataValue::Text(system::WORKSPACE.into()))),
        (system::HOST_ID.to_owned(), set(MetadataValue::Text(id.to_string().into()))),
    ]);
    MetadataPatch { target: MetadataTarget::Tab(id), source_id: SOURCE.to_owned(), set: facts, unset: vec![] }
}

/// The patch retracting a workspace's entity.
pub fn retract_patch(id: WorkspaceId) -> MetadataPatch {
    let unset = [LABEL, POSITION, PROJECT, system::GROUP].map(str::to_owned).to_vec();
    MetadataPatch { target: entity(id), source_id: SOURCE.to_owned(), set: BTreeMap::new(), unset }
}

/// The patches taking what was `sent` to `next`: each new or changed
/// workspace's entity and tab, then each gone one's retraction.
pub fn patches(sent: &BTreeMap<WorkspaceId, Published>, next: &BTreeMap<WorkspaceId, Published>) -> Vec<MetadataPatch> {
    let mut patches = Vec::new();
    for (id, published) in next {
        if sent.get(id) != Some(published) {
            patches.push(entity_patch(*id, published));
            if !sent.contains_key(id) {
                patches.push(tab_patch(*id));
            }
        }
    }
    patches.extend(sent.keys().filter(|id| !next.contains_key(id)).map(|id| retract_patch(*id)));
    patches
}

/// What the host asked to publish under, and what was sent.
#[derive(Debug, Default)]
pub(crate) struct Publisher {
    pub provider: String,
    /// The generations of the tabs, the Lives and the local groups when last
    /// published: nothing is built while they stand.
    pub key: Option<(u64, u64, u64)>,
    pub sent: BTreeMap<WorkspaceId, Published>,
}

#[cfg(test)]
mod tests;
