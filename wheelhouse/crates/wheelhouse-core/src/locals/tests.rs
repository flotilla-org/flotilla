//! The local sections, groups and pins: their one reading of the stored
//! facts, the rules each edit keeps (drag-model.md, "Sections and groups as
//! data", "Titles", "Closing and deleting"), and the settle invariant as a
//! Hegel property over generated edit histories.
use std::collections::BTreeMap;

use hegel::generators as gs;
use hegel::TestCase;

use super::*;
use crate::lifecycle::{EffectiveHome, Home};
use crate::scaling_tests::{text, CONFIG};
use crate::sidebar::{Intent, IntentReceipt, Sidebar, Workspace};
use crate::tab_workspace_id;

fn sidebar() -> Sidebar {
    let mut sidebar = Sidebar::new(CONFIG).unwrap();
    sidebar.set_keeps_default_group(true);
    sidebar
}

fn edit(sidebar: &mut Sidebar, edit: Edit) -> Result<(), String> {
    match sidebar.apply_intent(Intent::EditLocals(edit)) {
        IntentReceipt::Accepted { effects, .. } => {
            assert!(effects.is_empty());
            Ok(())
        }
        IntentReceipt::Refused { reason } => Err(reason),
    }
}

fn add_section(sidebar: &mut Sidebar, section: &str, group: &str, label: &str) {
    let group = Some(NewGroup { id: group.into(), label: label.into() });
    edit(sidebar, Edit::AddSection { section: section.into(), group }).unwrap();
}

fn title(sidebar: &Sidebar, section: &str) -> String {
    sidebar.locals().section(section).unwrap().label.clone()
}

fn group_ids(sidebar: &Sidebar, section: &str) -> Vec<String> {
    sidebar.locals().section(section).map(|s| s.groups.iter().map(|g| g.id.clone()).collect()).unwrap_or_default()
}

fn pin_ids(sidebar: &Sidebar, group: &str) -> Vec<String> {
    sidebar.locals().group(group).unwrap().1.pins.iter().map(|p| p.ghost.clone()).collect()
}

fn pin(sidebar: &mut Sidebar, group: &str, ghost: &str, index: Option<usize>) {
    let pin = PinFacts { target: Some(EntityRef::new("p", "vessel", ghost)), label: ghost.to_uppercase(), ..PinFacts::default() };
    edit(sidebar, Edit::AddPin { group: group.into(), index, ghost: ghost.into(), pin }).unwrap();
}

// A sidebar that keeps a default group has the Workspaces section and group
// from the start, and makes them again whenever no group is the default.
#[test]
fn a_kept_default_group_is_always_there() {
    let mut sidebar = sidebar();
    assert_eq!(sidebar.locals().default_group(), DEFAULT_ID);
    assert_eq!(title(&sidebar, DEFAULT_ID), DEFAULT_LABEL);
    sidebar.remove_local(&EntityRef::local(system::GROUP, DEFAULT_ID));
    assert!(sidebar.locals().group(DEFAULT_ID).is_some_and(|(_, group)| group.default));
    // A host that doesn't ask keeps none.
    assert!(Sidebar::new(CONFIG).unwrap().locals().sections.is_empty());
}

// Titles: a section without a name of its own shows its groups' names, and
// renaming one it shows renames it; renaming a section showing one group
// renames that group; a name given to the section sticks; an empty name
// gives the groups' names back.
#[test]
fn a_section_borrows_its_groups_names_until_it_is_given_one() {
    let mut sidebar = sidebar();
    add_section(&mut sidebar, "s", "builds", "Builds");
    assert_eq!(title(&sidebar, "s"), "Builds");
    edit(&mut sidebar, Edit::RenameSection { section: "s".into(), label: " Nightly ".into() }).unwrap();
    assert_eq!(sidebar.locals().group("builds").unwrap().1.label, "Nightly");
    assert_eq!(title(&sidebar, "s"), "Nightly");
    edit(&mut sidebar, Edit::AddGroup { section: "s".into(), group: "tests".into(), label: "Tests".into() }).unwrap();
    assert_eq!(title(&sidebar, "s"), "Nightly, Tests");
    assert!(!sidebar.locals().section("s").unwrap().named);
    edit(&mut sidebar, Edit::RenameSection { section: "s".into(), label: "CI".into() }).unwrap();
    edit(&mut sidebar, Edit::DeleteGroup { group: "tests".into() }).unwrap();
    assert_eq!(title(&sidebar, "s"), "CI", "a name you gave the section sticks with one group again");
    edit(&mut sidebar, Edit::RenameSection { section: "s".into(), label: "".into() }).unwrap();
    assert_eq!(title(&sidebar, "s"), "Nightly", "clearing the name shows the group's again");
    // Giving the groups' own names is no name of its own.
    edit(&mut sidebar, Edit::AddGroup { section: "s".into(), group: "t2".into(), label: "Tests".into() }).unwrap();
    edit(&mut sidebar, Edit::RenameSection { section: "s".into(), label: "Nightly, Tests".into() }).unwrap();
    assert!(!sidebar.locals().section("s").unwrap().named);
    assert_eq!(edit(&mut sidebar, Edit::RenameGroup { group: "t2".into(), label: "  ".into() }).map_err(|_| ()), Err(()));
}

// Deleting: a group's workspaces move to the default group and its pins
// go with it; a section left without groups goes; the default group, and
// the section holding it, can't be deleted.
#[test]
fn deleting_moves_workspaces_to_the_default_group() {
    let mut sidebar = sidebar();
    add_section(&mut sidebar, "s", "g", "G");
    edit(&mut sidebar, Edit::AddGroup { section: "s".into(), group: "h".into(), label: "H".into() }).unwrap();
    pin(&mut sidebar, "g", "a", None);
    let workspace = tab_workspace_id(7);
    let new = Intent::NewWorkspace { workspace, name: None, home: Home { group: Some("g".into()), project: None } };
    assert!(matches!(sidebar.apply_intent(new), IntentReceipt::Accepted { .. }));
    assert_eq!(sidebar.workspace_life(workspace).unwrap().1, Some(EffectiveHome::Group("g".into())));
    edit(&mut sidebar, Edit::DeleteGroup { group: "g".into() }).unwrap();
    assert_eq!(sidebar.workspace_life(workspace).unwrap().0.home.group, None);
    assert_eq!(sidebar.workspace_life(workspace).unwrap().1, Some(EffectiveHome::Group(DEFAULT_ID.into())));
    assert!(sidebar.locals().pin("a").is_none());
    edit(&mut sidebar, Edit::DeleteSection { section: "s".into() }).unwrap();
    assert!(sidebar.locals().section("s").is_none());
    assert!(edit(&mut sidebar, Edit::DeleteGroup { group: DEFAULT_ID.into() }).is_err());
    assert!(edit(&mut sidebar, Edit::DeleteSection { section: DEFAULT_ID.into() }).is_err());
    assert!(sidebar.locals().group(DEFAULT_ID).is_some());
}

// Moving groups: they go after the named group (none: first), in order; the
// default group stays; a section they leave without groups goes; a new
// section of their own goes last.
#[test]
fn moved_groups_land_after_the_named_group() {
    let mut sidebar = sidebar();
    add_section(&mut sidebar, "a", "alpha", "Alpha");
    edit(&mut sidebar, Edit::AddGroup { section: "a".into(), group: "beta".into(), label: "Beta".into() }).unwrap();
    add_section(&mut sidebar, "b", "gamma", "Gamma");
    let to = |section: &str, after: Option<&str>| GroupsTo::Section { section: section.into(), after: after.map(Into::into) };
    edit(&mut sidebar, Edit::MoveGroups { groups: vec!["beta".into()], to: to("b", Some("gamma")) }).unwrap();
    assert_eq!(group_ids(&sidebar, "b"), ["gamma", "beta"]);
    assert_eq!(title(&sidebar, "b"), "Gamma, Beta");
    assert_eq!(title(&sidebar, "a"), "Alpha", "the section it left borrows its remaining group's name");
    edit(&mut sidebar, Edit::MoveGroups { groups: vec!["beta".into()], to: to("b", None) }).unwrap();
    assert_eq!(group_ids(&sidebar, "b"), ["beta", "gamma"]);
    edit(&mut sidebar, Edit::MoveGroups { groups: vec!["alpha".into(), DEFAULT_ID.into()], to: to("b", Some("beta")) }).unwrap();
    assert_eq!(group_ids(&sidebar, "b"), ["beta", "alpha", "gamma"]);
    assert!(sidebar.locals().section("a").is_none(), "a section left without groups goes");
    assert!(sidebar.locals().group(DEFAULT_ID).is_some_and(|(section, _)| section.id == DEFAULT_ID));
    edit(&mut sidebar, Edit::MoveGroups { groups: vec!["gamma".into()], to: GroupsTo::NewSection { section: "c".into() } }).unwrap();
    assert_eq!(sidebar.locals().sections.last().unwrap().id, "c");
    assert_eq!(title(&sidebar, "c"), "Gamma");
    assert!(edit(&mut sidebar, Edit::MoveGroups { groups: vec!["beta".into()], to: to("c", Some("beta")) }).is_err());
    assert!(edit(&mut sidebar, Edit::MoveGroups { groups: vec!["beta".into()], to: to("c", Some("alpha")) }).is_err());
    assert!(edit(&mut sidebar, Edit::MoveGroups { groups: vec![DEFAULT_ID.into()], to: to("c", None) }).is_err());
}

// Pins: a new pin goes before the pin at its index, or last; a move's index
// counts the pin moved, so before itself it stays and moved down it lands
// where the line showed; an update keeps its place.
#[test]
fn pins_land_where_the_insertion_line_shows() {
    let mut sidebar = sidebar();
    add_section(&mut sidebar, "s", "g", "G");
    edit(&mut sidebar, Edit::AddGroup { section: "s".into(), group: "h".into(), label: "H".into() }).unwrap();
    for ghost in ["a", "b", "c"] {
        pin(&mut sidebar, "g", ghost, None);
    }
    pin(&mut sidebar, "g", "d", Some(1));
    assert_eq!(pin_ids(&sidebar, "g"), ["a", "d", "b", "c"]);
    let generation = sidebar.locals_generation();
    let move_pin = |ghost: &str, group: &str, index: Option<usize>| Edit::MovePin { ghost: ghost.into(), group: group.into(), index };
    edit(&mut sidebar, move_pin("d", "g", Some(1))).unwrap();
    assert_eq!(sidebar.locals_generation(), generation, "before itself it stays, and nothing changes");
    edit(&mut sidebar, move_pin("a", "g", Some(3))).unwrap();
    assert_eq!(pin_ids(&sidebar, "g"), ["d", "b", "a", "c"]);
    edit(&mut sidebar, move_pin("b", "h", None)).unwrap();
    assert_eq!((pin_ids(&sidebar, "g"), pin_ids(&sidebar, "h")), (vec!["d".into(), "a".into(), "c".into()], vec!["b".into()]));
    edit(&mut sidebar, Edit::UpdatePin { ghost: "a".into(), pin: PinFacts { label: "Gone".into(), compact: true, ..PinFacts::default() } })
        .unwrap();
    let (_, a) = sidebar.locals().pin("a").unwrap();
    assert_eq!((a.facts.label.as_str(), a.facts.compact, a.facts.target.is_none()), ("Gone", true, true));
    assert_eq!(pin_ids(&sidebar, "g"), ["d", "a", "c"]);
    edit(&mut sidebar, Edit::RemovePin { ghost: "d".into() }).unwrap();
    assert_eq!(pin_ids(&sidebar, "g"), ["a", "c"]);
    assert!(edit(&mut sidebar, Edit::RemovePin { ghost: "d".into() }).is_err());
    assert!(edit(&mut sidebar, Edit::AddPin { group: "g".into(), index: None, ghost: "a".into(), pin: PinFacts::default() }).is_err());
}

fn entity_facts(entries: &[(&str, MetadataValue)]) -> BTreeMap<String, MetadataValue> {
    entries.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect()
}

// The one reading of the stored facts: a position is an integer or decimal
// text, trimmed; one missing or unreadable sorts last, and ties keep key
// order; a group's section and a pin's group are their first reference, and
// one whose owner is gone is left out; the first group marked default is
// the default.
#[test]
fn stored_facts_read_one_way() {
    let refers = |kind: &str, id: &str| MetadataValue::EntityRefs(vec![EntityRef::local(kind, id), EntityRef::local(kind, "other")]);
    let mut local = Entities::new();
    for (id, position) in [("x", Some(text(" 2 "))), ("y", Some(MetadataValue::Integer(1))), ("z", Some(text("0x0"))), ("w", None)] {
        let mut facts = entity_facts(&[("display.label", text(id.to_uppercase()))]);
        facts.extend(position.map(|p| (".position".to_owned(), p)));
        local.insert(EntityRef::local(system::SECTION, id), facts);
    }
    for (id, section, default) in [("g1", "x", true), ("g2", "x", true), ("g3", "gone", false)] {
        local.insert(
            EntityRef::local(system::GROUP, id),
            entity_facts(&[
                ("display.label", text(id)),
                (system::SECTION, refers(system::SECTION, section)),
                (system::DEFAULT, MetadataValue::Bool(default)),
            ]),
        );
    }
    local.insert(EntityRef::local(system::REF, "p"), entity_facts(&[(system::GROUP, refers(system::GROUP, "g3"))]));
    let locals = Locals::of(&local);
    let order: Vec<&str> = locals.sections.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(order, ["y", "x", "w", "z"]);
    assert_eq!(group_names(&locals.section("x").unwrap().groups), "g1, g2");
    assert!(locals.group("g3").is_none() && locals.pin("p").is_none());
    assert_eq!(locals.default_group(), "g1");
    // What it reads, it writes back as it read it.
    let mut settled = locals.clone();
    settled.settle(false);
    assert_eq!(Locals::of(&settled.entities()), settled);
    assert!(settled.group("g2").is_some_and(|(_, g)| !g.default), "only the first group marked default stays marked");
}

// An edit is an intent by its own stable name, as the web and the
// Automation Endpoint send it.
#[test]
fn edits_are_intents_by_name() {
    let json = serde_json::json!({"action": "add-group", "section": "s", "group": "g", "label": "G"});
    let intent: Intent = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(intent, Intent::EditLocals(Edit::AddGroup { section: "s".into(), group: "g".into(), label: "G".into() }));
    assert_eq!(intent.name(), "add-group");
    assert_eq!(serde_json::to_value(&intent).unwrap(), json);
    // The core's other intents keep their own variants.
    let toggle: Intent = serde_json::from_value(serde_json::json!({"action": "toggle-display-variable", "name": "n"})).unwrap();
    assert_eq!(toggle, Intent::ToggleDisplayVariable { name: "n".into() });
}

const IDS: [&str; 4] = ["a", "b", "c", DEFAULT_ID];

fn draw_id(tc: &TestCase) -> String {
    IDS[tc.draw(gs::integers::<usize>().min_value(0).max_value(IDS.len() - 1))].to_owned()
}

fn draw_label(tc: &TestCase) -> String {
    ["", " ", "Builds", "Tests", "Builds, Tests"][tc.draw(gs::integers::<usize>().min_value(0).max_value(4))].to_owned()
}

fn draw_index(tc: &TestCase) -> Option<usize> {
    tc.draw(gs::booleans()).then(|| tc.draw(gs::integers::<usize>().min_value(0).max_value(4)))
}

/// One of every edit, over a few IDs shared by sections, groups and pins
/// (so IDs collide, edits name what's gone, and the default is named), with
/// labels that are empty, blank, or another group's names.
fn draw_edit(tc: &TestCase) -> Edit {
    match tc.draw(gs::integers::<u8>().min_value(0).max_value(10)) {
        0 => Edit::AddSection {
            section: draw_id(tc),
            group: tc.draw(gs::booleans()).then(|| NewGroup { id: draw_id(tc), label: draw_label(tc) }),
        },
        1 => Edit::RenameSection { section: draw_id(tc), label: draw_label(tc) },
        2 => Edit::DeleteSection { section: draw_id(tc) },
        3 => Edit::AddGroup { section: draw_id(tc), group: draw_id(tc), label: draw_label(tc) },
        4 => Edit::RenameGroup { group: draw_id(tc), label: draw_label(tc) },
        5 => Edit::DeleteGroup { group: draw_id(tc) },
        6 => {
            let groups = (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(3))).map(|_| draw_id(tc)).collect();
            let to = match tc.draw(gs::booleans()) {
                true => GroupsTo::Section { section: draw_id(tc), after: tc.draw(gs::booleans()).then(|| draw_id(tc)) },
                false => GroupsTo::NewSection { section: draw_id(tc) },
            };
            Edit::MoveGroups { groups, to }
        }
        7 => Edit::AddPin {
            group: draw_id(tc),
            index: draw_index(tc),
            ghost: draw_id(tc),
            pin: PinFacts { label: draw_label(tc), compact: tc.draw(gs::booleans()), ..PinFacts::default() },
        },
        8 => Edit::MovePin { ghost: draw_id(tc), group: draw_id(tc), index: draw_index(tc) },
        9 => Edit::RemovePin { ghost: draw_id(tc) },
        _ => Edit::UpdatePin { ghost: draw_id(tc), pin: PinFacts { label: draw_label(tc), ..PinFacts::default() } },
    }
}

/// The settle invariant (#5117): after every edit, accepted or refused, the
/// stored entities read back as the locals the core shows; every run is
/// numbered from 0 (pins from their base); a section without a name of its
/// own shows its groups' names; exactly one group is the default and it
/// stays in a section; a workspace's home is a group that exists. A
/// refused edit changes nothing, and an accepted one that changes the
/// locals moves their generation once.
#[hegel::test(test_cases = 300)]
fn every_edit_leaves_the_locals_settled(tc: TestCase) {
    let mut sidebar = sidebar();
    sidebar.observe(vec![Workspace { id: tab_workspace_id(1), position: 0, name: "One".into(), selected: true }], vec![]);
    let workspace = tab_workspace_id(9);
    let new = Intent::NewWorkspace { workspace, name: None, home: Home { group: Some("a".into()), project: None } };
    assert!(matches!(sidebar.apply_intent(new), IntentReceipt::Accepted { .. }));
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(24));
    for _ in 0..steps {
        let edit_drawn = draw_edit(&tc);
        let (before, generation) = (sidebar.locals().clone(), sidebar.locals_generation());
        let accepted = edit(&mut sidebar, edit_drawn.clone()).is_ok();
        let locals = sidebar.locals();
        if !accepted {
            assert_eq!((locals, sidebar.locals_generation()), (&before, generation), "a refused {edit_drawn:?} changed nothing");
        } else {
            assert_eq!(*locals != before, sidebar.locals_generation() != generation, "{edit_drawn:?}");
        }
        assert_eq!(&Locals::of(sidebar.local_entities()), locals);
        let mut defaults = 0;
        for (s, section) in locals.sections.iter().enumerate() {
            assert_eq!(section.position, Some(s as u64));
            assert_eq!(section.named, section.label != group_names(&section.groups));
            for (g, group) in section.groups.iter().enumerate() {
                assert_eq!(group.position, Some(g as u64));
                defaults += group.default as usize;
                for (p, pin) in group.pins.iter().enumerate() {
                    assert_eq!(pin.position, Some(PIN_POSITION_BASE + p as u64));
                }
            }
        }
        assert_eq!(defaults, 1);
        let Some(EffectiveHome::Group(home)) = sidebar.workspace_life(workspace).unwrap().1 else { panic!("a local workspace's home") };
        assert!(locals.group(&home).is_some(), "{home} is a group");
    }
}
