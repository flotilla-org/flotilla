//! Inject the HTML prototype's paths at the isolated benchmark's overview input.
use std::env;
use wheelhouse_core::{
    overview::{OverviewEntry, OverviewStep, OverviewWindow},
    EntityRef, PlacementKey,
};

pub(super) fn apply(entries: &mut [OverviewEntry]) -> Result<Vec<String>, String> {
    if entries.len() != 32 || !env::args_os().any(|s| s == "--overview_benchmark_count:32") {
        return Ok(vec![]);
    }
    let Ok(data) = env::var("WH_PROTOTYPE_FLEET") else { return Ok(vec![]) };
    type Row = (Vec<String>, String, bool);
    let rows: Vec<Row> = serde_json::from_str(&data).map_err(|e| e.to_string())?;
    if rows.len() != entries.len() {
        return Err("prototype and benchmark workspace counts differ".into());
    }
    let mut closed = vec![];
    for (entry, (path, status, collapse)) in entries.iter_mut().zip(rows) {
        if !(1..=3).contains(&path.len()) {
            return Err("expected project / convoy / vessel".into());
        }
        if collapse {
            closed.push(path.last().unwrap().clone());
        }
        entry.section = "Projects".into();
        entry.unplaced = false;
        entry.presented.attention = status == "fail";
        entry.presented.status = Some(status);
        entry.path = path
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let entity = EntityRef::new("fleet", ["project", "convoy", "vessel"][i], path[..=i].join("/"));
                OverviewStep { key: PlacementKey::Subject(entity.clone()), entity, label: label.clone() }
            })
            .collect();
    }
    Ok(closed)
}

pub(super) fn collapse(window: &mut OverviewWindow, closed: &[String], now: f64) {
    for name in closed {
        let target = window
            .layout()
            .groups
            .iter()
            .enumerate()
            .find_map(|(g, group)| group.clusters.iter().position(|c| c.label == *name && !c.collapsed && !c.current).map(|c| (g, c)));
        if let Some((g, c)) = target {
            window.toggle_cluster(g, c, now);
        }
    }
}
