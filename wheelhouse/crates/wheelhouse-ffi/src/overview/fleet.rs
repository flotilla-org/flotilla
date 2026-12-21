//! Inject the HTML prototype's paths at the isolated benchmark's overview input.
use std::env;
use wheelhouse_core::{
    overview::{OverviewEntry, OverviewStep, OverviewWindow},
    EntityRef, PlacementKey,
};

/// Replay the design's source events once per window. Profile changes and
/// sidebar revisions share the same cursor. A late frame coalesces updates.
#[derive(Default)]
pub(crate) struct Activity {
    facts: Vec<wheelhouse_core::overview::Facts>,
    start_ms: f64,
    // The optional benchmark driver can release a batch independently of
    // the presentation clock. Never poll the filesystem on normal frames.
    move_gate: Option<std::path::PathBuf>,
    moves: std::collections::VecDeque<(u64, String, Option<String>)>,
    pending: std::collections::VecDeque<(u64, String, String)>,
}

impl Activity {
    pub(super) fn advance(&mut self, now_ms: f64) -> bool {
        let mut changed = false;
        while self.pending.front().is_some_and(|(ms, _, _)| now_ms - self.start_ms >= *ms as f64) {
            let (_, id, status) = self.pending.pop_front().unwrap();
            if let Some(f) = self.facts.iter_mut().find(|f| f.id == id) {
                changed |= f.status != status;
                f.status = status;
            }
        }
        if let Some(gate) = &self.move_gate {
            if !gate.is_file() {
                return changed;
            }
            self.move_gate = None;
        }
        while self.moves.front().is_some_and(|(ms, _, _)| now_ms - self.start_ms >= *ms as f64) {
            let (_, id, convoy) = self.moves.pop_front().unwrap();
            if let Some(f) = self.facts.iter_mut().find(|f| f.id == id) {
                changed |= f.convoy != convoy;
                f.convoy = convoy;
            }
        }
        changed
    }
}

pub(super) fn apply(
    window: &mut OverviewWindow,
    entries: &mut [OverviewEntry],
    activity: &mut Activity,
    now_ms: f64,
) -> Result<Vec<String>, String> {
    if entries.len() == 111 && env::args_os().any(|s| s == "--overview_benchmark_count:111") {
        if activity.facts.is_empty() {
            let data = env::var("WH_FOURTH_SOURCE").map_err(|e| e.to_string())?;
            if let Ok(events) = env::var("WH_FOURTH_UPDATES") {
                activity.pending = serde_json::from_str(&events).map_err(|e| e.to_string())?;
            }
            if let Ok(moves) = env::var("WH_FOURTH_MOVES") {
                activity.move_gate = env::var_os("WH_FOURTH_MOVE_GATE").map(Into::into);
                activity.moves = serde_json::from_str(&moves).map_err(|e| e.to_string())?;
            }
            activity.facts = serde_json::from_str(&data).map_err(|e| e.to_string())?;
            activity.start_ms = now_ms;
        }
        let facts = &activity.facts;
        if facts.len() != entries.len() {
            return Err("fixture size mismatch".into());
        }
        for (entry, f) in entries.iter_mut().zip(facts) {
            let entity = EntityRef::new("fleet", &f.kind, &f.id);
            entry.path = vec![OverviewStep { key: PlacementKey::Subject(entity.clone()), entity, label: f.title.clone() }];
            entry.section = "Fleet".into();
            entry.unplaced = false;
            entry.presented.attention = matches!(f.status.as_str(), "waiting" | "failed");
            entry.presented.status = Some(f.status.clone());
        }
        window.set_facts(facts.clone());
        return Ok(vec![]);
    }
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
