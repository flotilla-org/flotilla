use flotilla_agent_connector::{ChosenSegments, SegmentDeclaration, SegmentKind, SegmentValues, Segments};
use hegel::generators as gs;

fn token() -> hegel::generators::RegexGenerator {
    gs::from_regex("[a-z][a-z0-9.-]{0,6}")
}

fn named(kind: SegmentKind, values: Vec<String>) -> SegmentDeclaration {
    SegmentDeclaration { kind, values: SegmentValues::Named(values), default: None }
}

fn open(kind: SegmentKind) -> SegmentDeclaration {
    SegmentDeclaration { kind, values: SegmentValues::Open, default: None }
}

// A model segment open to any value and a shape segment naming its shapes, in either order: each
// value fills the segment that declares it whatever order it is written in, the rendering
// follows the connector's order and drops what was left out, and parses back to the same choice.
#[hegel::test]
fn segments_are_recognised_by_value_and_render_in_declared_order(tc: hegel::TestCase) {
    let shapes: Vec<String> = tc.draw(gs::vecs(token()).min_size(1).max_size(4).unique(true));
    let model_first = tc.draw(gs::booleans());
    let declarations = match model_first {
        true => vec![open(SegmentKind::Model), named(SegmentKind::Shape, shapes.clone())],
        false => vec![named(SegmentKind::Shape, shapes.clone()), open(SegmentKind::Model)],
    };
    let segments = Segments::new(declarations).expect("disjoint");
    let model = tc.draw(gs::optional(token()));
    tc.assume(model.as_ref().is_none_or(|model| !shapes.contains(model)));
    let shape = tc.draw(gs::optional(gs::sampled_from(shapes.clone())));
    let chosen = ChosenSegments { model: model.clone(), shape: shape.clone() };

    let mut written: Vec<&str> = [model.as_deref(), shape.as_deref()].into_iter().flatten().collect();
    if tc.draw(gs::booleans()) {
        written.reverse();
    }
    assert_eq!(ChosenSegments::parse(written, &segments), Ok(chosen.clone()));

    let rendered = chosen.render(&segments);
    let expected: Vec<&str> = match model_first {
        true => [model.as_deref(), shape.as_deref()],
        false => [shape.as_deref(), model.as_deref()],
    }
    .into_iter()
    .flatten()
    .collect();
    assert_eq!(rendered, expected);
    assert_eq!(ChosenSegments::parse(rendered, &segments), Ok(chosen));
}

// A connector that declares one value in two segments, or two segments open to any value, is
// refused: a value alone could not say which segment it fills.
#[hegel::test]
fn a_value_declared_in_two_segments_is_refused(tc: hegel::TestCase) {
    let shared = tc.draw(token());
    let models: Vec<String> = tc.draw(gs::vecs(token()).max_size(3));
    let shapes: Vec<String> = tc.draw(gs::vecs(token()).max_size(3));
    let mut with_shared = models.clone();
    with_shared.push(shared.clone());
    let mut shapes_with_shared = shapes.clone();
    shapes_with_shared.insert(tc.draw(gs::integers::<usize>().max_value(shapes.len())), shared);
    let refused = Segments::new(vec![named(SegmentKind::Model, with_shared), named(SegmentKind::Shape, shapes_with_shared)]);
    assert!(refused.is_err());
    assert!(Segments::new(vec![open(SegmentKind::Model), open(SegmentKind::Shape)]).is_err());
}

// Two values for one segment, an unknown value with no open segment, a value that is not a
// token (an empty segment from `::`, a named pair) are refused.
#[test]
fn a_segment_chosen_twice_or_malformed_is_refused() {
    let shapes = vec!["tui".to_owned(), "sdk".to_owned()];
    let segments = Segments::new(vec![open(SegmentKind::Model), named(SegmentKind::Shape, shapes.clone())]).expect("disjoint");
    assert!(ChosenSegments::parse(["tui", "sdk"], &segments).is_err());
    assert!(ChosenSegments::parse(["opus", "sonnet"], &segments).is_err());
    assert!(ChosenSegments::parse(["", "sdk"], &segments).is_err());
    assert!(ChosenSegments::parse(["effort=high"], &segments).is_err());
    let shapes_only = Segments::new(vec![named(SegmentKind::Shape, shapes)]).expect("one segment");
    assert!(ChosenSegments::parse(["opus"], &shapes_only).is_err());
    assert_eq!(ChosenSegments::parse(["sdk"], &shapes_only), Ok(ChosenSegments { model: None, shape: Some("sdk".into()) }));
}

// A choice keeps what it left out empty; filling takes each connector default.
#[test]
fn filling_takes_the_connectors_defaults_for_what_was_left_out() {
    let segments = Segments::new(vec![
        open(SegmentKind::Model),
        SegmentDeclaration {
            kind: SegmentKind::Shape,
            values: SegmentValues::Named(vec!["tui".into(), "sdk".into()]),
            default: Some("tui".into()),
        },
    ])
    .expect("disjoint");
    let left_out = ChosenSegments { model: Some("opus".into()), shape: None };
    assert_eq!(left_out.filled(&segments), ChosenSegments { model: Some("opus".into()), shape: Some("tui".into()) });
    let chosen = ChosenSegments { model: None, shape: Some("sdk".into()) };
    assert_eq!(chosen.filled(&segments), chosen);
}
