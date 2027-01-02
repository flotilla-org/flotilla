//! The Placement Tree's C boundary: Automation IDs formatted from their
//! parts read back as what they name, and a walk's records become nodes,
//! one that can't be read left out without the rest.
use hegel::generators as gs;
use hegel::TestCase;
use wheelhouse_core::{
    automation::{Bounds, Kind, Node, PanelAddress, State, ViewAddress, ViewOwner},
    presentation::Role,
};

use super::*;
use crate::automation::placement::*;

fn borrow(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

/// A key: a number, a word, or one with the characters row keys have
/// (`5:other1:x1:y1:z`), never with a slash.
fn draw_key(tc: &TestCase) -> String {
    match tc.draw(gs::integers::<u8>().max_value(2)) {
        0 => tc.draw(gs::integers::<u32>()).to_string(),
        1 => "primary".into(),
        _ => format!("{}:other{}:x:y", tc.draw(gs::integers::<u8>()), tc.draw(gs::integers::<u8>())),
    }
}

// Every Automation ID the walk's parts make reads back, through the parsers
// the endpoint's commands and intents use, as the thing its parts named: a
// window and a workspace by ID, a panel by owner and key (its number when it
// has no key), a View with its instance, a row by region and node key, as
// a sidebar intent takes it; a tab strip is its panel's ID with `/tabs`,
// and a tab its View's with `/tab`;
// sections, rows, cards, overlays and tiles sit under their window. Parts
// that name nothing (no key where one is needed, no owner) make no ID, and
// the walk leaves them out. The kinds (one past each
// end too), owners, keys and numbers are all drawn.
#[hegel::test(test_cases = 300)]
fn automation_ids_read_back_as_what_their_parts_name(tc: TestCase) {
    let id = WorkspaceId::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let other = WorkspaceId::from_bytes(tc.draw(gs::arrays(gs::integers::<u8>())));
    let owner_code = tc.draw(gs::integers::<u32>().max_value(AUTOMATION_OWNER_WINDOW));
    let keyless = tc.draw(gs::booleans());
    let key = if keyless { String::new() } else { draw_key(&tc) };
    let row = draw_key(&tc);
    let number = tc.draw(gs::integers::<u64>());
    let previous = tc.draw(gs::booleans());
    let kind = tc.draw(gs::integers::<u32>().max_value(PLACEMENT_BUTTON + 1));
    let parts = IdParts { owner: owner_code, id: id.to_bytes(), key: &key, previous, number, row: &row, other: other.to_bytes() };
    let formatted = parts.automation_id(kind);
    assert_eq!(formatted.is_some(), parts.names(kind));
    let owner = match owner_code {
        AUTOMATION_OWNER_WORKSPACE => Some(ViewOwner::Workspace(id)),
        AUTOMATION_OWNER_WINDOW => Some(ViewOwner::Window(id)),
        _ => None,
    };
    let panel = owner.map(|owner| PanelAddress { owner, id: if keyless { number.to_string() } else { key.clone() } });
    let expected = match kind {
        PLACEMENT_WINDOW => Some(ViewOwner::Window(id).automation_id()),
        PLACEMENT_WORKSPACE => Some(ViewOwner::Workspace(id).automation_id()),
        PLACEMENT_PANEL => panel.as_ref().map(PanelAddress::automation_id),
        PLACEMENT_TAB_STRIP => panel.as_ref().map(|panel| format!("{}/tabs", panel.automation_id())),
        PLACEMENT_VIEW if keyless => None,
        PLACEMENT_VIEW => owner.map(|owner| ViewAddress { owner, key: key.clone(), previous }.automation_id()),
        PLACEMENT_BUTTON if keyless => None,
        PLACEMENT_BUTTON => {
            owner.map(|owner| format!("{}/button/{row}", ViewAddress { owner, key: key.clone(), previous }.automation_id()))
        }
        PLACEMENT_TAB if keyless => None,
        PLACEMENT_TAB => owner.map(|owner| format!("{}/tab", ViewAddress { owner, key: key.clone(), previous }.automation_id())),
        PLACEMENT_SECTION | PLACEMENT_ROW | PLACEMENT_CARD | PLACEMENT_OVERLAY | PLACEMENT_MARK | PLACEMENT_STRIP_ENTRY if keyless => None,
        PLACEMENT_SECTION => Some(format!("window/{id}/section/{key}")),
        PLACEMENT_ROW => Some(format!("window/{id}/section/{key}/row/{row}")),
        PLACEMENT_CARD => Some(format!("window/{id}/card/{key}")),
        PLACEMENT_OVERLAY => Some(format!("window/{id}/overlay/{key}")),
        PLACEMENT_MARK => Some(format!("window/{id}/overview/mark/{key}")),
        PLACEMENT_STRIP_ENTRY => Some(format!("window/{id}/strip/{key}")),
        PLACEMENT_TILE => Some(format!("window/{id}/overview/tile/{other}")),
        _ => None,
    };
    assert_eq!(formatted, expected);
    // And the parsers read them back as the parts.
    match (kind, &formatted) {
        (PLACEMENT_PANEL, Some(f)) => assert_eq!(PanelAddress::from_automation_id(f), panel),
        (PLACEMENT_VIEW, Some(f)) => {
            assert_eq!(ViewAddress::from_automation_id(f), owner.map(|owner| ViewAddress { owner, key: key.clone(), previous }))
        }
        (PLACEMENT_ROW, Some(f)) => {
            assert_eq!(intents::Row::from_automation_id(f), Some(intents::Row { region: key.clone(), key: row.clone() }))
        }
        (PLACEMENT_WINDOW | PLACEMENT_WORKSPACE, Some(f)) => {
            assert_eq!(ViewOwner::from_automation_id(f).map(|o| o.automation_id()), Some(f.clone()))
        }
        _ => {}
    }
}

fn props() -> PlacementProps {
    PlacementProps {
        durable: 1,
        has_role: 0,
        role: 0,
        has_depth: 0,
        depth: 0,
        entity_provider: borrow(""),
        entity_kind: borrow(""),
        entity_id: borrow(""),
        has_workspace: 0,
        workspace: [0; 16],
        has_query: 0,
        query: borrow(""),
        items: std::ptr::null(),
        item_count: 0,
        has_screen: 0,
        screen_x: 0.0,
        screen_y: 0.0,
        scale: 0.0,
        placeholder: borrow(""),
        placeholder_color: 0,
        has_expanded: 0,
        expanded: 0,
        item_names: std::ptr::null(),
        item_highlighted: 0,
    }
}

fn parts(key: &str, row: &str) -> AutomationIdParts {
    AutomationIdParts { view: View { owner: 0, id: [7; 16], key: borrow(key), previous: 0 }, number: 0, row: borrow(row), other: [0; 16] }
}

fn record(kind: u32, id: AutomationIdParts, parent: usize, props: *const PlacementProps) -> PlacementNode {
    PlacementNode {
        kind,
        id,
        name: borrow(""),
        parent,
        x0: 0.4,
        y0: 1.6,
        x1: 100.5,
        y1: 50.0,
        state: PLACEMENT_VISIBLE | PLACEMENT_SELECTED,
        props,
    }
}

/// The tree `records` make for a still window.
fn give(records: &[PlacementNode]) -> Vec<Node> {
    let mut out = AutomationBuild { valid: true, ..Default::default() };
    unsafe { wheelhouse_ingress_automation_placement(&mut out, records.as_ptr(), records.len(), 1) };
    assert!(out.valid, "a walk never costs the frame");
    let mut frames = Frames::default();
    frames.settle(out.placement.bytes());
    frames.decode().expect("bytes the walk wrote read back")
}

// A window's walk becomes its nodes, nested by parent index, with rounded
// bounds, its state flags and the props its record carries; a row's role,
// given by the Core's index for it, is the Core's name for it, and an
// overlay's items, given by their keys, are IDs under the overlay's.
#[test]
fn a_walk_becomes_the_windows_nodes() {
    let items = [borrow("command/open_url"), borrow("command/split_panel")];
    let mut row = props();
    (row.has_role, row.role, row.has_depth, row.depth) = (1, Role::Card.code(), 1, 2);
    (row.entity_provider, row.entity_kind, row.entity_id) = (borrow("github"), borrow("issue"), borrow("7"));
    (row.has_workspace, row.workspace) = (1, [1; 16]);
    let mut overlay = props();
    (overlay.has_query, overlay.query, overlay.items, overlay.item_count) = (1, borrow("op"), items.as_ptr(), items.len());
    overlay.durable = 0;
    let mut window = props();
    (window.has_screen, window.screen_x, window.screen_y, window.scale) = (1, 10.0, 20.0, 2.0);
    let records = [
        record(PLACEMENT_WINDOW, parts("", ""), PLACEMENT_ROOT, &window),
        record(PLACEMENT_ROW, parts("r", "k"), 0, &row),
        record(PLACEMENT_OVERLAY, parts("palette", ""), 0, &overlay),
        record(PLACEMENT_CARD, parts("k", ""), 1, std::ptr::null()),
    ];
    let [w] = &give(&records)[..] else { panic!("one window") };
    let id = WorkspaceId::from_bytes([7; 16]);
    assert_eq!(
        (w.id.clone(), w.kind, w.bounds),
        (format!("window/{id}"), Kind::Window, Some(Bounds { x: 0, y: 2, width: 101, height: 48 }))
    );
    assert_eq!(w.state, vec![State::Selected, State::Visible]);
    assert_eq!((w.props.screen_origin.map(|p| (p.x, p.y)), w.props.scale), (Some((10.0, 20.0)), Some(2.0)));
    let r = &w.children[0];
    assert_eq!(r.id, format!("window/{id}/section/r/row/k"));
    assert_eq!((r.props.role.as_deref(), r.props.depth), (Some("card"), Some(2)));
    assert_eq!(r.props.entity, Some(EntityRef::new("github", "issue", "7")));
    assert_eq!(r.props.workspace, Some(format!("workspace/{}", WorkspaceId::from_bytes([1; 16]))));
    assert_eq!(r.children[0].id, format!("window/{id}/card/k"));
    let o = &w.children[1];
    assert_eq!(o.id, format!("window/{id}/overlay/palette"));
    assert_eq!(
        (o.props.query.as_deref(), o.props.items.clone(), o.durable),
        (
            Some("op"),
            vec![
                format!("window/{id}/overlay/palette/item/command/open_url"),
                format!("window/{id}/overlay/palette/item/command/split_panel")
            ],
            false
        )
    );
}

// One record the Rust side can't read costs only that record, never the
// window or the frame: a role this Core doesn't have (a Core role the UI's
// table is behind on, or the reverse) leaves the row with no role; a kind
// that isn't one, parts that name nothing, or text that isn't UTF-8 leaves
// the record out, its children going to its nearest kept ancestor; a
// parent after its child leaves the record out with all it holds; an
// overlay item that isn't UTF-8 keeps its place, with U+FFFD for what
// isn't. Every good record beside them is placed.
#[test]
fn a_record_that_cant_be_read_is_left_out_and_the_rest_placed() {
    let mut unknown_role = props();
    (unknown_role.has_role, unknown_role.role, unknown_role.has_depth, unknown_role.depth) = (1, 99, 1, 3);
    let bad = [0xff_u8];
    let not_text = Text { data: bad.as_ptr(), len: 1 };
    let not_utf8 = AutomationIdParts { view: View { owner: 0, id: [7; 16], key: not_text, previous: 0 }, ..parts("", "") };
    let path = *b"file/\xffc";
    let items = [borrow("file/a"), Text { data: path.as_ptr(), len: path.len() }, borrow("expr/b")];
    let mut overlay = props();
    (overlay.items, overlay.item_count) = (items.as_ptr(), items.len());
    let records = [
        record(PLACEMENT_WINDOW, parts("", ""), PLACEMENT_ROOT, std::ptr::null()),
        record(PLACEMENT_ROW, parts("r", "k"), 0, &unknown_role),
        record(PLACEMENT_BUTTON + 1, parts("", ""), 0, std::ptr::null()),
        record(PLACEMENT_CARD, parts("under-no-kind", ""), 2, std::ptr::null()),
        record(PLACEMENT_SECTION, parts("", ""), 0, std::ptr::null()),
        record(PLACEMENT_SECTION, not_utf8, 0, std::ptr::null()),
        record(PLACEMENT_CARD, parts("under-not-text", ""), 5, std::ptr::null()),
        record(PLACEMENT_CARD, parts("before-its-parent", ""), 8, std::ptr::null()),
        record(PLACEMENT_CARD, parts("in-it", ""), 7, std::ptr::null()),
        record(PLACEMENT_CARD, parts("ok", ""), 0, std::ptr::null()),
        record(PLACEMENT_OVERLAY, parts("query", ""), 0, &overlay),
    ];
    let [w] = &give(&records)[..] else { panic!("one window") };
    let id = WorkspaceId::from_bytes([7; 16]);
    let card = |key: &str| format!("window/{id}/card/{key}");
    let children: Vec<_> = w.children.iter().map(|c| c.id.clone()).collect();
    let overlay = format!("window/{id}/overlay/query");
    assert_eq!(
        children,
        [format!("window/{id}/section/r/row/k"), card("under-no-kind"), card("under-not-text"), card("ok"), overlay.clone()]
    );
    assert_eq!((w.children[0].props.role.as_deref(), w.children[0].props.depth), (None, Some(3)));
    assert_eq!(
        w.children[4].props.items,
        [format!("{overlay}/item/file/a"), format!("{overlay}/item/file/\u{FFFD}c"), format!("{overlay}/item/expr/b")]
    );
}
