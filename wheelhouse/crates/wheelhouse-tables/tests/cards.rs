//! Cards made from served tables: what each of four kinds of thing resolves
//! to in each shared Profile, what is read for them and when, and what an
//! idle poll costs.
mod support;

use std::collections::BTreeMap;

use binnacle_described::{Event, HostRequest, Listing};
use rigging_alloc::allocations;
use serde_json::{json, Value as Json};
use support::{asks, give, message, opened, random, PROVIDER, TEMPLATE};
use wheelhouse_core::card::{Card, Catalog, Choices, Content, Fact, KindProfiles, Mark, Relation, ROLES};
use wheelhouse_core::profiles::Setting;
use wheelhouse_core::{EntityRef, Sidebar};
use wheelhouse_tables::{Ask, Came, Provider, Reads, Slot};

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

const CREW: &str = "project:quay/convoy:c1";
const PR: &str = "forge:github/repo:org%2Fquay/cr:41";
const MACHINE: &str = "machine:crane";
const KILN: &str = "kiln:north";

fn field(name: &str, title: &str, declared: &str, roles: &[&str]) -> Json {
    json!({"name": name, "title": title, "type": declared, "roles": roles})
}

fn ranked(name: &str, title: &str, roles: &[&str], values: &[(&str, &str, Option<&str>)]) -> Json {
    let categories: Vec<Json> =
        values.iter().map(|(value, label, level)| json!({"value": value, "label": label, "level": level})).collect();
    json!({"name": name, "title": title, "type": "string", "roles": roles, "categories": categories})
}

fn key(field: &str, table: &str, of: &str, relation: Option<&str>) -> Json {
    let mut key = json!({"fields": [field], "reference": {"resource": table, "fields": [of]}});
    if let Some(relation) = relation {
        key["relation"] = json!(relation);
    }
    key
}

/// A flotillad: its tables' descriptions and rows, and what listing it gives.
#[derive(Default)]
struct Server {
    kinds: Vec<Json>,
    tables: Vec<(&'static str, Json, Vec<Json>)>,
}

impl Server {
    fn table(&mut self, kind: &str, name: &'static str, holds: &str, schema: Json, rows: Vec<Json>) {
        let marked = |is: bool| if is { vec![name] } else { vec![] };
        self.kinds.push(json!({"kind": kind, "root": name, "tables": [name],
            "subjects": marked(schema.get("subject").is_some() && holds != "unmarked"), "facets": marked(schema.get("facets").is_some())}));
        self.tables.push((name, schema, rows));
    }

    fn listing(&self) -> Json {
        let titles = BTreeMap::from([("agent_session", "Agents"), ("change_request", "Change requests"), ("host", "Hosts")]);
        let tables = self.tables.iter().map(|(name, schema, _)| {
            json!({"name": name, "title": titles.get(name), "foreignKeys": schema.get("foreignKeys").cloned().unwrap_or(json!([]))})
        });
        let listing = json!({"kinds": self.kinds, "tables": tables.collect::<Vec<_>>()});
        Listing::from_json(&listing).expect("a listing");
        listing
    }

    fn rows(&self, table: &str, clauses: &[String]) -> (Json, Vec<Json>) {
        let (_, schema, rows) = self.tables.iter().find(|(name, ..)| *name == table).expect(table);
        let kept = |row: &&Json| {
            clauses.iter().all(|clause| {
                let (field, value) = clause.split_once(" == ").expect("an equality");
                row[field.trim_matches('`')] == serde_json::from_str::<Json>(value).expect("a literal")
            })
        };
        (schema.clone(), rows.iter().filter(kept).cloned().collect())
    }
}

/// The server, a provider reading it, and the core that is fed.
struct Harbour {
    server: Server,
    provider: Provider,
    sidebar: Sidebar,
    now: u64,
    /// The watches open now, by their slots.
    open: BTreeMap<Slot, (String, Vec<String>)>,
}

impl Harbour {
    fn new(server: Server) -> Harbour {
        let (provider, sidebar) = (Provider::new(random), Sidebar::new(TEMPLATE).unwrap());
        let mut harbour = Harbour { server, provider, sidebar, now: 1_000, open: BTreeMap::new() };
        harbour.settle();
        harbour
    }

    fn pump(&mut self) {
        self.now += 10;
        self.provider.show_cards(0, self.sidebar.cards_shown(PROVIDER));
        let patches = self.provider.poll();
        self.sidebar.apply(self.now, PROVIDER, patches).unwrap();
        self.sidebar.give_cards(PROVIDER, self.provider.cards());
    }

    /// Serves what is asked until nothing is.
    fn settle(&mut self) {
        loop {
            self.pump();
            let asked = asks(&mut self.provider);
            if asked.is_empty() {
                break;
            }
            for (slot, ask) in asked {
                match ask {
                    Ask::Read(path, wait) if path == "/tables" && wait.is_zero() => {
                        give(&mut self.provider, slot, vec![Came::Read(self.server.listing().to_string().into_bytes())]);
                    }
                    Ask::Watch(HostRequest::OpenWatch(watch)) => {
                        let clauses: Vec<String> = watch.scope.wheres().iter().chain(&watch.wheres).cloned().collect();
                        let (schema, rows) = self.server.rows(&watch.table, &clauses);
                        self.open.insert(slot, (watch.table.clone(), clauses));
                        give(&mut self.provider, slot, opened(schema, rows));
                    }
                    Ask::Close => drop(self.open.remove(&slot)),
                    _ => {}
                }
            }
        }
    }

    /// The tables read only for cards, narrowed to the rows they need.
    fn narrow(&self) -> Vec<(&str, &[String])> {
        self.open.values().filter(|(_, clauses)| !clauses.is_empty()).map(|(table, clauses)| (table.as_str(), clauses.as_slice())).collect()
    }

    fn upsert(&mut self, table: &str, key: &str, row: Json) {
        let slots: Vec<Slot> = self.open.iter().filter(|(_, (open, _))| open == table).map(|(slot, _)| *slot).collect();
        for slot in slots {
            self.provider.receive(slot, message(json!({"type": "upsert", "key": [key], "row": row})));
        }
        self.settle();
    }

    fn show(&mut self, subjects: &[(&str, &str)]) {
        let entities: Vec<EntityRef> = subjects.iter().map(|(kind, id)| entity(kind, id)).collect();
        self.sidebar.show_cards(&entities);
        self.settle();
    }

    fn card(&self, kind: &str, id: &str, profile: &str) -> Card {
        let instance = Setting::profile(profile);
        self.sidebar.card(&entity(kind, id), &Choices { instance: Some(&instance), ..Choices::default() }).expect("a card")
    }
}

fn entity(kind: &str, id: &str) -> EntityRef {
    EntityRef::new(PROVIDER, kind, id)
}

const LIVE: &[(&str, &str, Option<&str>)] = &[("Live", "Live", None), ("Ended", "Ended", Some("neutral"))];
const ACTIVITY: &[(&str, &str, Option<&str>)] =
    &[("Working", "Working", None), ("NeedsInput", "Needs input", Some("warn")), ("Idle", "Idle", Some("neutral"))];

/// A fleet by flotilla's own columns and levels, with a table of machines that
/// names their addresses, as `host` doesn't yet, and one of kilns.
fn fleet() -> Server {
    let mut server = Server::default();
    server.table(
        "Project",
        "projects",
        "",
        json!({"fields": [field("metadata.name", "Name", "string", &["key"]), field("spec.display_name", "Title", "string", &["caption"]), field("address", "Address", "address", &[])],
            "primaryKey": ["metadata.name"], "subject": {"kind": "project", "field": "address"}}),
        vec![json!({"metadata.name": "quay", "spec.display_name": "Quay", "address": "project:quay"})],
    );
    server.table(
        "Convoy",
        "convoys",
        "",
        json!({"fields": [
                field("metadata.name", "Name", "string", &["key"]), field("address", "Address", "address", &[]),
                field("metadata.creationTimestamp", "Started", "datetime", &["time"]),
                field("spec.project_ref", "Project", "string", &[]), field("spec.title", "Title", "string", &["caption"]),
                field("spec.role", "Role", "string", &["caption"]), field("spec.workflow_ref", "Workflow", "string", &[]),
                ranked("status.phase", "Phase", &["state"], &[("Active", "Active", None), ("Landed", "Landed", Some("ok"))]),
                field("status.message", "Message", "string", &["badge"]),
                ranked("readiness", "Readiness", &[], &[("ready", "Ready", Some("ok")), ("blocked", "Blocked", Some("warn"))]),
                field("vessels.progress", "Vessels", "string", &[]),
                ranked("attention", "Attention", &[], &[("needs you", "Needs you", Some("warn"))]),
                field("attention.reason", "Why", "string", &[]), field("promises.open", "Open promises", "integer", &[]),
            ],
            "primaryKey": ["metadata.name"], "subject": {"kind": "convoy", "field": "address"},
            "foreignKeys": [key("spec.project_ref", "projects", "metadata.name", Some("parent"))]}),
        vec![json!({"metadata.name": "c1", "address": CREW, "metadata.creationTimestamp": "1970-01-01T01:00:00Z", "spec.project_ref": "quay",
            "spec.title": "Rebuild the crane", "spec.role": "coder", "spec.workflow_ref": "crew", "status.phase": "Active", "status.message": "2 of 3 steps",
            "readiness": "ready", "vessels.progress": "1/2", "attention": null, "attention.reason": null, "promises.open": 2})],
    );
    server.table(
        "Vessel",
        "vessels",
        "",
        json!({"fields": [field("metadata.name", "Name", "string", &["key"]), field("address", "Address", "address", &[]), field("spec.convoy_ref", "Convoy", "string", &["identity"]),
                field("spec.vessel_name", "Vessel", "string", &["caption"]), field("host", "Host", "string", &["identity"]),
                ranked("status.phase", "Phase", &["state"], &[("Ready", "Ready", Some("ok"))])],
            "primaryKey": ["metadata.name"], "subject": {"kind": "vessel", "field": "address"},
            "foreignKeys": [key("spec.convoy_ref", "convoys", "metadata.name", Some("parent")), key("host", "host", "resource.name", None)]}),
        vec![json!({"metadata.name": "v1", "address": "project:quay/convoy:c1/vessel:work", "spec.convoy_ref": "c1", "spec.vessel_name": "work", "host": "feta", "status.phase": "Ready"})],
    );
    server.table(
        "Host",
        "host",
        "",
        json!({"fields": [field("resource.name", "Name", "string", &["key", "identity"]), field("display_name", "Name", "string", &["caption"])], "primaryKey": ["resource.name"]}),
        vec![json!({"resource.name": "feta", "display_name": "Feta"}), json!({"resource.name": "brie", "display_name": "Brie"})],
    );
    let session = |name: &str, role: &str, activity: &str| {
        json!({"resource.name": name, "convoy": "c1", "role": role, "state": "Live", "activity": activity, "activity_since": "1970-01-01T02:00:00Z",
            "harness": "claude", "address": format!("host:feta/convoy:c1/role:{role}/session:{name}")})
    };
    server.table(
        "AgentSession",
        "agent_session",
        "",
        json!({"fields": [field("resource.name", "Name", "string", &["key"]), field("convoy", "Convoy", "string", &["ref"]), field("role", "Role", "string", &["caption"]),
                ranked("state", "State", &["state"], LIVE), ranked("activity", "Activity", &["badge"], ACTIVITY),
                field("activity_since", "Since", "datetime", &["time"]), field("harness", "Harness", "string", &[]), field("address", "Address", "address", &[])],
            "primaryKey": ["resource.name"], "subject": {"kind": "session", "field": "address"},
            "foreignKeys": [key("convoy", "convoys", "metadata.name", Some("parent"))]}),
        vec![session("s1", "coder", "Working"), session("s2", "reviewer", "Idle")],
    );
    server.table(
        "TerminalSession",
        "terminal_session",
        "",
        json!({"fields": [field("resource.name", "Name", "string", &["key"]), field("agent_session", "Agent", "string", &["ref"]), field("name", "Endpoint", "string", &[]),
                field("source_adapter", "Agent", "string", &["badge"]), field("source_model", "Model", "string", &["badge"])],
            "primaryKey": ["resource.name"], "foreignKeys": [key("agent_session", "agent_session", "resource.name", Some("facet-of"))],
            "facets": [{"recipe": "cleat-session", "label": "Terminal", "presentation": "terminal", "endpoint": {"name": "name"}}]}),
        vec![json!({"resource.name": "t1", "agent_session": "s1", "name": "cleat", "source_adapter": "Claude Code", "source_model": "Opus"})],
    );
    server.table(
        "ChangeRequest",
        "change_request",
        "",
        json!({"fields": [field("resource.name", "Name", "string", &["key"]), field("address", "Address", "address", &[]), field("number", "Number", "integer", &[]),
                field("title", "Title", "string", &[]), field("author", "Author", "string", &[]),
                ranked("state", "State", &["state"], &[("Open", "Open", None), ("Merged", "Merged", Some("ok"))]),
                ranked("checks", "Checks", &[], &[("Pass", "Pass", Some("ok")), ("Fail", "Fail", Some("critical")), ("Pending", "Pending", None)]),
                ranked("mergeable", "Mergeable", &[], &[("Mergeable", "Mergeable", None), ("Conflicting", "Conflicting", Some("warn"))]),
                ranked("review_decision", "Review", &[], &[("Approved", "Approved", Some("ok")), ("Required", "Required", None)]),
                field("actionable_at_head", "Review to answer", "boolean", &[]), field("head_branch", "Branch", "string", &[])],
            "primaryKey": ["resource.name"], "subject": {"kind": "cr", "field": "address"}}),
        vec![json!({"resource.name": "cr41", "address": PR, "number": 41, "title": "Grease the crane", "author": "wren", "state": "Open", "checks": "Fail",
            "mergeable": "Mergeable", "review_decision": "Required", "actionable_at_head": false, "head_branch": "crane/grease"})],
    );
    server.table(
        "ConvoySubject",
        "convoy_subjects",
        "",
        json!({"fields": [field("convoy", "Convoy", "string", &["key"]), field("subject", "Subject", "address", &[]), field("reference", "Reference", "string", &["caption"])],
            "primaryKey": ["convoy"], "subject": {"field": "subject"}, "foreignKeys": [key("convoy", "convoys", "metadata.name", Some("parent"))]}),
        vec![json!({"convoy": "c1", "subject": PR, "reference": "org/quay!41"})],
    );
    let of_100 = |name: &str, title: &str| json!({"name": name, "title": title, "type": "number", "unit": "%", "thresholds": [{"value": 90.0, "level": "critical"}]});
    server.table(
        "Machine",
        "machines",
        "",
        json!({"fields": [field("name", "Name", "string", &["key", "caption"]), field("address", "Address", "address", &[]),
                ranked("health", "Health", &["state"], &[("Up", "Up", None), ("Down", "Down", Some("critical"))]),
                of_100("cpu", "Processor"), of_100("memory", "Memory"), json!({"name": "load", "title": "Load", "type": "number", "unit": "1"}),
                field("os", "System", "string", &[])],
            "primaryKey": ["name"], "subject": {"kind": "machine", "field": "address"}}),
        vec![json!({"name": "crane", "address": MACHINE, "health": "Up", "cpu": 41.5, "memory": 93.0, "load": 2.5, "os": "Linux"})],
    );
    server.table(
        "Kiln",
        "kilns",
        "",
        json!({"fields": [field("name", "Name", "string", &["key"]), field("title", "Title", "string", &["caption"]), field("address", "Address", "address", &[]),
                ranked("firing", "Firing", &["state"], &[("Hot", "Hot", None), ("Cold", "Cold", Some("neutral"))]),
                json!({"name": "heat", "title": "Heat", "type": "integer", "unit": "Cel", "constraints": {"maximum": 1300}}),
                json!({"name": "pots", "title": "Pots", "type": "integer", "unit": "{pot}"}),
                field("glaze", "Glaze", "string", &["badge"]), field("lit", "Lit", "datetime", &["since"]), field("notes", "Notes", "string", &["body"]),
                field("keeper", "Keeper", "string", &[]), field("vented", "Vented", "boolean", &[]), field("plan", "Plan", "object", &[])],
            "primaryKey": ["name"], "subject": {"kind": "kiln", "field": "address"}}),
        vec![json!({"name": "north", "title": "North kiln", "address": KILN, "firing": "Hot", "heat": 1180, "pots": 24, "glaze": "celadon", "lit": "1970-01-01T00:30:00Z",
            "notes": "Cracked shelf at the back.", "keeper": "Ash", "vented": false, "plan": {"steps": 3}})],
    );
    server
}

fn fact(fact: &Fact) -> String {
    let unit = fact.unit.as_deref().filter(|unit| *unit != "1").map(|unit| format!(" {unit}")).unwrap_or_default();
    format!("{} {}{unit}{}", fact.title, fact.shown(), fact.level.map(|level| format!(" [{level:?}]").to_lowercase()).unwrap_or_default())
}

/// A card as text: its header, then a line for each part.
fn lines(card: &Card) -> Vec<String> {
    let of = &card.identity;
    let mut head = vec![of.what.clone(), of.title.clone()];
    head.extend(of.reference.clone());
    head.extend(of.state.as_ref().map(Fact::shown));
    head.push(format!("{:?}", of.mark));
    head.push(of.project.as_ref().map_or("no project".to_owned(), |project| format!("in {}", project.title)));
    let mut lines = vec![head.join(" · ")];
    for part in &card.parts {
        let mut items: Vec<String> = match &part.content {
            Content::Agents(agents) => agents
                .iter()
                .map(|agent| {
                    let says = [&agent.tool, &agent.model, &agent.doing].into_iter().flatten().map(Fact::shown);
                    let since = agent.since.as_ref().map(|since| format!("since {}", since.shown()));
                    [agent.name.clone()].into_iter().chain(says).chain(since).collect::<Vec<_>>().join(" ")
                })
                .collect(),
            Content::Figures(figures) => figures.iter().map(|figure| format!("{} {:?}", figure.title, figure.value)).collect(),
            Content::Levels(levels) => levels
                .iter()
                .map(|level| format!("{} {} of {}{}", level.title, level.value, level.total, level.level.map_or("", |_| " [critical]")))
                .collect(),
            Content::Links(links) => links.iter().map(|link| format!("{:?} {} {}", link.relation, link.kind, link.title)).collect(),
            Content::Checks(facts)
            | Content::Question(facts)
            | Content::Badges(facts)
            | Content::Excerpt(facts)
            | Content::Facts(facts) => facts.iter().map(fact).collect(),
            other => panic!("a part this test can't read: {other:?}"),
        };
        if part.more > 0 {
            items.push(format!("+{}", part.more));
        }
        lines.push(format!("{}: {}", part.name, items.join(" | ")));
    }
    lines
}

fn all() -> [(&'static str, &'static str); 4] {
    [("convoy", CREW), ("cr", PR), ("machine", MACHINE), ("kiln", KILN)]
}

#[test]
fn each_kind_resolves_to_its_parts_in_every_shared_profile() {
    let mut harbour = Harbour::new(fleet());
    harbour.show(&all());
    let mut text = String::new();
    for (kind, id) in all() {
        for profile in ROLES {
            let card = harbour.card(kind, id, profile);
            assert!(!card.reading && card.profile == profile);
            text.push_str(&format!("{profile}\n"));
            lines(&card).iter().for_each(|line| text.push_str(&format!("  {line}\n")));
        }
    }
    assert_eq!(text, include_str!("cards.txt"), "\n{text}");
}

/// The server lists a table Wheelhouse has never heard of, which links to a
/// crew, and the crew's card has its row.
#[test]
fn a_table_added_later_shows_on_the_card_it_links_to() {
    let mut server = fleet();
    server.table(
        "Invoice",
        "invoices",
        "",
        json!({"fields": [field("name", "Name", "string", &["key"]), field("title", "Title", "string", &["caption"]), field("convoy", "Convoy", "string", &["ref"])],
            "primaryKey": ["name"], "foreignKeys": [key("convoy", "convoys", "metadata.name", None)]}),
        vec![json!({"name": "i1", "title": "Two tonnes of grease", "convoy": "c1"}), json!({"name": "i2", "title": "A bell", "convoy": "c9"})],
    );
    let mut harbour = Harbour::new(server);
    harbour.show(&[("convoy", CREW)]);
    let links = lines(&harbour.card("convoy", CREW, "Detailed")).into_iter().find(|line| line.starts_with("links")).unwrap();
    assert!(links.contains("NamedBy invoice Two tonnes of grease") && !links.contains("bell"), "{links}");
}

#[test]
fn linked_rows_are_read_while_a_card_needs_them_and_only_those() {
    let mut harbour = Harbour::new(fleet());
    assert!(harbour.narrow().is_empty(), "no card is shown: {:?}", harbour.narrow());
    let before = harbour.card("convoy", CREW, "Standard");
    assert!(before.identity.title == "Rebuild the crane" && !before.parts.is_empty(), "made from what the sidebar knows: {before:?}");

    harbour.show(&[("convoy", CREW)]);
    assert_eq!(harbour.narrow().iter().map(|(table, _)| *table).collect::<Vec<_>>(), ["host"]);
    let revision = harbour.sidebar.cards_revision();
    harbour.upsert("host", "feta", json!({"resource.name": "feta", "display_name": "Feta II"}));
    assert_ne!(harbour.sidebar.cards_revision(), revision);
    let links = lines(&harbour.card("convoy", CREW, "Standard")).join("\n");
    assert!(links.contains("Through host Feta II"), "{links}");

    harbour.show(&[]);
    assert!(harbour.narrow().is_empty(), "closed with its card: {:?}", harbour.narrow());
}

#[test]
fn a_retry_opens_only_the_links_that_were_refused() {
    let mut harbour = Harbour::new(fleet());
    harbour.show(&[("convoy", CREW)]);
    let slot = *harbour.open.iter().find(|(_, (table, _))| table == "host").unwrap().0;
    let mut opened = |refused: bool| {
        if refused {
            harbour.provider.receive(slot, Came::Event(Event::Failed { status: Some(403), body: Vec::new() }));
            harbour.provider.poll();
        }
        harbour.provider.retry();
        harbour.provider.poll();
        asks(&mut harbour.provider).iter().any(|(asked, ask)| *asked == slot && matches!(ask, Ask::Watch(_)))
    };
    assert!(!opened(false));
    assert!(opened(true));
}

/// However many cards are on screen, each has its links.
#[test]
fn every_card_on_screen_has_its_linked_rows() {
    let mut server = fleet();
    let crews: Vec<String> = (0..80).map(|n| format!("project:quay/convoy:n{n}")).collect();
    for (n, crew) in crews.iter().enumerate() {
        let (name, host) = (format!("n{n}"), format!("h{n}"));
        let mut row = |table: &str, row: Json| server.tables.iter_mut().find(|(of, ..)| *of == table).unwrap().2.push(row);
        row("convoys", json!({"metadata.name": name, "address": crew, "spec.project_ref": "quay"}));
        row("vessels", json!({"metadata.name": name, "address": format!("{crew}/vessel:work"), "spec.convoy_ref": name, "host": host}));
        row("host", json!({"resource.name": host, "display_name": host}));
    }
    let mut harbour = Harbour::new(server);
    harbour.show(&crews.iter().map(|crew| ("convoy", crew.as_str())).collect::<Vec<_>>());
    for (n, crew) in crews.iter().enumerate() {
        let card = lines(&harbour.card("convoy", crew, "Standard")).join("\n");
        assert!(card.contains(&format!("Through host h{n}")), "{card}");
    }
}

#[test]
fn an_agent_that_asks_marks_its_line_and_a_crew_that_asks_its_card() {
    let mut harbour = Harbour::new(fleet());
    harbour.show(&[("convoy", CREW)]);
    let session = json!({"resource.name": "s1", "convoy": "c1", "role": "coder", "state": "Live", "activity": "NeedsInput",
        "address": "host:feta/convoy:c1/role:coder/session:s1"});
    harbour.upsert("agent_session", "s1", session);
    let card = harbour.card("convoy", CREW, "Standard");
    let agents = card.parts.iter().find_map(|part| if let Content::Agents(agents) = &part.content { Some(agents) } else { None }).unwrap();
    assert_eq!((agents[0].name.as_str(), agents[0].mark), ("coder", Mark::NeedsYou));
    assert_eq!(card.identity.mark, Mark::Working);

    let mut crew = harbour.server.rows("convoys", &[]).1.remove(0);
    crew["attention"] = json!("needs you");
    crew["attention.reason"] = json!("Which bolts?");
    harbour.upsert("convoys", "c1", crew);
    let card = harbour.card("convoy", CREW, "Compact");
    assert_eq!(card.identity.mark, Mark::NeedsYou);
    assert_eq!(lines(&card)[1], "question: Why Which bolts?");
}

/// What the person chose for the kind, then the section, then the card.
#[test]
fn a_cards_profile_is_the_nearest_choice() {
    let harbour = Harbour::new(fleet());
    let (area, instance) = (Setting::profile("Detailed"), Setting::profile("Preview"));
    let crew = entity("convoy", CREW);
    let chosen = |choices: &Choices| harbour.sidebar.card(&crew, choices).unwrap().profile;
    let mut choices = Choices::default();
    assert_eq!(chosen(&choices), "Standard");
    choices.kinds = KindProfiles("cr=Detailed, convoy = Compact");
    assert_eq!(chosen(&choices), "Compact");
    choices.area = Some(&area);
    assert_eq!(chosen(&choices), "Detailed");
    choices.instance = Some(&instance);
    assert_eq!(chosen(&choices), "Preview");
    assert_eq!(harbour.sidebar.card_profiles("kiln"), ROLES);
}

/// A Profile of the person's own falls back to the one it is based on, and a
/// part this core doesn't have is left out.
#[test]
fn a_profile_of_ones_own_is_laid_over_a_shared_one() {
    let mut harbour = Harbour::new(fleet());
    harbour.show(&[("kiln", KILN)]);
    let mut catalog = Catalog::builtin().clone();
    catalog.defs["kiln"]["user"] =
        json!({"Firing": {"based-on": "Compact", "parts": ["hologram", "levels", "facts"], "facts.of": ["keeper", "vented"]}});
    harbour.sidebar.set_card_profiles(catalog);
    assert_eq!(harbour.sidebar.card_profiles("kiln")[4], "Firing");
    let card = harbour.card("kiln", KILN, "Firing");
    assert_eq!(lines(&card)[1..], ["levels: Heat 1180 of 1300", "facts: Keeper Ash | Vented No"]);
}

#[test]
fn a_card_with_less_room_gives_up_rows_before_parts_and_never_grows() {
    let mut harbour = Harbour::new(fleet());
    harbour.show(&all());
    for (kind, id) in all() {
        let card = harbour.card(kind, id, "Detailed");
        let tall: usize = card.parts.iter().map(|part| part.needs.lines).sum();
        assert_eq!(card.fit(40.0, tall), card);
        for lines in 0..tall {
            let fitted = card.fit(40.0, lines);
            assert!(fitted.parts.iter().map(|part| part.needs.lines).sum::<usize>() <= lines);
            assert!(fitted.parts.iter().zip(&card.parts).all(|(kept, whole)| kept.name == whole.name), "the first parts stay");
        }
        assert!(card.fit(2.0, tall).parts.is_empty(), "none fits two ems");
    }
    let crew = harbour.card("convoy", CREW, "Detailed");
    let short = crew.fit(40.0, crew.parts.iter().map(|part| part.needs.lines).sum::<usize>() - 1);
    let (part, whole) = (short.parts.last().unwrap(), crew.parts.last().unwrap());
    assert_eq!((part.more, part.needs.lines), (1, whole.needs.lines - 1));
}

#[test]
fn two_windows_with_one_card_are_each_given_it() {
    let mut harbour = Harbour::new(fleet());
    harbour.show(&[("convoy", CREW)]);
    let crew = EntityRef::new("", "convoy", CREW);
    harbour.provider.show_cards(1, [&crew].into_iter());
    harbour.provider.poll();
    let given = harbour.provider.cards();
    assert_eq!(given.len(), 1);
    assert!(given[0].1.linked.iter().any(|linked| linked.relation == Relation::Through));
}

#[test]
fn an_idle_frame_with_cards_on_screen_allocates_nothing() {
    let mut harbour = Harbour::new(fleet());
    let entities: Vec<EntityRef> = all().iter().map(|(kind, id)| entity(kind, id)).collect();
    harbour.sidebar.show_cards(&entities);
    harbour.settle();
    let Harbour { provider, sidebar, .. } = &mut harbour;
    let mut frame = || {
        sidebar.show_cards(&entities);
        provider.show_cards(0, sidebar.cards_shown(PROVIDER));
        let patches = provider.poll();
        let cards = provider.cards();
        assert!(patches.is_empty() && cards.is_empty());
        sidebar.cards_revision();
    };
    frame();
    assert_eq!(allocations(frame), 0);

    let slot = *harbour.open.iter().find(|(_, (table, _))| table == "host").unwrap().0;
    let renamed = json!({"type": "upsert", "key": ["feta"], "row": {"resource.name": "feta", "display_name": "Feta II"}});
    harbour.provider.receive(slot, message(renamed));
    let busy = allocations(|| harbour.pump());
    println!("a frame in which a linked row changed, with four cards on screen: {busy} allocations");
    assert!(busy > 0 && busy < 5_000, "{busy}");
}
