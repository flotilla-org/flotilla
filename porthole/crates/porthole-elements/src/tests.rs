//! Over xa11y's in-memory window: a toolbar with "Back" and a disabled "Forward", and a group
//! with a "Search" field and a list of "Item 1" and "Item 2".
use xa11y_core::mock::{MockProvider, build_provider};

use super::*;

struct Window {
    app: Arc<MockProvider>,
    elements: Elements,
    surface: SurfaceId,
    window: ElementData,
}

fn window_holding(refs: usize) -> Window {
    let app = build_provider();
    let provider: Arc<dyn Provider> = app.clone();
    let root = provider.get_children(None).unwrap().remove(0);
    let window = provider.get_children(Some(&root)).unwrap().remove(0);
    Window {
        app,
        elements: Elements::new(provider, Limits { nodes: 2_000, refs }),
        surface: SurfaceId::from("surf_a"),
        window,
    }
}

fn window() -> Window {
    window_holding(20_000)
}

impl Window {
    fn tree(&self) -> ElementTree {
        self.elements.tree(&self.surface, &self.window).unwrap()
    }

    fn act(&self, target: &str, action: ElementAction) -> Outcome<Delivery> {
        self.elements
            .act(&self.surface, &self.window, &ElementTarget::from(target), &action)
    }

    fn refused(&self, target: &str) -> Refusal {
        match self.act(target, ElementAction::Press) {
            Err(Stopped::Refused(refusal)) => refusal,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    fn sent(&self) -> Vec<String> {
        self.app.actions().into_iter().map(|(_, action, _)| action).collect()
    }
}

fn named<'a>(tree: &'a ElementTree, name: &str) -> &'a ElementRow {
    tree.elements.iter().find(|row| row.name.as_deref() == Some(name)).unwrap()
}

#[test]
fn a_tree_is_flat_with_each_parent_first_and_each_place_said() {
    let tree = window().tree();
    let window = &tree.elements[0];
    assert_eq!((window.role.as_str(), window.parent, window.position), ("window", None, 0));
    let (back, forward) = (named(&tree, "Back"), named(&tree, "Forward"));
    assert_eq!(back.parent, Some(named(&tree, "Navigation").reference));
    assert_eq!((back.position, forward.position), (0, 1));
    assert_eq!((back.enabled, forward.enabled), (true, false));
    assert!(!tree.truncated);
    for (at, row) in tree.elements.iter().enumerate().skip(1) {
        let parent = tree.elements.iter().position(|other| Some(other.reference) == row.parent);
        assert!(parent.unwrap() < at, "{row:?} comes before its parent");
    }
}

#[test]
fn a_node_with_no_identity_is_left_out_with_what_is_under_it() {
    let window = window();
    let all = window.tree().elements.len();
    let error = Error::Unsupported {
        feature: "identity".into(),
    };
    window.app.fail_identity("Navigation", error);
    let tree = window.tree();
    assert!(tree.truncated);
    assert_eq!(tree.elements.len(), all - 3, "the toolbar and its two buttons");
    assert!(tree.elements.iter().all(|row| row.name.as_deref() != Some("Back")));
}

#[test]
fn bounds_are_from_the_windows_corner() {
    let tree = window().tree();
    let bounds = tree.elements[0].bounds.unwrap();
    assert_eq!((bounds.x, bounds.y, bounds.w, bounds.h), (0.0, 0.0, 800.0, 600.0));
}

#[test]
fn every_selector_a_tree_gives_finds_its_own_element() {
    let window = window();
    for row in window.tree().elements.iter().skip(1) {
        let selector = row.selector.as_ref().unwrap();
        let found = window.elements.by_selector(&window.surface, &window.window, selector).unwrap();
        assert_eq!(found.data().name, row.name, "{selector}");
    }
}

#[test]
fn a_node_keeps_its_ref_from_one_read_to_the_next() {
    let window = window();
    assert_eq!(window.tree(), window.tree());
}

#[test]
fn pressing_by_selector_or_by_ref_presses_once() {
    let window = window();
    assert_eq!(window.act("button[name='Back']", ElementAction::Press).unwrap(), Delivery::Executed);
    let back = named(&window.tree(), "Back").reference.to_string();
    assert_eq!(window.act(&back, ElementAction::Press).unwrap(), Delivery::Executed);
    assert_eq!(window.sent(), ["press", "press"]);
}

#[test]
fn a_set_is_confirmed_only_when_the_value_reads_back() {
    let window = window();
    let set = |value: &str| {
        window
            .act("text_field[name='Search']", ElementAction::Set { value: value.into() })
            .unwrap()
    };
    // The mock records a set and never changes the field, which holds "hello".
    assert_eq!(set("hello"), Delivery::Confirmed);
    assert_eq!(set("other"), Delivery::Executed);
}

#[test]
fn an_action_the_element_does_not_offer_is_not_sent() {
    let window = window();
    let set = window.act("button[name='Back']", ElementAction::Set { value: "x".into() });
    assert!(matches!(set, Err(Stopped::Refused(refusal)) if refusal.code == RefusalCode::Unsupported));
    assert!(window.sent().is_empty());
}

#[test]
fn a_selector_must_match_one_enabled_element_or_nothing_is_done() {
    let window = window();
    assert_eq!(window.refused("button[name='Gone']").code, RefusalCode::NotFound);
    assert_eq!(window.refused("button[[").code, RefusalCode::InvalidSelector);
    assert_eq!(window.refused("button[name='Forward']").code, RefusalCode::Disabled);
    let both = window.refused("list_item");
    let tree = window.tree();
    assert_eq!(both.code, RefusalCode::Ambiguous);
    assert_eq!(
        both.candidates,
        [named(&tree, "Item 1").reference, named(&tree, "Item 2").reference]
    );
    assert!(window.sent().is_empty());
}

#[test]
fn a_ref_is_never_matched_again_to_another_node() {
    let window = window();
    let back = named(&window.tree(), "Back").reference.to_string();
    window.app.remove_node("Back");
    assert_eq!(window.refused(&back).code, RefusalCode::Removed);

    let item = named(&window.tree(), "Item 1").reference.to_string();
    window.app.replace_node_role("Item 1", Role::Button);
    assert_eq!(window.refused(&item).code, RefusalCode::IdentityChanged);
    assert!(window.sent().is_empty());
}

#[test]
fn a_ref_belongs_to_the_surface_it_was_given_for() {
    let window = window();
    let back = named(&window.tree(), "Back").reference;
    let other = SurfaceId::from("surf_b");
    let answer = window
        .elements
        .act(&other, &window.window, &ElementTarget::Ref(back), &ElementAction::Press);
    assert!(matches!(answer, Err(Stopped::Refused(refusal)) if refusal.code == RefusalCode::UnknownRef));
    assert_eq!(window.refused("e999").code, RefusalCode::UnknownRef);
}

#[test]
fn a_ref_dropped_for_room_says_so() {
    let window = window_holding(3);
    let first = window.tree().elements[0].reference.to_string();
    assert_eq!(window.refused(&first).code, RefusalCode::Evicted);
}

#[test]
fn reading_one_window_drops_none_of_anothers_refs() {
    let window = window_holding(20);
    let back = named(&window.tree(), "Back").reference.to_string();
    for other in ["surf_b", "surf_c", "surf_d"] {
        window.elements.tree(&SurfaceId::from(other), &window.window).unwrap();
    }
    assert_eq!(window.act(&back, ElementAction::Press).unwrap(), Delivery::Executed);
}

#[test]
fn a_closed_windows_refs_go_when_another_window_is_first_read() {
    let window = window();
    window.tree();
    let back = window.window.clone();
    let closed = window.elements.provider().get_children(Some(&back)).unwrap().remove(0);
    window.elements.open(&SurfaceId::from("surf_b"), &closed);
    window.app.remove_node(closed.name.as_deref().unwrap());
    window.elements.open(&SurfaceId::from("surf_c"), &window.window);
    let refs = window.elements.lock();
    assert!(refs.knows(&window.surface) && refs.knows(&SurfaceId::from("surf_c")));
    assert!(!refs.knows(&SurfaceId::from("surf_b")));
}

#[test]
fn present_says_whether_anything_matches() {
    let window = window();
    let present = |selector| window.elements.present(&window.window, selector);
    assert!(present("static_text[name='Status']").unwrap());
    assert!(!present("static_text[name='Saved']").unwrap());
}

#[test]
fn a_selector_is_checked_without_a_window() {
    assert!(check_selector("static_text[name='Saved']").is_ok());
    assert!(matches!(check_selector("[["), Err(Stopped::Refused(refusal)) if refusal.code == RefusalCode::InvalidSelector));
}
