use super::*;
use crate::FactMap;
use std::rc::Rc;

fn entity(kind: &str, id: &str) -> EntityRef {
    EntityRef::local(kind, id)
}
fn text(value: &str) -> MetadataValue {
    MetadataValue::Text(value.into())
}
fn list(values: &[&str]) -> MetadataValue {
    MetadataValue::StringList(values.iter().map(|v| v.to_string()).collect())
}
fn facts(pairs: impl IntoIterator<Item = (&'static str, MetadataValue)>) -> FactMap {
    pairs.into_iter().map(|(k, v)| (k.into(), v)).collect()
}
fn convoy() -> EntityRef {
    entity("convoy", "c")
}
fn parse_ok(facts: &FactMap) -> SuggestedLayout {
    parse(&convoy(), facts, PrimarySlot::IfPublished).unwrap().unwrap()
}
fn parse_err(facts: &FactMap) -> LayoutError {
    parse(&convoy(), facts, PrimarySlot::IfPublished).unwrap_err()
}
fn primary_facts() -> FactMap {
    facts([
        ("workspace.primary.state", text("ready")),
        ("workspace.primary.target", text("vessel:v1")),
        ("action.primary.recipe", text("flotilla attach v1")),
        ("git.root", text("/work")),
    ])
}
/// A minimal valid two-slot layout: one local command and one facet.
fn two_slots() -> FactMap {
    facts([
        ("layout.version", text("7")),
        ("layout.slots", list(&["shell", "pr"])),
        ("layout.slot.shell.kind", text("command")),
        ("layout.slot.shell.argv.0", text("git")),
        ("layout.slot.shell.argv.1", text("status")),
        ("layout.slot.shell.cwd", text("/work")),
        ("layout.slot.pr.entity", MetadataValue::EntityRefs(vec![entity("cr", "gh/o/r!1")])),
        ("layout.slot.pr.facet", text("review")),
        ("layout.slot.pr.state", text("ready")),
        ("layout.slot.pr.target", text("cr:1")),
        ("layout.slot.pr.kind", text("url")),
        ("layout.slot.pr.url", text("https://example.test/1")),
    ])
}
fn with<K: Into<Rc<str>>>(mut base: FactMap, pairs: impl IntoIterator<Item = (K, MetadataValue)>) -> FactMap {
    base.extend(pairs.into_iter().map(|(k, v)| (k.into(), v)));
    base
}
fn without(mut base: FactMap, keys: &[&str]) -> FactMap {
    for key in keys {
        base.remove(*key);
    }
    base
}

#[test]
fn no_layout_or_primary_facts_is_no_layout() {
    let facts = facts([("display.label", text("x"))]);
    assert_eq!(parse(&convoy(), &facts, PrimarySlot::IfPublished), Ok(None));
}

#[test]
fn primary_facts_alone_are_a_one_slot_layout() {
    let layout = parse_ok(&primary_facts());
    assert_eq!(layout.version, BaselineVersion::PrimaryOnly);
    assert_eq!(layout.arrangement, None);
    assert_eq!(
        layout.slots,
        vec![Slot {
            key: "primary".into(),
            spec: ViewSpec {
                content: Content::ProviderFacet { entity: convoy(), facet: "primary".into() },
                presentation: None,
                role: Some("agent".into())
            },
            rebind: RebindPolicy::Replace,
            resolution: SlotResolution::Ready {
                target: Some("vessel:v1".into()),
                recipe: LocalRecipe::Command { line: CommandLine::Shell("flotilla attach v1".into()), cwd: Some("/work".into()) },
            },
        }]
    );
}

// The same reading as managed primary content: held, and every incomplete or
// malformed ready resolution, keep the slot but make it unresolved.
#[test]
fn primary_resolution_follows_managed_content_rules() {
    let held = with(primary_facts(), [("workspace.primary.state", text("held"))]);
    assert_eq!(parse_ok(&held).slots[0].resolution, SlotResolution::Held);
    for broken in [
        with(primary_facts(), [("workspace.primary.state", text("bogus"))]),
        with(primary_facts(), [("workspace.primary.target", text(""))]),
        without(primary_facts(), &["action.primary.recipe"]),
        with(primary_facts(), [("action.primary.recipe", MetadataValue::Bool(true))]),
    ] {
        let layout = parse_ok(&broken);
        assert_eq!(layout.slots.len(), 1);
        assert_eq!(layout.slots[0].resolution, SlotResolution::Unavailable);
    }
    let no_cwd = without(primary_facts(), &["git.root"]);
    assert!(matches!(&parse_ok(&no_cwd).slots[0].resolution, SlotResolution::Ready { recipe: LocalRecipe::Command { cwd: None, .. }, .. }));
    // Without a state there is no primary slot, as there is no desired content.
    let stateless = without(primary_facts(), &["workspace.primary.state"]);
    assert_eq!(parse(&convoy(), &stateless, PrimarySlot::IfPublished), Ok(None));
}

#[test]
fn local_and_facet_slots_parse_without_an_arrangement() {
    let layout = parse_ok(&two_slots());
    assert_eq!(layout.version, BaselineVersion::Published("7".into()));
    assert_eq!(layout.arrangement, None);
    let shell = layout.slot("shell").unwrap();
    let command = LocalRecipe::Command { line: CommandLine::Argv(vec!["git".into(), "status".into()]), cwd: Some("/work".into()) };
    assert_eq!(shell.spec.content, Content::Local(command.clone()));
    assert_eq!(shell.resolution, SlotResolution::Ready { target: None, recipe: command });
    let pr = layout.slot("pr").unwrap();
    assert_eq!(pr.spec.content, Content::ProviderFacet { entity: entity("cr", "gh/o/r!1"), facet: "review".into() });
    assert_eq!(
        pr.resolution,
        SlotResolution::Ready { target: Some("cr:1".into()), recipe: LocalRecipe::Url { url: "https://example.test/1".into() } }
    );
}

#[test]
fn every_local_recipe_kind_parses() {
    let layout = parse_ok(&facts([
        ("layout.version", text("1")),
        ("layout.slots", list(&["sh", "doc", "web", "game"])),
        ("layout.slot.sh.kind", text("command")),
        ("layout.slot.sh.command", text("make test")),
        ("layout.slot.doc.kind", text("file")),
        ("layout.slot.doc.path", text("/r/notes.md")),
        ("layout.slot.web.kind", text("url")),
        ("layout.slot.web.url", text("https://luchs.test/page")),
        ("layout.slot.game.kind", text("jackstay")),
        ("layout.slot.game.launcher", text("retroarch")),
        ("layout.slot.game.endpoint", text("lab:4711")),
        ("layout.slot.game.presentation", text("stream")),
        ("layout.slot.game.rebind", text("ask")),
    ]));
    let recipes: Vec<_> = layout.slots.iter().map(|s| s.spec.content.clone()).collect();
    assert_eq!(
        recipes,
        vec![
            Content::Local(LocalRecipe::Command { line: CommandLine::Shell("make test".into()), cwd: None }),
            Content::Local(LocalRecipe::File { path: "/r/notes.md".into() }),
            Content::Local(LocalRecipe::Url { url: "https://luchs.test/page".into() }),
            Content::Local(LocalRecipe::Jackstay { launcher: "retroarch".into(), endpoint: "lab:4711".into() }),
        ]
    );
    let game = layout.slot("game").unwrap();
    assert_eq!(game.spec.presentation.as_deref(), Some("stream"));
    assert_eq!(game.rebind, RebindPolicy::Ask);
}

#[test]
fn argv_is_preferred_over_shell_text() {
    let both = with(two_slots(), [("layout.slot.shell.command", text("legacy"))]);
    assert!(matches!(
        &parse_ok(&both).slot("shell").unwrap().spec.content,
        Content::Local(LocalRecipe::Command { line: CommandLine::Argv(_), .. })
    ));
}

// Incomplete facet resolution never invalidates the layout's spec.
#[test]
fn facet_resolution_problems_make_the_slot_unavailable() {
    for broken in [
        without(two_slots(), &["layout.slot.pr.state"]),
        with(two_slots(), [("layout.slot.pr.state", text("bogus"))]),
        without(two_slots(), &["layout.slot.pr.target"]),
        without(two_slots(), &["layout.slot.pr.url"]),
        with(two_slots(), [("layout.slot.pr.kind", text("teleport"))]),
        with(two_slots(), [("layout.slot.pr.state", MetadataValue::Integer(1))]),
    ] {
        let layout = parse_ok(&broken);
        assert_eq!(layout.slot("pr").unwrap().resolution, SlotResolution::Unavailable);
        assert!(matches!(layout.slot("shell").unwrap().resolution, SlotResolution::Ready { .. }));
    }
    let held = without(
        with(two_slots(), [("layout.slot.pr.state", text("held"))]),
        &["layout.slot.pr.kind", "layout.slot.pr.url", "layout.slot.pr.target"],
    );
    assert_eq!(parse_ok(&held).slot("pr").unwrap().resolution, SlotResolution::Held);
}

#[test]
fn local_slots_may_be_held() {
    let held = with(two_slots(), [("layout.slot.shell.state", text("held"))]);
    assert_eq!(parse_ok(&held).slot("shell").unwrap().resolution, SlotResolution::Held);
}

#[test]
fn primary_joins_a_published_layout() {
    // Unlisted, it leads the slot order.
    let joined = parse_ok(&with(two_slots(), primary_facts()));
    let keys: Vec<_> = joined.slots.iter().map(|s| s.key.as_str()).collect();
    assert_eq!(keys, ["primary", "shell", "pr"]);
    assert_eq!(joined.version, BaselineVersion::Published("7".into()));
    // Listed, it takes its listed position.
    let listed = with(with(two_slots(), primary_facts()), [("layout.slots", list(&["shell", "primary", "pr"]))]);
    let keys: Vec<_> = parse_ok(&listed).slots.iter().map(|s| s.key.clone()).collect();
    assert_eq!(keys, ["shell", "primary", "pr"]);
    // Listed without its facts is a torn publication.
    let torn = with(two_slots(), [("layout.slots", list(&["shell", "primary", "pr"]))]);
    assert_eq!(parse_err(&torn), LayoutError::MissingPrimary);
    let reserved = with(with(two_slots(), primary_facts()), [("layout.slot.primary.kind", text("url"))]);
    assert!(matches!(parse_err(&reserved), LayoutError::ReservedPrimary { .. }));
}

#[test]
fn unknown_slot_fields_and_presentations_are_carried_or_ignored() {
    let layout = parse_ok(&with(
        two_slots(),
        [
            ("layout.slot.shell.future", MetadataValue::Bool(true)),
            ("layout.slot.pr.presentation", text("hologram")),
            ("layout.future", text("x")),
        ],
    ));
    assert_eq!(layout.slot("pr").unwrap().spec.presentation.as_deref(), Some("hologram"));
}

#[test]
fn slots_carry_their_role_and_the_primary_defaults_by_subject_kind() {
    let layout = parse_ok(&with(
        two_slots(),
        [("layout.slot.pr.role", text("review")), ("layout.slot.shell.role", text("")), ("layout.slot.pr.future", text("x"))],
    ));
    assert_eq!(layout.slot("pr").unwrap().spec.role.as_deref(), Some("review"));
    assert_eq!(layout.slot("shell").unwrap().spec.role, None, "an empty role is none");
    assert!(matches!(parse_err(&with(two_slots(), [("layout.slot.pr.role", list(&["a"]))])), LayoutError::WrongType { .. }));
    let primary = |kind: &str| {
        let layout = parse(&entity(kind, "x"), &FactMap::new(), PrimarySlot::Always).unwrap().unwrap();
        layout.slots[0].spec.role.clone()
    };
    assert_eq!(primary("vessel").as_deref(), Some("agent"));
    assert_eq!(primary("convoy").as_deref(), Some("agent"));
    assert_eq!(primary("project").as_deref(), Some("tui"));
    assert_eq!(primary("role").as_deref(), Some("tui"));
    assert_eq!(primary("issue"), None);
}

#[test]
fn a_view_spec_recorded_before_roles_reads_without_one() {
    let spec: ViewSpec = serde_json::from_str(r#"{"content":{"Local":{"Url":{"url":"https://example.test"}}},"presentation":null}"#)
        .expect("an old spec reads");
    assert_eq!(spec.role, None);
}

#[test]
fn malformed_specs_are_errors() {
    use LayoutError::*;
    let cases: Vec<(FactMap, LayoutError)> = vec![
        (without(two_slots(), &["layout.version"]), MissingFact { key: "layout.version".into() }),
        (without(two_slots(), &["layout.slots"]), MissingFact { key: "layout.slots".into() }),
        (with(two_slots(), [("layout.version", MetadataValue::Integer(7))]), WrongType { key: "layout.version".into(), expected: "text" }),
        (with(two_slots(), [("layout.slots", list(&["shell", "pr", "shell"]))]), DuplicateSlot { slot: "shell".into() }),
        (
            with(two_slots(), [("layout.slots", list(&["shell", "pr", "Bad.Key"]))]),
            InvalidId { key: "layout.slots".into(), id: "Bad.Key".into() },
        ),
        (with(two_slots(), [("layout.slots", list(&["shell"]))]), UnlistedSlot { key: "layout.slot.pr.entity".into() }),
        (without(two_slots(), &["layout.slot.pr.facet"]), IncompleteFacet { slot: "pr".into() }),
        (
            with(two_slots(), [("layout.slot.pr.entity", MetadataValue::EntityRefs(vec![entity("a", "1"), entity("b", "2")]))]),
            WrongType { key: "layout.slot.pr.entity".into(), expected: "exactly one entity ref" },
        ),
        (without(two_slots(), &["layout.slot.shell.kind"]), MissingFact { key: "layout.slot.shell.kind".into() }),
        (
            with(two_slots(), [("layout.slot.shell.kind", text("teleport"))]),
            InvalidValue { key: "layout.slot.shell.kind".into(), value: "teleport".into() },
        ),
        (without(two_slots(), &["layout.slot.shell.argv.0"]), ArgvGap { slot: "shell".into() }),
        (with(two_slots(), [("layout.slot.shell.argv.01", text("x"))]), ArgvGap { slot: "shell".into() }),
        (
            without(two_slots(), &["layout.slot.shell.argv.0", "layout.slot.shell.argv.1"]),
            MissingFact { key: "layout.slot.shell.argv.0".into() },
        ),
        (
            with(two_slots(), [("layout.slot.shell.rebind", text("sometimes"))]),
            InvalidValue { key: "layout.slot.shell.rebind".into(), value: "sometimes".into() },
        ),
        (
            with(two_slots(), [("layout.slot.shell.state", text("bogus"))]),
            InvalidValue { key: "layout.slot.shell.state".into(), value: "bogus".into() },
        ),
    ];
    for (facts, expected) in cases {
        assert_eq!(parse(&convoy(), &facts, PrimarySlot::IfPublished), Err(expected));
    }
}

fn arranged() -> FactMap {
    with(
        two_slots(),
        [
            ("layout.root", text("main")),
            ("layout.panel.main.axis", text("column")),
            ("layout.panel.main.children", list(&["top", "bottom"])),
            ("layout.panel.top.slots", list(&["shell"])),
            ("layout.panel.top.weight", MetadataValue::Integer(3)),
            ("layout.panel.bottom.slots", list(&["pr"])),
        ],
    )
}

#[test]
fn arrangement_parses_splits_tabs_weights_and_selection() {
    let arrangement = parse_ok(&arranged()).arrangement.unwrap();
    assert_eq!(arrangement.root, "main");
    assert_eq!(
        arrangement.panels["main"],
        Panel { weight: 1, node: PanelNode::Split { axis: Axis::Column, children: vec!["top".into(), "bottom".into()] } }
    );
    assert_eq!(
        arrangement.panels["top"],
        Panel { weight: 3, node: PanelNode::Tabs { slots: vec!["shell".into()], selected: "shell".into() } }
    );
    let tabs = with(
        arranged(),
        [
            ("layout.panel.main.children", list(&["top"])),
            ("layout.panel.top.slots", list(&["shell", "pr"])),
            ("layout.panel.top.selected", text("pr")),
        ],
    );
    let tabs = without(tabs, &["layout.panel.bottom.slots"]);
    assert_eq!(
        parse_ok(&tabs).arrangement.unwrap().panels["top"].node,
        PanelNode::Tabs { slots: vec!["shell".into(), "pr".into()], selected: "pr".into() }
    );
}

#[test]
fn arrangement_errors() {
    use LayoutError::*;
    let cases: Vec<(FactMap, LayoutError)> = vec![
        (with(arranged(), [("layout.panel.bottom.slots", list(&["x"]))]), UnknownSlot { panel: "bottom".into(), slot: "x".into() }),
        (with(arranged(), [("layout.panel.top.slots", list(&["shell", "pr"]))]), SlotInTwoPanels { slot: "pr".into() }),
        (without(arranged(), &["layout.root"]), MissingFact { key: "layout.root".into() }),
        (with(arranged(), [("layout.panel.main.children", list(&["top", "gone"]))]), UnknownPanel { panel: "gone".into() }),
        (with(arranged(), [("layout.panel.main.children", list(&["top", "top"]))]), PanelReused { panel: "top".into() }),
        (with(arranged(), [("layout.panel.main.children", list(&["top", "main"]))]), PanelReused { panel: "main".into() }),
        (with(arranged(), [("layout.panel.main.children", list(&["top"]))]), UnreachablePanel { panel: "bottom".into() }),
        (with(arranged(), [("layout.panel.main.slots", list(&["shell"]))]), PanelShape { panel: "main".into() }),
        (without(arranged(), &["layout.panel.main.axis"]), PanelShape { panel: "main".into() }),
        (with(arranged(), [("layout.panel.bottom.slots", list(&[]))]), PanelShape { panel: "bottom".into() }),
        (
            with(arranged(), [("layout.panel.main.axis", text("diagonal"))]),
            InvalidValue { key: "layout.panel.main.axis".into(), value: "diagonal".into() },
        ),
        (
            with(arranged(), [("layout.panel.top.weight", MetadataValue::Integer(0))]),
            InvalidValue { key: "layout.panel.top.weight".into(), value: "0".into() },
        ),
        (with(arranged(), [("layout.panel.top.selected", text("pr"))]), SelectedNotInPanel { panel: "top".into(), slot: "pr".into() }),
        (with(arranged(), [("layout.root", text("Main"))]), InvalidId { key: "layout.root".into(), id: "Main".into() }),
    ];
    for (facts, expected) in cases {
        assert_eq!(parse(&convoy(), &facts, PrimarySlot::IfPublished), Err(expected));
    }
}

// A slot the provider's arrangement does not place is still part of the
// layout; frontends place it by the default rule.
#[test]
fn unplaced_slots_are_allowed() {
    let facts = with(two_slots(), [("layout.root", text("only")), ("layout.panel.only.slots", list(&["shell"]))]);
    let layout = parse_ok(&facts);
    assert_eq!(layout.slots.len(), 2);
    assert_eq!(layout.arrangement.unwrap().panels.len(), 1);
}

// A workspace subject keeps its primary slot whatever the provider publishes:
// resolved from the opening recipe when there are no workspace.primary.*
// facts, and unavailable while there is no recipe either.
#[test]
fn a_subject_always_has_a_primary_slot() {
    let vessel = entity("vessel", "v1");
    let recipe = facts([("action.primary.recipe", text("flotilla attach v1")), ("git.root", text("/work"))]);
    let layout = parse(&vessel, &recipe, PrimarySlot::Always).unwrap().unwrap();
    assert_eq!(layout.version, BaselineVersion::PrimaryOnly);
    assert_eq!(
        layout.slots[0].resolution,
        SlotResolution::Ready {
            target: Some(vessel.action_target().to_string()),
            recipe: LocalRecipe::Command { line: CommandLine::Shell("flotilla attach v1".into()), cwd: Some("/work".into()) },
        }
    );
    let targeted = with(recipe.clone(), [("action.primary.target", text("vessel:elsewhere"))]);
    assert!(matches!(&parse(&vessel, &targeted, PrimarySlot::Always).unwrap().unwrap().slots[0].resolution,
        SlotResolution::Ready { target: Some(target), .. } if target == "vessel:elsewhere"));

    let bare = facts([("display.label", text("v1"))]);
    let layout = parse(&vessel, &bare, PrimarySlot::Always).unwrap().unwrap();
    assert_eq!(layout.slots.len(), 1);
    assert_eq!(layout.slots[0].key, "primary");
    assert_eq!(layout.slots[0].resolution, SlotResolution::Unavailable);
    // Not a subject: the same facts publish no layout.
    assert_eq!(parse(&vessel, &bare, PrimarySlot::IfPublished), Ok(None));
    // Published workspace.primary.* facts still win.
    let held = with(recipe, [("workspace.primary.state", text("held"))]);
    assert_eq!(parse(&vessel, &held, PrimarySlot::Always).unwrap().unwrap().slots[0].resolution, SlotResolution::Held);
}

fn cleat_slot() -> FactMap {
    facts([
        ("layout.version", text("1")),
        ("layout.slots", list(&["crew"])),
        ("layout.slot.crew.kind", text("cleat-binding")),
        ("layout.slot.crew.scope", text("vessel/v1")),
        ("layout.slot.crew.name", text("cleat/d1")),
        ("layout.slot.crew.session", text("s1")),
    ])
}
fn cleat() -> LocalRecipe {
    LocalRecipe::CleatBinding { scope: "vessel/v1".into(), name: "cleat/d1".into(), session: "s1".into() }
}

#[test]
fn a_cleat_binding_slot_parses_and_needs_every_field() {
    let crew = parse_ok(&cleat_slot());
    assert_eq!(crew.slot("crew").unwrap().spec.content, Content::Local(cleat()));
    for field in ["scope", "name", "session"] {
        let key = format!("layout.slot.crew.{field}");
        assert_eq!(parse_err(&without(cleat_slot(), &[key.as_str()])), LayoutError::MissingFact { key: key.clone() }, "{field}");
        assert_eq!(parse_err(&with(cleat_slot(), [(key.as_str(), text(""))])), LayoutError::MissingFact { key: key.clone() }, "{field}");
    }
}

// The session reaches `cleat` as one argument: it is never read as an option
// or split. Scope and name are Tender identity text and may hold `/`.
#[test]
fn cleat_binding_fields_are_usable_text() {
    for (field, value) in [("session", "-s"), ("session", "s 1"), ("scope", "vessel/\u{7}"), ("name", "cleat\n/d1")] {
        let key = format!("layout.slot.crew.{field}");
        assert_eq!(
            parse_err(&with(cleat_slot(), [(key.as_str(), text(value))])),
            LayoutError::InvalidValue { key: key.clone(), value: value.into() },
            "{field}={value:?}"
        );
        let direct = if field == "session" {
            "action.primary.direct.session".to_owned()
        } else {
            format!("action.primary.direct.publication.{field}")
        };
        let primary = with(with(primary_facts(), direct_facts()), [(direct.as_str(), text(value))]);
        assert!(
            matches!(&parse_ok(&primary).slots[0].resolution, SlotResolution::Ready { recipe: LocalRecipe::Command { .. }, .. }),
            "direct {field}={value:?} falls back to the command"
        );
    }
}

fn direct_facts() -> FactMap {
    facts([
        ("action.primary.direct.publication.scope", text("vessel/v1")),
        ("action.primary.direct.publication.name", text("cleat/d1")),
        ("action.primary.direct.publication.label", text("cleat")),
        ("action.primary.direct.session", text("s1")),
    ])
}

// wheelhouse#104, #789: a published Tender publication of the session's daemon
// opens the primary as a direct Cleat packet view, at the same target;
// anything less keeps the command.
#[test]
fn the_primary_prefers_a_complete_publication_to_its_command() {
    let vessel = entity("vessel", "v1");
    let recipe = facts([("action.primary.recipe", text("flotilla attach v1")), ("git.root", text("/work"))]);
    let resolution = |facts: &FactMap| parse(&vessel, facts, PrimarySlot::Always).unwrap().unwrap().slots[0].resolution.clone();
    let target = Some(vessel.action_target().to_string());
    let command = SlotResolution::Ready {
        target: target.clone(),
        recipe: LocalRecipe::Command { line: CommandLine::Shell("flotilla attach v1".into()), cwd: Some("/work".into()) },
    };
    let direct = SlotResolution::Ready { target: target.clone(), recipe: cleat() };
    assert_eq!(resolution(&with(recipe.clone(), direct_facts())), direct);
    // The publication alone is enough.
    assert_eq!(resolution(&direct_facts()), direct);
    // Published workspace.primary.* facts keep their target.
    let ready = with(with(primary_facts(), direct_facts()), [("workspace.primary.target", text("vessel:v1#2"))]);
    assert_eq!(parse_ok(&ready).slots[0].resolution, SlotResolution::Ready { target: Some("vessel:v1#2".into()), recipe: cleat() });
    // Only `reason`: the command recipe.
    let reason = with(recipe.clone(), [("action.primary.direct.reason", text("no Tender instance reachable"))]);
    assert_eq!(resolution(&reason), command);
    for key in ["publication.scope", "publication.name", "publication.label", "session"] {
        let key = format!("action.primary.direct.{key}");
        assert_eq!(resolution(&without(with(recipe.clone(), direct_facts()), &[key.as_str()])), command, "without {key}");
        assert_eq!(resolution(&with(with(recipe.clone(), direct_facts()), [(key.as_str(), text(""))])), command, "empty {key}");
    }
    // Tender doesn't interpret labels; only a `cleat` publication opens here.
    let foreign = with(with(recipe.clone(), direct_facts()), [("action.primary.direct.publication.label", text("agent"))]);
    assert_eq!(resolution(&foreign), command);
    // The host-path facts of flotilla before #4401 are not read.
    let host_path = with(
        recipe,
        [
            ("action.primary.direct.transport", text("ssh")),
            ("action.primary.direct.host", text("robert@feta")),
            ("action.primary.direct.runtime_root", text("/run/cleat")),
            ("action.primary.direct.daemon", text("d1")),
            ("action.primary.direct.session", text("s1")),
        ],
    );
    assert_eq!(resolution(&host_path), command);
}

// Workspace records persist View Specs: a Cleat binding round-trips.
#[test]
fn a_cleat_binding_view_spec_round_trips_through_serde() {
    let spec = ViewSpec { content: Content::Local(cleat()), presentation: Some("terminal".into()), role: None };
    let json = serde_json::to_string(&spec).unwrap();
    assert_eq!(serde_json::from_str::<ViewSpec>(&json).unwrap(), spec);
}

// Layouts saved before #789 hold the host-path session. They decode, and open
// through the command that reached the session.
#[test]
fn a_saved_host_path_cleat_session_decodes_to_its_command() {
    let local = r#"{"CleatSession":{"transport":"local","host":"feta","runtime_root":"/run/cleat","daemon":"d1","session":"s1"}}"#;
    let argv =
        |words: &[&str]| LocalRecipe::Command { line: CommandLine::Argv(words.iter().map(|w| (*w).to_owned()).collect()), cwd: None };
    assert_eq!(
        serde_json::from_str::<LocalRecipe>(local).unwrap(),
        argv(&["cleat", "--runtime-root", "/run/cleat", "--server", "d1", "attach", "--no-create", "--", "s1"])
    );
    let hostile = r#"{"CleatSession":{"transport":"local","host":"feta","runtime_root":"/run/cleat","daemon":"-x","session":"s1"}}"#;
    assert_eq!(serde_json::from_str::<LocalRecipe>(hostile).unwrap(), argv(&["false"]));
    let ssh = r#"{"CleatSession":{"transport":"ssh","host":"robert@feta","runtime_root":"/run/cleat","daemon":"d1","session":"it's"}}"#;
    assert_eq!(
        serde_json::from_str::<LocalRecipe>(ssh).unwrap(),
        argv(&[
            "ssh",
            "-t",
            "--",
            "robert@feta",
            r"'cleat' '--runtime-root' '/run/cleat' '--server' 'd1' 'attach' '--no-create' '--' 'it'\''s'"
        ])
    );
}

fn agent_slot(extra: &[(&'static str, &str)]) -> FactMap {
    let base = facts([
        ("layout.version", text("1")),
        ("layout.slots", list(&["chat"])),
        ("layout.slot.chat.kind", text("agent-session")),
        ("layout.slot.chat.endpoint", text("/run/producer.sock")),
        ("layout.slot.chat.thread", text("t1")),
    ]);
    with(base, extra.iter().map(|(key, value)| (*key, text(value))))
}

fn agent_content(facts: &FactMap) -> Result<LocalRecipe, LayoutError> {
    parse(&convoy(), facts, PrimarySlot::IfPublished).map(|layout| match &layout.unwrap().slot("chat").unwrap().spec.content {
        Content::Local(recipe) => recipe.clone(),
        other => panic!("not local: {other:?}"),
    })
}

fn published_agent_slot() -> FactMap {
    let base = agent_slot(&[]);
    let base = without(base, &["layout.slot.chat.endpoint"]);
    with(
        base,
        [
            ("layout.slot.chat.scope", text("vessel/v1")),
            ("layout.slot.chat.name", text("agent/p1")),
            ("layout.slot.chat.label", text("agent-view")),
        ],
    )
}

#[test]
fn a_published_agent_session_parses_and_needs_every_field() {
    let published = LocalRecipe::AgentBinding { scope: "vessel/v1".into(), name: "agent/p1".into(), thread: "t1".into() };
    assert_eq!(agent_content(&published_agent_slot()), Ok(published));
    let empty_scope = agent_content(&with(published_agent_slot(), [("layout.slot.chat.scope", text(""))]));
    assert_eq!(empty_scope, Err(LayoutError::MissingFact { key: "layout.slot.chat.scope".into() }));
    for field in ["name", "label", "thread"] {
        let key = format!("layout.slot.chat.{field}");
        let missing = Err(LayoutError::MissingFact { key: key.clone() });
        assert_eq!(agent_content(&without(published_agent_slot(), &[key.as_str()])), missing, "{field}");
        assert_eq!(agent_content(&with(published_agent_slot(), [(key.as_str(), text(""))])), missing, "{field}");
    }
}

#[test]
fn a_published_agent_session_refuses_a_foreign_label_or_a_direct_endpoint() {
    for (key, value) in [("label", "cleat"), ("endpoint", "/run/producer.sock"), ("host", "feta")] {
        let key = format!("layout.slot.chat.{key}");
        assert_eq!(
            agent_content(&with(published_agent_slot(), [(key.as_str(), text(value))])),
            Err(LayoutError::InvalidValue { key: key.clone(), value: value.into() }),
            "{key}"
        );
    }
}

#[test]
fn a_saved_conversation_names_its_session_and_whose_flotillad_unless_it_is_this_machines() {
    let slot = |fields: &[(&'static str, &str)]| {
        let base = without(agent_slot(&[("layout.slot.chat.kind", "saved-conversation")]), &["layout.slot.chat.endpoint"]);
        agent_content(&with(base, fields.iter().map(|(key, value)| (*key, text(value)))))
    };
    const SESSION: (&str, &str) = ("layout.slot.chat.session", "host:feta/convoy:c%231/role:coder/session:s%231");
    let saved = |daemon: &str| LocalRecipe::SavedConversation { daemon: daemon.into(), session: SESSION.1.into() };
    assert_eq!(slot(&[SESSION]), Ok(saved("")));
    let published = "tender/ab12:flotilla/http/f/h";
    assert_eq!(slot(&[SESSION, ("layout.slot.chat.daemon", published)]), Ok(saved(published)));
    assert_eq!(slot(&[]), Err(LayoutError::MissingFact { key: SESSION.0.into() }));
    assert_eq!(slot(&[(SESSION.0, "a\nb")]), Err(LayoutError::InvalidValue { key: SESSION.0.into(), value: "a\nb".into() }));
}

// A slot with only today's two fields, or a layout saved before #737
// without `transport` and `host`, is a local session (#737).
#[test]
fn an_agent_session_without_a_transport_is_local() {
    let local = LocalRecipe::AgentSession {
        transport: CleatTransport::Local,
        host: String::new(),
        endpoint: "/run/producer.sock".into(),
        thread: "t1".into(),
    };
    assert_eq!(agent_content(&agent_slot(&[])), Ok(local.clone()));
    let saved = r#"{"AgentSession":{"endpoint":"/run/producer.sock","thread":"t1"}}"#;
    assert_eq!(serde_json::from_str::<LocalRecipe>(saved).unwrap(), local);
    let ssh = [("layout.slot.chat.transport", "ssh"), ("layout.slot.chat.host", "feta")];
    let LocalRecipe::AgentSession { transport, host, .. } = agent_content(&agent_slot(&ssh)).unwrap() else { panic!("agent session") };
    assert_eq!((transport, host.as_str()), (CleatTransport::Ssh, "feta"));
    let mosh = agent_slot(&[("layout.slot.chat.transport", "mosh"), ("layout.slot.chat.host", "feta")]);
    assert_eq!(agent_content(&mosh), Err(LayoutError::InvalidValue { key: "layout.slot.chat.transport".into(), value: "mosh".into() }));
}

/// An agent session slot is accepted exactly when ssh could take its
/// fields (#737): a local one has no host; over ssh the host is one
/// argument never read as an option, and the endpoint an absolute path `-L`
/// reads whole. Each field is a usable value with at most one drawn flaw,
/// so every rule is crossed alone as well as with the others.
#[hegel::test(test_cases = 400)]
fn agent_session_fields_are_accepted_only_when_ssh_takes_them_whole(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let flaws = ["", "empty", "-", " ", "\t", "\n", "\u{7}", ":", "relative"];
    let flawed = |tc: &hegel::TestCase, good: &str| -> String {
        let flaw = tc.draw(gs::sampled_from(&flaws[..]));
        let at = tc.draw(gs::integers::<usize>().max_value(good.len()));
        match flaw {
            "" => good.to_owned(),
            "empty" => String::new(),
            "-" => format!("-{good}"),
            "relative" => good.trim_start_matches('/').to_owned(),
            other => format!("{}{other}{}", &good[..at], &good[at..]),
        }
    };
    let ssh = tc.draw(gs::booleans());
    let host = if ssh || tc.draw(gs::booleans()) { flawed(&tc, "robert@feta") } else { String::new() };
    let endpoint = flawed(&tc, "/run/agent/producer.sock");
    let argument = !host.is_empty() && !host.starts_with('-') && !host.chars().any(|c| c.is_whitespace() || c.is_control());
    let path = endpoint.starts_with('/') && !endpoint.chars().any(|c| c == ':' || c.is_control());
    let usable = if ssh { argument && path } else { host.is_empty() && !endpoint.is_empty() };
    let mut extra = vec![("layout.slot.chat.endpoint", endpoint.as_str())];
    if ssh {
        extra.push(("layout.slot.chat.transport", "ssh"));
    }
    if !host.is_empty() {
        extra.push(("layout.slot.chat.host", host.as_str()));
    }
    let parsed = agent_content(&agent_slot(&extra));
    assert_eq!(parsed.is_ok(), usable, "ssh {ssh}, host {host:?}, endpoint {endpoint:?}: {parsed:?}");
}

/// Every document View Spec these tests read (#706, #777): each key in
/// both forms, relative to each host and absolute over both transports.
fn document_specs() -> Vec<Content> {
    let sessions = [
        LocalRecipe::AgentSession { transport: CleatTransport::Ssh, host: "feta".into(), endpoint: "/p.sock".into(), thread: "t1".into() },
        LocalRecipe::AgentSession {
            transport: CleatTransport::Local,
            host: String::new(),
            endpoint: "/p.sock".into(),
            thread: "t2".into(),
        },
    ];
    let mut out = vec![];
    for key in ["checklist", "tasks", "x-notes"] {
        let relative = ["primary", "chat", "a-1"].map(|host| Content::HostDocument { relative_to: host.into(), key: key.into() });
        out.extend(relative);
        out.extend(sessions.iter().map(|session| Content::Local(session.document(key).unwrap())));
    }
    out
}

fn document_facts(content: &Content) -> FactMap {
    let mut out = facts([("layout.version", text("1")), ("layout.slots", list(&["side"]))]);
    let fields: Vec<(&str, String)> = match content {
        Content::HostDocument { relative_to, key } => vec![("relative_to", relative_to.clone()), ("key", key.clone())],
        Content::Local(LocalRecipe::AgentDocument { transport, host, endpoint, thread, key }) => {
            let mut fields =
                vec![("kind", "agent-document".into()), ("endpoint", endpoint.clone()), ("thread", thread.clone()), ("key", key.clone())];
            if *transport == CleatTransport::Ssh {
                fields.extend([("transport", "ssh".into()), ("host", host.clone())]);
            }
            fields
        }
        other => panic!("{other:?}"),
    };
    out.extend(fields.into_iter().map(|(field, value)| (format!("layout.slot.side.{field}").into(), text(&value))));
    out
}

// Relative and absolute document specs round-trip through a Suggested
// Layout's facts and through serde, as saved workspaces keep them.
#[test]
fn document_specs_round_trip_through_layouts_and_serde() {
    for content in document_specs() {
        let layout = parse_ok(&document_facts(&content));
        let slot = layout.slot("side").unwrap();
        assert_eq!(slot.spec.content, content);
        let json = serde_json::to_string(&slot.spec).unwrap();
        assert_eq!(serde_json::from_str::<ViewSpec>(&json).unwrap(), slot.spec);
    }
}

// A relative spec names a slot key as layouts check them, never its own
// slot, and always a document.
#[test]
fn a_relative_spec_needs_another_valid_slot_and_a_key() {
    let relative = |pairs: &[(&'static str, &str)]| {
        let base = facts([("layout.version", text("1")), ("layout.slots", list(&["side"]))]);
        parse_err(&with(base, pairs.iter().map(|(k, v)| (*k, text(v)))))
    };
    let to = "layout.slot.side.relative_to";
    assert!(matches!(relative(&[(to, "Chat"), ("layout.slot.side.key", "tasks")]), LayoutError::InvalidId { .. }));
    assert!(matches!(relative(&[(to, "side"), ("layout.slot.side.key", "tasks")]), LayoutError::InvalidValue { .. }));
    assert!(matches!(relative(&[(to, "chat")]), LayoutError::MissingFact { .. }));
}
