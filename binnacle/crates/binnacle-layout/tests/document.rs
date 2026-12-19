//! The Layout document: lossless through JSON and CBOR, every part
//! optional; layering part by part; and converting the View Spec to Keys
//! skips the IDs the host does not know while the document keeps them.

mod support;

use binnacle_core::{Key, Searched as KeySearched};
use binnacle_layout::view::{Searched, ViewSpec};
use binnacle_layout::{IdTable, JsonId, Layout, Rungs, Sizes};
use hegel::TestCase;
use hegel::generators as gs;

#[hegel::test(test_cases = 300)]
fn a_layout_round_trips_through_json_and_cbor(tc: TestCase) {
    let layout = support::layout(&tc);
    let json = layout.to_json();
    assert_eq!(Layout::<String, String>::from_json(&json).unwrap(), layout);
    let cbor = layout.to_cbor();
    assert_eq!(Layout::<String, String>::from_cbor(&cbor).unwrap(), layout);
}

#[test]
fn absent_parts_are_left_out_and_numbers_write_as_javascript_does() {
    let layout: Layout<String, String> = Layout {
        bands: Some(binnacle_layout::Bands {
            rows: 24.0,
            cols: -0.0,
        }),
        sizes: Some(Sizes {
            rows: vec![],
            cols: vec![("a".into(), 150.0), ("b".into(), 77.5)],
        }),
        ..Layout::default()
    };
    assert_eq!(
        String::from_utf8(layout.to_json()).unwrap(),
        r#"{"version":3,"sizes":{"rows":[],"cols":[["a",150],["b",77.5]]},"bands":{"rows":24,"cols":0}}"#
    );
}

#[test]
fn version_1_and_2_layouts_read_and_another_version_does_not() {
    let v1 = br#"{"version":1,"pins":{"rows":{"leading":[],"trailing":[]},"cols":{"leading":["a"],"trailing":[]}}}"#;
    let layout = Layout::<String, String>::from_json(v1).unwrap();
    assert_eq!(layout.pins.unwrap().cols.leading, ["a"]);
    let v2 = br#"{"version":2,"order":{"cols":["b","a"]}}"#;
    let layout = Layout::<String, String>::from_json(v2).unwrap();
    assert_eq!(layout.order.unwrap().cols.unwrap(), ["b", "a"]);
    assert_eq!(layout.charts, None);
    // Written as version 3.
    assert_eq!(
        Layout::<String, String>::default().to_json(),
        br#"{"version":3}"#
    );
    for version in ["0", "4", "\"2\""] {
        let doc = format!(r#"{{"version":{version}}}"#);
        assert!(
            Layout::<String, String>::from_json(doc.as_bytes()).is_err(),
            "version {version}"
        );
    }
}

/// The fixture `web/test/layout.test.ts` reads too.
const FIXTURE: &str = include_str!("fixtures/layout.json");

#[test]
fn the_shared_fixture_reads_and_writes_back_byte_for_byte() {
    let layout = Layout::<String, String>::from_json(FIXTURE.as_bytes()).unwrap();
    assert_eq!(
        String::from_utf8(layout.to_json()).unwrap(),
        FIXTURE.trim_end()
    );
}

/// Two size lists with an ID at most once each.
fn distinct_sizes(tc: &TestCase) -> Vec<(String, f64)> {
    let mut sizes = support::sizes(tc);
    let mut seen = Vec::new();
    sizes.retain(|(id, _)| {
        let fresh = !seen.contains(id);
        seen.push(id.clone());
        fresh
    });
    sizes
}

fn size_of(sizes: &[(String, f64)], id: &str) -> Option<f64> {
    sizes.iter().find(|(i, _)| i == id).map(|&(_, s)| s)
}

#[hegel::test(test_cases = 300)]
fn a_part_the_user_sets_replaces_the_defaults_whole_and_an_unset_one_keeps_it(tc: TestCase) {
    let default = support::layout(&tc);
    let user = support::layout(&tc);
    let layered = Layout::layered(default.clone(), user.clone());
    assert_eq!(layered.view, user.view.clone().or(default.view.clone()));
    // The order layers per axis.
    let axis = |l: &Layout<String, String>, rows: bool| {
        (l.order.as_ref()).and_then(|o| if rows { o.rows.clone() } else { o.cols.clone() })
    };
    for rows in [true, false] {
        assert_eq!(
            axis(&layered, rows),
            axis(&user, rows).or(axis(&default, rows)),
            "rows {rows}"
        );
    }
    assert_eq!(
        layered.order.is_none(),
        user.order.is_none() && default.order.is_none()
    );
    assert_eq!(layered.pins, user.pins.clone().or(default.pins.clone()));
    assert_eq!(layered.bands, user.bands.or(default.bands));
    // A user's list of charts replaces the default's, never merged.
    assert_eq!(
        layered.charts,
        user.charts.clone().or(default.charts.clone())
    );
    if user.sizes.is_none() || default.sizes.is_none() {
        assert_eq!(layered.sizes, user.sizes.or(default.sizes));
    }
}

#[hegel::test(test_cases = 300)]
fn sizes_merge_per_id_with_the_users_winning(tc: TestCase) {
    let (under, over) = (distinct_sizes(&tc), distinct_sizes(&tc));
    let sized = |rows: Vec<(String, f64)>| Layout {
        sizes: Some(Sizes { rows, cols: vec![] }),
        ..Layout::default()
    };
    let layered = Layout::<String, String>::layered(sized(under.clone()), sized(over.clone()));
    let merged = layered.sizes.unwrap().rows;
    let mut ids: Vec<&String> = under.iter().chain(&over).map(|(id, _)| id).collect();
    ids.dedup();
    for id in ids {
        let want = size_of(&over, id).or(size_of(&under, id));
        assert_eq!(size_of(&merged, id), want, "{id:?}");
        assert_eq!(
            merged.iter().filter(|(i, _)| i == id).count(),
            1,
            "{id:?} once"
        );
    }
    assert_eq!(merged.len(), {
        let mut all: Vec<&String> = under.iter().chain(&over).map(|(id, _)| id).collect();
        all.sort();
        all.dedup();
        all.len()
    });
    // The default's order holds, the user's new IDs after it.
    let firsts: Vec<&String> = merged.iter().take(under.len()).map(|(id, _)| id).collect();
    assert_eq!(firsts, under.iter().map(|(id, _)| id).collect::<Vec<_>>());
}

/// A table knowing `a` and `b` on both axes, and nothing else.
fn known() -> IdTable<String, String> {
    let named = || [("a".to_owned(), Key(10)), ("b".to_owned(), Key(11))];
    IdTable::new(named(), named())
}

#[hegel::test(test_cases = 300)]
fn converting_to_keys_skips_unknown_ids_and_the_document_keeps_them(tc: TestCase) {
    let view = support::view(&tc);
    let before = view.clone();
    let ids = known();
    let spec = view.keys(&ids);
    let is_known = |k: &Key| *k == Key(10) || *k == Key(11);
    let count = |list: &[String]| list.iter().filter(|id| *id == "a" || *id == "b").count();
    for (part, keyed) in [(&view.rows, &spec.rows), (&view.cols, &spec.cols)] {
        let sort: Vec<String> = part.sort.iter().map(|c| c.id.clone()).collect();
        assert_eq!(keyed.sort.columns().len(), count(&sort));
        assert!(keyed.sort.columns().iter().all(|c| is_known(&c.key)));
        let conditions: Vec<String> = part
            .filter
            .conditions
            .iter()
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(
            keyed.filter.conditions.conditions().len(),
            count(&conditions)
        );
        assert_eq!(keyed.hidden.len(), count(&part.hidden));
        assert!(keyed.hidden.iter().all(is_known));
        if let (Some(q), Some(k)) = (&part.filter.quick, &keyed.filter.quick)
            && let (Searched::Items(items), KeySearched::Keys(keys)) = (&q.searches, &k.searches)
        {
            assert_eq!(keys.len(), count(items));
        }
    }
    if let (Some(g), Some(k)) = (&view.grouping, &spec.grouping) {
        let slicers: Vec<String> = g.slicers.iter().map(|c| c.id.clone()).collect();
        assert_eq!(k.slicers.len(), count(&slicers));
        assert_eq!(k.rows.expand.except.len(), count(&g.row_axis.expand.except));
    }
    // The document is as it was, unknown IDs and all, and so is what it writes.
    assert_eq!(view, before);
    let doc = Layout::<String, String> {
        view: Some(view),
        ..Layout::default()
    };
    let again = Layout::<String, String>::from_json(&doc.to_json()).unwrap();
    assert_eq!(again.view.as_ref(), Some(&before));
    // Back from Keys, the known parts read as the host names them.
    let known_only = ViewSpec::from_keys(&spec, &ids);
    assert_eq!(known_only.keys(&ids), spec);
}

#[test]
fn a_bucketed_level_carries_its_bucket_through_json_and_keys() {
    use binnacle_core::{Bucket, Grouping, Level};
    let mut grouping = Grouping::rows_by(Key(10));
    grouping.row_levels = vec![
        Level::bucketed(Key(10), Bucket::interval("PT1H", "Europe/Paris")),
        Level::field(Key(11)),
    ];
    let spec = binnacle_core::ViewSpec::default().with_grouping(Some(grouping));
    let layout = Layout::<String, String> {
        view: Some(ViewSpec::from_keys(&spec, &known())),
        ..Layout::default()
    };
    let json = String::from_utf8(layout.to_json()).unwrap();
    let written = r#""bucket":{"name":"interval","params":["PT1H","Europe/Paris"]}"#;
    assert_eq!(json.matches(written).count(), 1, "{json}");
    assert_eq!(
        json.matches("bucket").count(),
        1,
        "an unbucketed level writes none"
    );
    let read = Layout::<String, String>::from_json(json.as_bytes()).unwrap();
    assert_eq!(read.view.unwrap().keys(&known()), spec);
}

#[test]
fn a_field_the_document_does_not_define_is_an_error_at_any_depth() {
    let typos: [&[u8]; 5] = [
        br#"{"version":2,"oder":{"cols":["a"]}}"#,
        br#"{"version":2,"view":{"rows":{"sorts":[]}}}"#,
        br#"{"version":2,"order":{"columns":["a"]}}"#,
        br#"{"version":2,"pins":{"cols":{"leading":[],"trailling":[]}}}"#,
        br#"{"version":2,"view":{"rows":{"filter":{"conditions":[{"id":"a","kind":{"type":"Native","text":"x","extra":1},"not":false}]}}}}"#,
    ];
    for typo in typos {
        let text = String::from_utf8_lossy(typo);
        assert!(Layout::<String, String>::from_json(typo).is_err(), "{text}");
    }
}

#[test]
fn ids_read_as_json_values_so_a_row_may_be_named_by_a_key_of_several_values() {
    let doc = br#"{"version":3,"order":{"rows":[["ns","a"],["ns",2]],"cols":["name",7]}}"#;
    let layout = Layout::<JsonId, JsonId>::from_json(doc).unwrap();
    let order = layout.order.as_ref().unwrap();
    assert_eq!(order.rows.as_ref().unwrap()[1].to_string(), r#"["ns",2]"#);
    assert_eq!(layout.to_json(), doc);
    for not_an_id in [&br#"{"a":1}"#[..], b"[[1]]", b"null", b"true"] {
        let doc = format!(
            r#"{{"version":2,"order":{{"cols":[{}]}}}}"#,
            String::from_utf8_lossy(not_an_id)
        );
        assert!(
            Layout::<JsonId, JsonId>::from_json(doc.as_bytes()).is_err(),
            "{doc}"
        );
    }
}

#[hegel::test(test_cases = 300)]
fn the_ladder_lets_the_highest_rung_setting_a_part_win(tc: TestCase) {
    let rung = |tc: &TestCase| match tc.draw(gs::booleans()) {
        true => Some(support::layout(tc)),
        false => None,
    };
    let rungs: Rungs<String, String> = Rungs {
        built_in: rung(&tc),
        source: rung(&tc),
        shared: (0..tc.draw(gs::integers::<usize>().max_value(2)))
            .map(|_| support::layout(&tc))
            .collect(),
        area: rung(&tc),
        instance: rung(&tc),
    };
    let layouts: Vec<Layout<String, String>> = rungs.clone().into_layouts().collect();
    let laddered = Layout::ladder(rungs);
    // Each part is the highest rung's that sets it.
    let highest =
        |part: fn(&Layout<String, String>) -> bool| layouts.iter().rev().find(|l| part(l));
    assert_eq!(
        laddered.view,
        highest(|l| l.view.is_some()).and_then(|l| l.view.clone())
    );
    assert_eq!(
        laddered.pins,
        highest(|l| l.pins.is_some()).and_then(|l| l.pins.clone())
    );
    assert_eq!(
        laddered.bands,
        highest(|l| l.bands.is_some()).and_then(|l| l.bands)
    );
    assert_eq!(
        laddered.charts,
        highest(|l| l.charts.is_some()).and_then(|l| l.charts.clone())
    );
    for rows in [true, false] {
        let axis = |l: &Layout<String, String>| {
            (l.order.as_ref()).and_then(|o| if rows { o.rows.clone() } else { o.cols.clone() })
        };
        let want = layouts.iter().rev().find_map(axis);
        assert_eq!(axis(&laddered), want, "order, rows {rows}");
    }
    // A Size Override is the highest rung's that sizes the item.
    let sized: Vec<&(String, f64)> = (layouts.iter())
        .filter_map(|l| l.sizes.as_ref())
        .flat_map(|s| &s.rows)
        .collect();
    for (id, _) in &sized {
        let want = (layouts.iter().rev())
            .filter_map(|l| l.sizes.as_ref())
            .find_map(|s| size_of(&s.rows, id));
        assert_eq!(
            size_of(&laddered.sizes.as_ref().unwrap().rows, id),
            want,
            "{id:?}"
        );
    }
    // The two-rung layering is the ladder of the source and the area.
    if layouts.len() == 2 {
        assert_eq!(
            laddered,
            Layout::layered(layouts[0].clone(), layouts[1].clone())
        );
    }
}

#[test]
fn an_empty_ladder_is_the_empty_layout() {
    assert_eq!(
        Layout::ladder(Rungs::<String, String>::default()),
        Layout::default()
    );
}
