//! The debug table of workspace subjects (wheelhouse#975): a row per
//! subject, following the source's deltas, and nothing read while nothing
//! changed.
use binnacle_core::{Axis, Viewport};
use binnacle_group::items::ItemSource;
use std::collections::BTreeSet;
use wheelhouse_core::{EntityRef, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate, Sidebar};
use wheelhouse_tables::{Metrics, Table};

const METRICS: Metrics = Metrics { line: 20.0, digit: 8.0 };

fn label(sidebar: &mut Sidebar, id: &str, label: Option<&str>) {
    let update = |value| MetadataValueUpdate { value, ttl_ms: None, precedence: None, ordinal: None };
    let mut patch = MetadataPatch {
        target: MetadataTarget::Entity(EntityRef::new("test", "convoy", id)),
        source_id: "fixture".into(),
        set: Default::default(),
        unset: vec![],
    };
    match label {
        Some(label) => {
            patch.set.insert("display.label".into(), update(MetadataValue::Text(label.into())));
        }
        None => patch.unset.push("display.label".into()),
    }
    sidebar.apply(0, "test", [patch]).unwrap();
}

/// The labels the table shows, by its cells.
fn labels(table: &mut Table, grid: &mut binnacle_core::Grid) -> BTreeSet<String> {
    for _ in 0..3 {
        table.pump(grid, |_| {});
        table.fill(grid, Viewport::new(4000.0, 4000.0));
    }
    let snapshot = grid.snapshot();
    let label_col = (0..snapshot.count(Axis::Cols)).find(|&c| table.header(Axis::Cols, binnacle_core::Key(c), c) == "label").unwrap();
    let rows: Vec<_> = snapshot.strip(Axis::Rows).iter().filter_map(|r| r.key).collect();
    rows.into_iter().map(|r| table.cell(r, binnacle_core::Key(label_col)).text).collect()
}

#[test]
fn the_subjects_table_follows_the_subjects() {
    let mut sidebar = Sidebar::new("").unwrap();
    label(&mut sidebar, "project:p/convoy:a", Some("Alpha"));
    let (mut table, mut grid) = Table::from_items(sidebar.subjects().description(), METRICS);
    assert!(table.sync_items(&mut grid, &sidebar.subjects()));
    assert!(labels(&mut table, &mut grid).contains("Alpha"));
    let at = table.revision();
    assert!(!table.sync_items(&mut grid, &sidebar.subjects()), "nothing changed");
    assert_eq!(table.revision(), at, "nothing to read again");

    label(&mut sidebar, "project:p/convoy:b", Some("Beta"));
    label(&mut sidebar, "project:p/convoy:a", Some("Apex"));
    assert!(table.sync_items(&mut grid, &sidebar.subjects()));
    assert!(table.revision() > at, "a cell's text changed");
    let shown = labels(&mut table, &mut grid);
    assert!(shown.contains("Apex") && shown.contains("Beta") && !shown.contains("Alpha"), "{shown:?}");

    label(&mut sidebar, "project:p/convoy:b", None);
    assert!(table.sync_items(&mut grid, &sidebar.subjects()));
    assert!(!labels(&mut table, &mut grid).contains("Beta"));
    assert_eq!(grid.snapshot().count(Axis::Rows), sidebar.subjects().len() as u64);
}
