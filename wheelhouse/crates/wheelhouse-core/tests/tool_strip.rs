//! The tool strip (docs/core/sidebar-design/tool-strip.md): one list of a
//! workspace's agents, views and what it goes to, under the sections its
//! template declares, each entry saying what it is or its state.
mod common;
use common::{entity, list, patch, refs, text, worker, Feed, CONFIG};
use wheelhouse_core::managed::ContentState;
use wheelhouse_core::sidebar::{Action, HostEffect, Workspace};
use wheelhouse_core::tool_strip::{DocumentTally, Opens, Place, ShownView, StripEntry};
use wheelhouse_core::{EntityRef, MetadataPatch, MetadataValue, Sidebar};

const DAILY: &str = include_str!("../../../data/sidebar/daily-driver.kdl");

/// Opens `subject`'s workspace as the host does.
fn open(sidebar: &mut Sidebar, subject: EntityRef) {
    let effects = sidebar.dispatch(Action::Activate { entity: subject }).unwrap();
    let [HostEffect::Materialize { request_id, .. }] = effects[..] else {
        panic!("expected materialize: {effects:?}");
    };
    sidebar.complete(request_id, Ok(Some(worker())));
    observe(sidebar);
}

fn observe(sidebar: &mut Sidebar) {
    sidebar.observe(vec![Workspace { id: worker(), position: 0, name: "W".into(), selected: true }], vec![]);
}

fn subject(kind: &str, id: &str, label: &str, parent: Option<EntityRef>, more: &[(&str, MetadataValue)]) -> MetadataPatch {
    let mut facts = vec![("display.label", text(label))];
    facts.extend(parent.map(|parent| ("subject.parent", refs(parent))));
    facts.extend(more.iter().cloned());
    patch(entity(kind, id), &facts)
}

fn convoy() -> EntityRef {
    entity("convoy", "c")
}

fn session(id: &str, label: &str, state: &str, doing: &str) -> MetadataPatch {
    subject("session", id, label, Some(convoy()), &[("subject.state", text(state)), ("card.badges", list(&[doing]))])
}

/// The convoy, with a seat for each of `agents`, as its fleet's tables give
/// it: each shows what its session's primary does.
fn seats(agents: &[&str]) -> MetadataPatch {
    let mut facts = vec![
        ("display.label".to_owned(), text("Strip")),
        ("subject.parent".to_owned(), refs(entity("project", "p"))),
        ("layout.version".to_owned(), text(&agents.join(" "))),
        ("layout.slots".to_owned(), list(agents)),
    ];
    for id in agents {
        for (field, value) in [("role", text("agent")), ("entity", refs(entity("session", id))), ("facet", text("primary"))] {
            facts.push((format!("layout.slot.{id}.{field}"), value));
        }
    }
    let facts: Vec<(&str, MetadataValue)> = facts.iter().map(|(key, value)| (key.as_str(), value.clone())).collect();
    patch(convoy(), &facts)
}

/// What attaches to session `id`: its terminal and, for one with a `thread`,
/// its conversation, which says what it is doing.
fn attach(id: &str, thread: bool) -> MetadataPatch {
    let mut facts =
        vec![("workspace.primary.state", text("ready")), ("workspace.primary.target", text(id)), ("action.primary.recipe", text("attach"))];
    if thread {
        facts.extend([
            ("layout.version", text("1")),
            ("layout.slots", list(&["conversation"])),
            ("layout.slot.conversation.state", text("ready")),
            ("layout.slot.conversation.target", text(id)),
            ("layout.slot.conversation.kind", text("agent-session")),
            ("layout.slot.conversation.endpoint", text("/run/a.sock")),
            ("layout.slot.conversation.thread", text(id)),
        ]);
    }
    patch(entity("session", id), &facts)
}

/// A convoy's workspace, open, with two agents in seats and one in none.
fn crew() -> Sidebar {
    let mut sidebar = Sidebar::new(DAILY).unwrap();
    sidebar.feed(
        100,
        [
            subject("project", "p", "Wheelhouse", None, &[]),
            seats(&["a", "b"]),
            attach("a", true),
            attach("b", false),
            session("a", "coder", "Live", "NeedsInput"),
            session("b", "reviewer", "Live", "Working"),
            session("extra", "helper", "Live", "Idle"),
            session("old", "gone", "Ended", "Idle"),
            subject("cr", "pr9", "#9", Some(convoy()), &[("change_request.readiness", text("ready_to_merge"))]),
            subject("issue", "i1", "#484", Some(convoy()), &[("subject.state", text("Open"))]),
        ],
    );
    open(&mut sidebar, convoy());
    sidebar
}

fn view(slot: &str, showing: bool, focused: bool) -> ShownView {
    ShownView { slot: slot.into(), showing, focused, ..ShownView::default() }
}

fn read(slot: &str, tallies: &[(&str, u32, u32)]) -> ShownView {
    let tallies = tallies.iter().map(|(key, done, of)| DocumentTally { key: (*key).into(), done: *done, of: *of }).collect();
    ShownView { documents: Some(tallies), ..view(slot, true, true) }
}

/// Each section's title, and `name: says` of each of its entries.
fn listed(sidebar: &Sidebar, views: &[ShownView]) -> Vec<(String, Vec<String>)> {
    let strip = sidebar.strip(worker(), views);
    let says = |entry: &StripEntry| format!("{}: {}", entry.name, entry.says);
    strip.sections.into_iter().map(|section| (section.title, section.entries.iter().map(says).collect())).collect()
}

fn entries(sidebar: &Sidebar, views: &[ShownView]) -> Vec<StripEntry> {
    sidebar.strip(worker(), views).sections.into_iter().flat_map(|section| section.entries).collect()
}

fn entry(sidebar: &Sidebar, views: &[ShownView], name: &str) -> StripEntry {
    entries(sidebar, views).into_iter().find(|entry| entry.name == name).unwrap_or_else(|| panic!("no entry {name}"))
}

fn section(title: &str, entries: &[&str]) -> (String, Vec<String>) {
    (title.into(), entries.iter().map(|entry| (*entry).to_owned()).collect())
}

#[test]
fn a_convoy_lists_its_agents_its_views_and_where_it_goes() {
    let sidebar = crew();
    let views = [read("a", &[("checklist", 2, 4)]), view("b", false, false)];
    assert_eq!(
        listed(&sidebar, &views),
        [
            section("Agents", &["coder: Waiting", "reviewer: Working", "helper: Idle"]),
            section("Views", &["Tasks: None yet", "Checklist: 2 of 4"]),
            section("Go to", &["Wheelhouse: Project", "#9: Ready to merge", "#484: Issue"]),
        ],
        "an agent in a seat is listed once, with its state, and not again as a related workspace; an ended one isn't"
    );
    let coder = entry(&sidebar, &views, "coder");
    assert_eq!((coder.attention, coder.focused, coder.opens), (true, true, Opens::Slot("a".into())));
    assert_eq!(coder.entity, Some(entity("session", "a")), "its card and menu are its session's");
    let helper = entry(&sidebar, &views, "helper");
    assert_eq!((helper.attention, helper.opens), (false, Opens::Entity), "one with no seat opens as its row does");
    let layout = sidebar.strip(worker(), &views).layout.unwrap();
    assert_eq!((layout.title.as_str(), layout.name.as_str(), layout.says.as_str()), ("Layout", "Agents and overview", ""));
}

#[test]
fn tasks_and_checklist_say_none_yet_then_count_and_nothing_moves() {
    let sidebar = crew();
    let keys = |views: &[ShownView]| entries(&sidebar, views).into_iter().map(|entry| entry.key).collect::<Vec<_>>();
    let empty = [read("a", &[])];
    let tasks = entry(&sidebar, &empty, "Tasks");
    assert_eq!((tasks.says.as_str(), tasks.weak, tasks.count), ("None yet", true, None));
    let opens = Opens::Document { host: "a".into(), key: "tasks".into() };
    assert_eq!(tasks.opens, opens, "an empty view opens all the same");
    let filled = [read("a", &[("tasks", 1, 3)])];
    let tasks = entry(&sidebar, &filled, "Tasks");
    assert_eq!((tasks.says.as_str(), tasks.weak, tasks.count), ("1 of 3", false, Some(2)));
    let done = entry(&sidebar, &[read("a", &[("tasks", 3, 3)])], "Tasks");
    assert_eq!((done.says.as_str(), done.count), ("3 of 3", None), "nothing is left to count");
    assert_eq!(keys(&empty), keys(&filled));
}

#[test]
fn what_an_agent_cannot_report_is_not_called_empty() {
    let sidebar = crew();
    let tasks = |sidebar: &Sidebar, views: &[ShownView]| {
        let entry = entry(sidebar, views, "Tasks");
        (entry.says, entry.opens == Opens::Nothing, !entry.why.is_empty())
    };
    // The agent in a terminal is in front.
    let terminal = [view("a", false, false), view("b", true, true)];
    assert_eq!(tasks(&sidebar, &terminal), ("Not reported".into(), true, true));
    // One whose thread the host hasn't read says so, and opens.
    assert_eq!(tasks(&sidebar, &[view("a", true, true)]), ("Not read yet".into(), false, false));
    let mut empty = Sidebar::new(DAILY).unwrap();
    empty.feed(100, [subject("convoy", "c", "Strip", None, &[])]);
    open(&mut empty, convoy());
    assert_eq!(tasks(&empty, &[]), ("No agent".into(), true, true));
    assert_eq!(listed(&empty, &[])[0].0, "Views", "a convoy with no agents isn't one itself");
    empty.feed(
        200,
        [patch(
            convoy(),
            &[
                ("workspace.primary.state", text("ready")),
                ("workspace.primary.target", text("c")),
                ("action.primary.recipe", text("attach")),
            ],
        )],
    );
    assert_eq!(entry(&empty, &[], "Agent").opens, Opens::Slot("primary".into()), "its own is named for what it is");
}

#[test]
fn documents_are_of_the_agent_in_front() {
    let mut sidebar = crew();
    sidebar.feed(200, [attach("b", true)]);
    let of = |views: &[ShownView]| entry(&sidebar, views, "Tasks").says;
    let (a, b) = (read("a", &[("tasks", 1, 2)]), read("b", &[("tasks", 3, 9)]));
    let unfocused = |view: &ShownView| ShownView { focused: false, ..view.clone() };
    assert_eq!(of(&[unfocused(&a), b.clone()]), "3 of 9", "the focused one's");
    assert_eq!(of(&[unfocused(&a), unfocused(&b)]), "1 of 2", "else the first on screen");

    // A document's own View keeps its agent in front, and is what the entry
    // shows rather than a second View.
    let slot = sidebar.add_host_document_slot(worker(), "b", "tasks", 0).unwrap();
    let views = [unfocused(&a), unfocused(&b), view(&slot, true, true)];
    let plan = sidebar.plan_slot(worker(), &slot, "").unwrap();
    assert_eq!(plan.state, ContentState::Updating, "a seat's agent is found as its own View finds it");
    let tasks = entry(&sidebar, &views, "Tasks");
    assert_eq!((tasks.says.as_str(), tasks.focused, tasks.opens), ("3 of 9", true, Opens::Slot(slot)));
    assert_eq!(entries(&sidebar, &views).iter().filter(|entry| entry.name == "Tasks").count(), 1);
}

#[test]
fn a_session_and_a_project_list_what_they_have() {
    let mut sidebar = crew();
    // The session's own workspace: its agent is itself, and its crew is where
    // it goes.
    let mut alone = Sidebar::new(DAILY).unwrap();
    alone.feed(
        100,
        [
            subject("convoy", "c", "Strip", None, &[("subject.state", text("Active"))]),
            subject(
                "session",
                "a",
                "coder",
                Some(convoy()),
                &[
                    ("subject.state", text("Live")),
                    ("card.badges", list(&["Working"])),
                    ("workspace.primary.state", text("ready")),
                    ("workspace.primary.target", text("a")),
                    ("action.primary.recipe", text("attach")),
                ],
            ),
        ],
    );
    open(&mut alone, entity("session", "a"));
    assert_eq!(
        listed(&alone, &[view("primary", true, true)]),
        [
            section("Agents", &["coder: Working"]),
            section("Views", &["Tasks: Not reported", "Checklist: Not reported"]),
            section("Go to", &["Strip: Active"]),
        ]
    );

    sidebar.feed(200, [subject("convoy", "done", "Done", Some(entity("project", "p")), &[("subject.state", text("Landed"))])]);
    sidebar.forget_workspace(worker());
    open(&mut sidebar, entity("project", "p"));
    let go_to = listed(&sidebar, &[]).pop().unwrap();
    assert_eq!(go_to, section("Go to", &["Strip: Convoy"]), "its unfinished crews");
}

#[test]
fn a_workspace_with_no_subject_lists_its_views_and_shows_when_one_is_hidden() {
    use wheelhouse_core::suggested_layout::{CommandLine, Content, LocalRecipe, RebindPolicy, ViewSpec};
    let mut sidebar = Sidebar::new(DAILY).unwrap();
    observe(&mut sidebar);
    sidebar.register_workspace(worker());
    for (slot, line) in [("u:1", "zsh"), ("u:2", "htop")] {
        let content = Content::Local(LocalRecipe::Command { line: CommandLine::Shell(line.into()), cwd: None });
        sidebar.set_slot(worker(), slot, ViewSpec { content, presentation: None, role: None }, RebindPolicy::Replace).unwrap();
    }
    let tab = |slot: &str, title: &str, showing| ShownView { title: title.into(), kind: "terminal".into(), ..view(slot, showing, showing) };
    let both = [tab("u:1", "~/src", true), tab("u:2", "", true)];
    assert_eq!(listed(&sidebar, &both), [section("Views", &["~/src: ", "Terminal: "])]);
    assert!(entries(&sidebar, &both).iter().all(|entry| entry.icon.as_deref() == Some("terminal")));
    let strip = sidebar.strip(worker(), &both);
    assert!(!strip.shown && strip.layout.is_none(), "all it holds is on screen");
    assert!(sidebar.strip(worker(), &[tab("u:1", "~/src", true), tab("u:2", "", false)]).shown);
}

/// A view whose kind and role nobody here knows.
#[test]
fn what_nobody_has_heard_of_still_has_a_name_and_says_what_it_is() {
    let config = format!(
        r#"{CONFIG}
workspace kind="ship" {{
  strip {{ section "Crew" {{ for "x" kind="star_chart" {{ match "flotilla.subject_of" of="ship"; }}; }}; }}
}}"#
    );
    let mut sidebar = Sidebar::new(&config).unwrap();
    let ship = entity("ship", "s");
    sidebar.feed(
        100,
        [
            patch(ship.clone(), &[("display.label", text("Ship"))]),
            patch(entity("star_chart", "north"), &[("flotilla.subject_of", refs(ship.clone()))]),
        ],
    );
    open(&mut sidebar, ship);
    let chart = entry(&sidebar, &[], "north");
    assert_eq!((chart.says.as_str(), chart.icon.as_deref()), ("Star chart", None), "a frontend gives it the plain mark");
    assert!(sidebar.strip(worker(), &[]).shown, "its kind declares a strip");
}

#[test]
fn a_removed_subject_keeps_its_strip_in_its_workspace_and_across_a_restart() {
    let sidebar = crew();
    let before = listed(&sidebar, &[]);
    let name = format!("workspace/{}", common::WORKER);
    let record = sidebar.export_record(&name).unwrap();
    let mut restarted = Sidebar::new(DAILY).unwrap();
    restarted.feed(300, [subject("project", "p", "Wheelhouse", None, &[])]);
    observe(&mut restarted);
    restarted.import_record(&name, &record).unwrap();
    let after = listed(&restarted, &[]);
    assert_eq!(after.last().unwrap().1[0], "Wheelhouse: Project", "{after:?}");
    assert_eq!(before.last().unwrap().0, after.last().unwrap().0);
}

#[test]
fn invalid_strips_are_rejected() {
    let convoy = |strip: &str| format!(r#"workspace kind="convoy" {{ strip {{ {strip} }}; }}"#);
    let of = |item: &str| convoy(&format!(r#"section "A" {{ {item}; }};"#));
    let cases = [
        ("a property on strip", r#"workspace kind="convoy" { strip open=true { }; }"#.to_owned()),
        ("an entry outside a section", convoy(r#"document "tasks";"#)),
        ("a section without a title", convoy("section { slots rest=true; };")),
        ("a section twice", convoy(r#"section "A" { }; section "A" { };"#)),
        ("strip twice", r#"workspace kind="convoy" { strip { }; strip { }; }"#.to_owned()),
        ("the default strip twice", "strip { }\nstrip { }".to_owned()),
        ("a layout title for a kind", convoy(r#"layout "Layout";"#)),
        ("a word for a kind", convoy(r#"word "a" text="b";"#)),
        ("a word without text", r#"strip { word "a"; }"#.to_owned()),
        ("a document twice", of(r#"document "tasks"; document "tasks""#)),
        ("a field in a section", of(r#"field "x" key="y""#)),
        ("an unknown matcher", of(r#"slots colour="red""#)),
        ("a nested loop", of(r#"for "vessel" kind="vessel" { for "issue" kind="issue"; }"#)),
        ("a field in a loop", of(r#"for "vessel" kind="vessel" { field "x" key="y"; }"#)),
        ("places of no slot", of("places")),
        ("places listed twice", of(r#"places key="t:a"; places key="t:a""#)),
        ("an unbound of", of(r#"for "vessel" kind="vessel" { match "k" of="vessel"; }"#)),
        ("the subject's own binding", of(r#"for "convoy" kind="convoy""#)),
        ("an undeclared visibility policy", of(r#"for "vessel" kind="vessel" visibility="nope""#)),
    ];
    for (what, config) in cases {
        assert!(Sidebar::new(&format!("{CONFIG}\n{config}")).is_err(), "{what} should be rejected");
    }
}

/// A View of a kind the strip knows nothing of, with places, and a
/// workspace that lists them.
const ATLAS: &str = r#"
workspace kind="atlas" name="Atlas" {
  slot "map" kind="scroll_region_fixture" link=""
  slot "index" kind="table" link="t:/tables/places"
  strip {
    section "Map" { places key="t:map"; };
    section "Views" { slots rest=true; };
  }
}
"#;

fn atlas() -> Sidebar {
    let mut sidebar = Sidebar::new(&format!("{CONFIG}\n{ATLAS}")).unwrap();
    sidebar.dispatch(Action::OpenTemplate { workspace: worker(), template: "atlas".into(), id: None, name: None }).unwrap();
    observe(&mut sidebar);
    sidebar
}

fn place(key: &str, name: &str, heading: &str, current: bool) -> Place {
    Place { key: key.into(), name: name.into(), icon: "map".into(), heading: heading.into(), current }
}

fn map(showing: bool, places: Vec<Place>) -> ShownView {
    ShownView { places, ..view("t:map", showing, false) }
}

#[test]
fn a_views_places_are_listed_under_their_headings() {
    let sidebar = atlas();
    let places = vec![
        place("north", "North", "", false),
        place("south", "South", "Seas", true),
        place("east", "East", "", false),
        place("peak", "Peak", "Hills", false),
    ];
    let views = [map(true, places.clone())];
    assert_eq!(
        listed(&sidebar, &views),
        [
            section("Map", &["North: "]),
            section("Seas", &["South: ", "East: "]),
            section("Hills", &["Peak: "]),
            section("Views", &["Index: Not shown"]),
        ],
        "a heading starts a section and lasts until the next; the View itself isn't listed again"
    );
    let south = entry(&sidebar, &views, "South");
    assert_eq!(south.opens, Opens::Place { slot: "t:map".into(), key: "south".into() });
    assert_eq!((south.icon.as_deref(), south.focused, south.weak), (Some("map"), true, false));
    assert!(!entry(&sidebar, &views, "North").focused);
    assert!(!entry(&sidebar, &[map(false, places)], "South").focused, "a View behind another tab shows nowhere");
    assert_eq!(sidebar.strip(worker(), &views).place_slots, ["t:map"]);
    assert!(crew().strip(worker(), &[]).place_slots.is_empty());
}

#[test]
fn a_view_without_places_is_listed_itself_and_the_list_may_change() {
    let sidebar = atlas();
    let none = [map(true, vec![])];
    assert_eq!(listed(&sidebar, &none), [section("Map", &["Map: "]), section("Views", &["Index: Not shown"])]);
    assert_eq!(entry(&sidebar, &none, "Map").opens, Opens::Slot("t:map".into()));
    assert!(sidebar.strip(worker(), &none).shown);

    // A list that grows, with long names, whose current one moves.
    let long = "A place whose name is far longer than any strip is wide, as a message's first line is";
    let mut places: Vec<Place> = (0..200).map(|i| place(&i.to_string(), &format!("{long} {i}"), "", i == 0)).collect();
    let before = entries(&sidebar, &[map(true, places.clone())]);
    places[0].current = false;
    places[150].current = true;
    places.push(place("200", "Newest", "", false));
    let after = entries(&sidebar, &[map(true, places)]);
    assert_eq!(after.len(), before.len() + 1);
    let keys = |entries: &[StripEntry]| entries.iter().map(|entry| entry.key.clone()).collect::<Vec<_>>();
    assert_eq!(keys(&after)[..200], keys(&before)[..200], "each keeps its key");
    assert_eq!(after.iter().filter(|entry| entry.focused).map(|entry| &entry.key).collect::<Vec<_>>(), ["place/t:map/150"]);
}

// Behaviour: the bundled Settings workspace lists Settings' places, then the
// Views that are no part of Settings, under their own heading.
#[test]
fn the_bundled_settings_workspace_lists_fleets_beside_settings() {
    let mut sidebar = Sidebar::new(DAILY).unwrap();
    sidebar.dispatch(Action::OpenTemplate { workspace: worker(), template: "settings".into(), id: None, name: None }).unwrap();
    observe(&mut sidebar);
    let mut settings = view("t:settings", true, true);
    settings.places = vec![place("theme", "Theme", "You", true), place("project", "Project", "Project", false)];
    let strip = sidebar.strip(worker(), &[settings, view("t:fleets", false, false)]);
    assert!(strip.shown);
    assert_eq!(strip.place_slots, ["t:settings"]);
    let listed: Vec<_> = strip.sections.iter().map(|section| (section.title.as_str(), section.entries.len())).collect();
    assert_eq!(listed, [("You", 1), ("Project", 1), ("Connected to", 1)]);
}

/// A sidebar placing convoys, their vessels and their change requests, each
/// kind by its own template (a lead vessel by another, which ours isn't);
/// issues it never places, so they take their kind's compact template. A
/// convoy's strip lists all three.
const CHIPS: &str = r#"
region "tree" root-template="title" form="compact" placement="tree"
template "title" slot="compact" node-kind="entity" { field "label" source="literal" value="Tree"; }
placement "tree" {
  for "convoy" kind="convoy" { apply-template "convoy/row"; }
}
template "convoy/row" {
  field "label" key="display.label"
  for "lead" kind="vessel" { match "flotilla.convoy" of="convoy"; match "test.lead" value="true"; apply-template "lead/row"; }
  for "vessel" kind="vessel" { match "flotilla.convoy" of="convoy"; apply-template "vessel/row"; }
  for "cr" kind="cr" { match "flotilla.subject_of" of="convoy"; apply-template "subject/row"; }
}
fragment "chip" {
  field "icon" key="presentation.icon" presents="icon"
  field "attention" key="status.attention" presents="attention"
  field "status" key="status.state" presents="status"
}
template "vessel/row" {
  field "label" key="display.label"
  use "chip"
  field "icon-override" source="literal" value="terminal" presents="icon"
}
template "lead/row" {
  field "label" key="display.label"
  field "icon-override" source="literal" value="gear" presents="icon"
}
template "subject/row" {
  field "label" key="display.label"
  use "chip"
}
template "issue/compact" slot="compact" node-kind="entity" {
  field "label" key="display.label"
  use "chip"
  field "icon-override" source="literal" value="code" presents="icon"
}
workspace kind="convoy" {
  strip {
    section "Related" { for "vessel" kind="vessel" { match "flotilla.convoy" of="convoy"; }; };
    section "Linked" {
      for "cr" kind="cr" { match "flotilla.subject_of" of="convoy"; };
      for "issue" kind="issue" { match "flotilla.subject_of" of="convoy"; };
    };
  }
}
"#;

// Behaviour (#447): a strip entry carries what a chip of its entity presents,
// from the same rules and the same template: the producer's
// `presentation.icon`, else the template's `icon-override`, else none; and
// its `status.state` and `status.attention`. Where the sidebar places the
// entity, the entry agrees with its node; where it never does, the entry
// still has its kind's template's presentation. Its card presents the same.
//
// The generator draws, for a vessel (template with an override, after a
// loop over lead vessels only, which it isn't), a change
// request (template without one) and an issue (never placed; its kind's
// compact template, with an override), each of: no icon, a symbolic one or
// a literal glyph; no status or one of two; attention unset, false or true.
#[hegel::test(test_cases = 100)]
fn a_strip_entry_presents_its_entity_as_its_chip_does(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let mut sidebar = Sidebar::new(CHIPS).unwrap();
    let convoy = entity("convoy", "c");
    let mut patches = vec![patch(convoy.clone(), &[("display.label", text("C"))])];
    let mut expected = vec![];
    for (kind, link, override_icon) in [
        ("vessel", "flotilla.convoy", Some("terminal")),
        ("cr", "flotilla.subject_of", None),
        ("issue", "flotilla.subject_of", Some("code")),
    ] {
        let icon = [None, Some("review"), Some("★")][tc.draw(gs::integers::<usize>().max_value(2))];
        let status = [None, Some("running"), Some("ci_failing")][tc.draw(gs::integers::<usize>().max_value(2))];
        let attention = [None, Some(false), Some(true)][tc.draw(gs::integers::<usize>().max_value(2))];
        let mut facts = vec![("display.label", text(kind)), (link, refs(convoy.clone()))];
        facts.extend(icon.map(|icon| ("presentation.icon", text(icon))));
        facts.extend(status.map(|status| ("status.state", text(status))));
        facts.extend(attention.map(|attention| ("status.attention", MetadataValue::Bool(attention))));
        patches.push(patch(entity(kind, "x"), &facts));
        expected.push((format!("{kind}/x"), icon.or(override_icon).map(str::to_owned), status.map(str::to_owned), attention == Some(true)));
    }
    sidebar.feed(100, patches);
    open(&mut sidebar, convoy);
    let strip = entries(&sidebar, &[]);
    let presented: Vec<_> = strip
        .iter()
        .map(|entry| {
            let entity = entry.entity.as_ref().unwrap();
            (format!("{}/{}", entity.kind, entity.id), entry.icon.clone(), entry.status.clone(), entry.attention)
        })
        .collect();
    assert_eq!(presented, expected);

    let snapshot = sidebar.snapshot();
    let placed = common::nodes(&snapshot.surface);
    for entry in &strip {
        let entity = entry.entity.as_ref().unwrap();
        let drawn = |of: &wheelhouse_core::presentation::Presented| (of.icon.clone(), of.status.clone(), of.attention);
        let ours = (entry.icon.clone(), entry.status.clone(), entry.attention);
        let node = placed.iter().find(|node| node.entity == *entity);
        match entity.kind.as_str() {
            "issue" => assert!(node.is_none(), "the sidebar never places an issue"),
            _ => assert_eq!(Some(&ours), node.map(|node| drawn(&node.content.presented)).as_ref(), "{} as its chip", entity.kind),
        }
        // Its card, which opens beside it, presents the same.
        let card = sidebar.detail_card(entity).expect("a listed entity has a card");
        assert_eq!(drawn(&card.presented), ours, "{}'s card as its entry", entity.kind);
    }
}
