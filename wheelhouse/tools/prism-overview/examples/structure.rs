//! Probe the native grouping policy with the Presentations prototype's parent paths.
use serde_json::json;
use std::io;
use wheelhouse_core::{
    overview::{logical_layout, OverviewEntry, OverviewStep},
    presentation::Presented,
    EntityRef, PlacementKey, WorkspaceId,
};

fn main() {
    type Path = Vec<(String, String, String)>;
    let paths: Vec<Path> = serde_json::from_reader(io::stdin()).unwrap();
    let entries: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let path = path
                .iter()
                .map(|(id, kind, label)| {
                    let entity = EntityRef::new("prototype", kind, id.clone());
                    OverviewStep { key: PlacementKey::Subject(entity.clone()), entity, label: label.clone() }
                })
                .collect();
            OverviewEntry {
                section: "Projects".into(),
                path,
                unplaced: false,
                workspace_id: WorkspaceId::from_bytes((index as u128 + 1).to_le_bytes()),
                presented: Presented::default(),
            }
        })
        .collect();
    let layout = logical_layout(&entries, &[], None, &Default::default());
    for g in layout.groups {
        for c in g.clusters {
            let ids: Vec<_> = c
                .tiles
                .iter()
                .map(|t| {
                    let index = u128::from_le_bytes(t.workspace_id.to_bytes()) as usize - 1;
                    &paths[index].last().unwrap().0
                })
                .collect();
            println!("{}", json!([g.heading, c.label, ids]));
        }
    }
}
