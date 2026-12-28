//! A list of two-line rows and what can be done with the one selected
//! (docs/core/sidebar-design/inbox.md). The messages, their kinds and their
//! verbs are made up: nothing here is Flotilla's.
#[path = "support/served.rs"]
mod served;

use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use binnacle_core::{Action, Axis, FocusStep};
use binnacle_described::{Row, Schema, Wire};
use binnacle_described_http::Endpoint;
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Request, Running, Step};
use serde_json::{json, Value as Json};
use served::{crewed, hand, inbox_of, param, text, verb, verbs, verbs_params, Host};
use wheelhouse_tables::{inbox, Acting, ItemAction, Link};
use wheelhouse_tables_http::{ServedLink, ServedProvider};

fn letter(id: &str, state: &str, day: u32) -> Row {
    [
        ("id", text(id)),
        ("address", text(&format!("letter:{id}"))),
        ("title", text(&format!("About {id}"))),
        ("kind", text("complaint")),
        ("state", text(state)),
        ("to", text("person:me")),
        ("at", text(&format!("2020-01-{day:02}T00:00:00Z"))),
        ("body", text(&format!("# {id}\n\nIt *leaks*."))),
        ("place", text("Boathouse")),
        ("ship", text("fleet:f/ship:s")),
        ("sailor", text(if id == "none" { "" } else { "fleet:f/ship:s/hand:h" })),
        ("links", Wire::Array(vec![Wire::Map([("address".to_owned(), text("fleet:f/ship:s"))].into())])),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into()
}

fn letters(rows: Vec<Row>) -> FakeTable {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "id", "type": "string"},
            {"name": "address", "type": "string"},
            {"name": "title", "type": "string", "roles": ["caption"]},
            {"name": "kind", "type": "string", "roles": ["badge"]},
            {"name": "state", "type": "string", "roles": ["badge"], "whereOperators": ["=="], "sortable": true},
            {"name": "to", "type": "string", "whereOperators": ["=="]},
            {"name": "at", "type": "datetime", "roles": ["time", "past"], "sortable": true},
            {"name": "due", "type": "datetime", "roles": ["time"], "title": "Due"},
            {"name": "body", "type": "string", "roles": ["body"]},
            {"name": "place", "type": "string", "roles": ["place"]},
            {"name": "ship", "type": "string"},
            {"name": "sailor", "type": "string"},
            {"name": "mine", "type": "boolean"},
            {"name": "links", "type": "object", "roles": ["links"]},
        ],
        "primaryKey": ["id"],
        "about": [{"kind": "ship", "field": "ship", "fills": {"hand": {"field": "sailor", "segment": "hand"}}}],
    }))
    .unwrap();
    FakeTable::new("letters", schema).with_rows(rows).with_subject("letter", "address")
}

fn serve(rows: Vec<Row>) -> Running {
    fake(rows).start().expect("the fake starts")
}

fn fake(rows: Vec<Row>) -> FakeTables {
    let mut scuttle = verb("ship.scuttle", "ship", "Scuttle", "destructive");
    scuttle.insert("confirm".into(), text("Scuttle {metadata.name}? {name} is lost."));
    // The ship's column, though a letter has one of that name.
    let mut sell = verb("ship.sell", "ship", "Sell", "destructive");
    sell.insert("confirm".into(), text("Sell {metadata.name}, now {state}?"));
    let mut burn = verb("letter.burn", "letter", "Burn", "destructive");
    burn.insert("confirm".into(), text("Burn {title}, {state}?"));
    let verbs = verbs().with_rows(vec![
        verb("letter.bin", "letter", "Bin", "write"),
        verb("letter.reply", "letter", "Reply", "write"),
        verb("letter.weigh", "letter", "Weigh", "read"),
        verb("ship.berth", "ship", "Berth", "write"),
        verb("ship.order", "ship", "Order", "write"),
        verb("ship.paint", "ship", "Paint", "write"),
        scuttle,
        sell,
        burn,
    ]);
    let params = verbs_params().with_rows(vec![
        param("letter.reply", "words", "What to say", "text", true, None),
        param("ship.berth", "length", "Length", "integer", true, None),
        param("ship.berth", "covered", "Covered", "bool", false, None),
        param("ship.order", "hand", "Hand", "string", true, None),
        param("ship.order", "to", "To", "enum", true, Some(&["row", "rest"])),
        param("ship.order", "words", "Orders", "text", false, None),
    ]);
    let done = |request: &Request| {
        let run: Json = serde_json::from_slice(&request.body).unwrap();
        let outcomes = json!([{"subject": run["subjects"][0], "status": "done"}]);
        (200, serde_json::to_vec(&json!({"invocation": run["invocation"], "outcomes": outcomes})).unwrap())
    };
    FakeTables::new()
        .table(letters(rows))
        .table(verbs)
        .table(params)
        .heartbeat(Duration::from_secs(3600))
        .route("GET", "/", |_| (200, br#"{"person":"person:me"}"#.to_vec()))
        .route("POST", "/verbs/letter.reply", done)
        .route("POST", "/verbs/letter.burn", done)
        .route("POST", "/verbs/ship.order", done)
        .route("POST", "/verbs/ship.berth", done)
}

const TABS: &str = "rows=list&sort=state,-at&tab=state:To%20do:open&tab=state:All:&tab=state:Over:shut";

fn open(fake: &Running) -> Host {
    let url = format!("{}/tables/letters?namespace=flotilla&{TABS}", fake.url().unwrap());
    Host::open_link(&ServedLink::parse(&url).unwrap())
}

/// Each row's two lines, in the order shown.
fn rows(host: &mut Host) -> Vec<(String, String)> {
    let shown: Vec<_> = host.grid.snapshot().strip(Axis::Rows).iter().filter_map(|row| Some((row.key?, row.position))).collect();
    if shown.is_empty() {
        return Vec::new();
    }
    let cols: Vec<_> = host.grid.snapshot().strip(Axis::Cols).iter().filter_map(|col| col.key).collect();
    assert_eq!(cols.len(), 1, "a list has one column");
    shown.iter().map(|&(row, at)| (host.table.header(Axis::Rows, row, at), host.table.cell(row, cols[0]).text)).collect()
}

fn titles(host: &mut Host) -> Vec<String> {
    rows(host).into_iter().map(|(_, title)| title).collect()
}

/// `serve` of one letter, selected, its verbs read.
fn selected(id: &str) -> (Running, Host) {
    let fake = serve(vec![letter(id, "open", 1)]);
    let mut host = open(&fake);
    host.table.select(&format!("letter:{id}"));
    host.until("the letter", |h| h.table.poll_selection(&mut h.grid));
    host.until("its verbs and what they ask", |h| h.table.acts().acts.iter().any(|act| !act.fields.is_empty()));
    (fake, host)
}

fn posted(host: &mut Host, fake: &Running) -> (String, Json, Json) {
    host.until("the answer", |h| h.table.acting(&mut h.grid) == Acting::Idle);
    let requests = fake.requests();
    let run = requests.iter().rfind(|request| request.method == "POST").expect("a verb ran");
    let body: Json = serde_json::from_slice(&run.body).unwrap();
    (run.path().to_owned(), body["subjects"].clone(), body["params"].clone())
}

#[test]
fn a_list_shows_two_lines_of_each_row_a_tab_keeps() {
    let fake = serve(vec![letter("a", "open", 1), letter("b", "shut", 2), letter("c", "open", 3)]);
    let mut host = open(&fake);
    host.until("the rows", |h| rows(h).len() == 2);
    assert_eq!(host.table.tab(&host.grid), Some(0));
    let shown = rows(&mut host);
    assert_eq!(shown.iter().map(|(_, title)| title.as_str()).collect::<Vec<_>>(), ["About c", "About a"]);
    let (lead, trail) = shown[0].0.split_once('\t').unwrap();
    assert_eq!(lead, "Complaint · Boathouse", "every row of the tab is open");
    assert!(!trail.is_empty());

    host.table.set_tab(&mut host.grid, 1);
    host.until("every row", |h| rows(h).len() == 3);
    assert_eq!(host.table.tab(&host.grid), Some(1));
    assert_eq!(titles(&mut host), ["About c", "About a", "About b"]);
    assert!(rows(&mut host)[2].0.starts_with("Complaint · Shut · Boathouse\t"), "{:?}", rows(&mut host));
}

#[test]
fn a_time_its_table_says_is_past_never_reads_as_ahead() {
    let mut late = letter("late", "open", 1);
    late.extend(["at", "due"].map(|name| (name.to_owned(), text("9999-01-01T00:00:00Z"))));
    let fake = serve(vec![late]);
    let mut host = open(&fake);
    host.until("the row", |h| rows(h).len() == 1);
    assert_eq!(rows(&mut host)[0].0.split_once('\t').unwrap().1, "just now");

    let mut table = Host::open(&fake, "letters");
    let row = table.focus_first();
    let cols: Vec<_> = table.grid.snapshot().strip(Axis::Cols).iter().filter_map(|col| col.key).collect();
    let due = cols.into_iter().find(|&col| table.table.header(Axis::Cols, col, 0) == "Due").expect("its due date");
    let due = table.table.cell(row, due).text;
    assert!(!due.is_empty() && due != "just now", "one still to come: {due}");
}

#[test]
fn a_person_is_offered_only_what_a_person_can_do() {
    let mut crews = letter("crews", "open", 1);
    crews.insert("mine".into(), Wire::Bool(false));
    let mut mine = letter("mine", "open", 2);
    mine.insert("mine".into(), Wire::Bool(true));
    let mut take = verb("letter.take", "letter", "Take", "write");
    take.insert("person_when".into(), Wire::Array(vec![text(".mine == true")]));
    let mut sign = verb("letter.sign", "letter", "Sign", "write");
    sign.insert("crew_only".into(), Wire::Bool(true));
    let mut stow = verb("ship.stow", "ship", "Stow", "write");
    stow.insert("crew_only".into(), Wire::Bool(true));
    let sail = verb("ship.sail", "ship", "Sail", "write");
    let fake = FakeTables::new()
        .table(letters(vec![crews, mine]))
        .table(verbs().with_rows(vec![take, sign, stow, sail]))
        .table(verbs_params())
        .start()
        .expect("the fake starts");
    for (id, offered) in [("crews", vec!["Sail"]), ("mine", vec!["Take", "Sail"])] {
        let mut host = open(&fake);
        host.table.select(&format!("letter:{id}"));
        host.until("the letter", |h| h.table.poll_selection(&mut h.grid));
        host.until("its verbs", |h| !h.table.acts().acts.is_empty());
        let acts: Vec<_> = host.table.acts().acts.iter().map(|act| act.label.clone()).collect();
        assert_eq!(acts, offered, "{id}");
        let row = host.grid.snapshot().strip(Axis::Rows).iter().filter_map(|row| row.key).nth(usize::from(id == "crews")).unwrap();
        let menu = host.table.item_actions(row).unwrap();
        let menu: Vec<_> = menu.iter().filter(|a| matches!(a.action, ItemAction::Verb(_))).map(|a| a.label.to_string()).collect();
        assert_eq!(menu, &offered[..offered.len() - 1], "{id}'s menu");
    }
}

#[test]
fn an_item_is_its_body_and_what_its_row_links_to() {
    let (_fake, host) = selected("a");
    let item = host.table.selected().unwrap();
    assert_eq!(item.text, "# a\n\nIt *leaks*.");
    assert_eq!(item.about, [("ship".to_owned(), "fleet:f/ship:s".to_owned())]);
}

#[test]
fn what_fits_under_a_text_box_is_a_button() {
    let (_fake, mut host) = selected("a");
    let acts = host.table.acts().clone();
    let verbs: Vec<_> = acts.acts.iter().map(|act| act.label.as_str()).collect();
    assert_eq!(verbs, ["Bin", "Burn", "Reply", "Berth", "Order", "Paint", "Scuttle", "Sell"], "a read has nowhere to answer");
    let buttons: Vec<_> = acts.buttons.iter().map(|button| (button.label.as_str(), button.needs_text, button.asks)).collect();
    let expected = [("Bin", false, false), ("Burn", false, true), ("Reply", true, false), ("Rest", false, false), ("Row", false, false)];
    assert_eq!(buttons, expected, "the ship's that ask name no hand, so they are not the letter's likeliest");
    assert_eq!(acts.text.as_deref(), Some("Orders"));

    // What names no hand for the order can't be ordered.
    let (_fake, mut host) = selected("none");
    let labels: Vec<_> = host.table.acts().buttons.iter().map(|button| button.label.clone()).collect();
    assert_eq!(labels, ["Bin", "Burn", "Reply"]);
}

// One that asks first is not run by its button: the question is put, and the
// form that shows it runs it.
#[test]
fn a_button_whose_verb_asks_runs_only_from_its_form() {
    let (fake, mut host) = selected("a");
    let button = host.table.acts().buttons[1].clone();
    assert!(button.asks && host.table.acts().acts[button.act].fields.is_empty());
    assert_eq!(host.table.press(&mut host.grid, 1, "").unwrap_err(), "Burn About a, open?");
    assert!(fake.requests().iter().all(|request| request.method != "POST"), "nothing ran");
    host.table.run_act(&mut host.grid, button.act, &[""; 0]).unwrap();
    assert_eq!(posted(&mut host, &fake).0, "/verbs/letter.burn");
}

// A letter nobody reads an answer to has no reply, and so no text box: only
// its buttons.
#[test]
fn with_no_verb_that_takes_text_there_is_no_text_box() {
    let mut reply = verb("letter.reply", "letter", "Reply", "write");
    reply.insert("person_when".into(), Wire::Array(vec![text(".mine == true")]));
    let (mut told, mut asked) = (letter("told", "open", 1), letter("asked", "open", 2));
    told.insert("mine".into(), Wire::Bool(false));
    asked.insert("mine".into(), Wire::Bool(true));
    let fake = FakeTables::new()
        .table(letters(vec![told, asked]))
        .table(verbs().with_rows(vec![verb("letter.bin", "letter", "Bin", "write"), reply]))
        .table(verbs_params().with_rows(vec![param("letter.reply", "words", "What to say", "text", true, None)]))
        .start()
        .expect("the fake starts");
    for (id, box_asks, labels) in [("asked", Some("What to say"), vec!["Bin", "Reply"]), ("told", None, vec!["Bin"])] {
        let mut host = open(&fake);
        host.table.select(&format!("letter:{id}"));
        host.until("the letter", |h| h.table.poll_selection(&mut h.grid));
        host.until("its verbs", |h| h.table.acts().buttons.len() == labels.len());
        let acts = host.table.acts();
        assert_eq!(acts.text.as_deref(), box_asks, "{id}");
        assert_eq!(acts.buttons.iter().map(|button| button.label.as_str()).collect::<Vec<_>>(), labels, "{id}");
    }
}

// A verb names what it runs on before it does, whether that is the row or what
// the row is about, and never shows its template.
#[test]
fn a_confirm_names_what_its_verb_runs_on() {
    let mut row = letter("a", "open", 1);
    row.insert("ship".into(), text("fleet:f/ship:Sea%20Star%231"));
    let fake = serve(vec![row]);
    let mut host = open(&fake);
    host.table.select("letter:a");
    host.until("the letter", |h| h.table.poll_selection(&mut h.grid));
    host.until("its verbs", |h| !h.table.acts().acts.is_empty());
    let asked: Vec<_> = host.table.acts().acts.iter().map(|act| (act.label.clone(), act.confirm.clone())).collect();
    let asked: Vec<_> = asked.iter().map(|(label, asks)| (label.as_str(), asks.as_str())).filter(|(_, asks)| !asks.is_empty()).collect();
    assert_eq!(
        asked,
        [("Burn", "Burn About a, open?"), ("Scuttle", "Scuttle Sea Star#1? Sea Star#1 is lost."), ("Sell", "Sell Sea Star#1?")]
    );
}

#[hegel::test(test_cases = 6)]
fn a_button_sends_the_text_and_what_the_row_gives(tc: hegel::TestCase) {
    let (fake, mut host) = selected("a");
    let (button, words) = (tc.draw(hegel::generators::sampled_from(vec![2, 3, 4])), "Now\nplease");
    assert!(host.table.press(&mut host.grid, 2, " ").is_err(), "a reply needs words");
    host.table.press(&mut host.grid, button, words).unwrap();
    assert_eq!(host.table.acting(&mut host.grid), Acting::Pending);
    let to = if button == 3 { "rest" } else { "row" };
    let expected = match button {
        2 => ("/verbs/letter.reply", json!(["letter:a"]), json!({"words": words})),
        _ => ("/verbs/ship.order", json!(["fleet:f/ship:s"]), json!({"hand": "h", "to": to, "words": words})),
    };
    let (path, subjects, params) = posted(&mut host, &fake);
    assert_eq!((path.as_str(), subjects, params), expected);
}

#[test]
fn a_form_sends_each_field_as_its_type() {
    let (fake, mut host) = selected("a");
    let refused = |host: &mut Host, given: [&str; 2]| host.table.run_act(&mut host.grid, 3, &given).unwrap_err();
    let names: Vec<_> = host.table.acts().acts[3].fields.iter().map(|field| field.name.clone()).collect();
    assert_eq!(names, ["covered", "length"]);
    assert_eq!(refused(&mut host, ["", ""]), "Length is needed");
    assert_eq!(refused(&mut host, ["", "long"]), "Length is not a number");
    host.table.run_act(&mut host.grid, 3, &["true", "12"]).unwrap();
    assert_eq!(posted(&mut host, &fake).2, json!({"covered": true, "length": 12}));
}

#[test]
fn a_failed_act_says_why() {
    let (_fake, mut host) = selected("a");
    // No route answers it.
    host.table.press(&mut host.grid, 0, "").unwrap();
    host.until("the failure", |h| matches!(h.table.acting(&mut h.grid), Acting::Failed(why) if !why.is_empty()));
}

#[cfg(unix)]
#[test]
fn a_link_that_names_no_server_waits_for_who_is_reading() {
    let theirs = Row::from([("to".to_owned(), text("person:them"))]);
    let theirs = letter("theirs", "open", 2).into_iter().chain(theirs).collect();
    let dir = std::env::temp_dir().join(format!("wh-inbox-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("flotilla.sock");
    let _fake = fake(vec![letter("a", "open", 1), theirs]).unix(&socket).start().expect("the fake starts");
    let (wake, woken) = mpsc::channel();
    let wake = Mutex::new(wake);
    let mut provider =
        ServedProvider::start(Endpoint::Unix(socket), Box::new(move || wake.lock().unwrap().send(()).unwrap_or(()))).unwrap();
    let link = "flotilla:/tables/letters?namespace=flotilla&rows=list&reader=to";
    assert!(ServedLink::parse(link).is_none() && provider.link(link).is_none());
    while provider.link(link).is_none() {
        woken.recv_timeout(Duration::from_secs(10)).expect("who is reading");
        provider.poll();
    }
    let mut host = Host::open_link(&provider.link(link).unwrap());
    host.until("the rows", |h| !rows(h).is_empty());
    assert_eq!(titles(&mut host), ["About a"]);
    assert!(provider.link("http://127.0.0.1:1/tables/letters").is_none(), "one that names its server is read there");
    let _ = std::fs::remove_dir_all(dir);
}

#[hegel::test]
fn an_inbox_is_the_readers_or_a_named_participants(tc: hegel::TestCase) {
    let name = tc.draw(hegel::generators::text());
    let own = Link::subscribed(&inbox::link(""), &name).unwrap();
    let to = format!("to == {}", json!(name));
    assert_eq!((own.table.as_str(), own.wheres.as_slice()), ("inbox", [to.clone()].as_slice()));
    if !name.is_empty() {
        let theirs = Link::subscribed(&inbox::link(&name), "person:other").unwrap();
        assert_eq!(theirs.wheres, [to]);
        assert_eq!(theirs.list.unwrap().tabs.len(), own.list.unwrap().tabs.len());
    }
}

#[test]
fn moving_down_the_list_selects_the_next() {
    let fake = serve(vec![letter("a", "open", 2), letter("b", "open", 1)]);
    let mut host = open(&fake);
    host.table.select("letter:a");
    host.until("the first", |h| h.table.poll_selection(&mut h.grid));
    host.grid.action(Action::MoveFocus { axis: Axis::Rows, by: FocusStep::Item, forward: true, extend: false });
    host.until("the next", |h| h.table.poll_selection(&mut h.grid));
    assert_eq!(host.table.selected().unwrap().title, "About b");
    fake.push(Step::Delete { table: "letters".into(), key: vec![text("a")] });
    host.until("one row", |h| rows(h).len() == 1);
    assert!(!host.table.poll_selection(&mut host.grid), "another's leaving changes nothing");
}

#[test]
fn a_tab_without_the_item_shows_none() {
    let (_fake, mut host) = selected("a");
    let away = host.table.as_list().unwrap().tabs.iter().position(|tab| tab.value.as_deref() == Some("shut")).unwrap();
    host.table.set_tab(&mut host.grid, away);
    host.until("nothing", |h| h.table.poll_selection(&mut h.grid));
    assert!(host.table.selected().is_none() && rows(&mut host).is_empty());
}

#[test]
fn a_summary_is_a_live_count_and_the_lines_in_view() {
    let fake = serve(vec![letter("a", "open", 1), letter("b", "open", 3), letter("c", "open", 2)]);
    let mut host = open(&fake);
    host.until("the rows", |h| h.table.total() == 3 && h.table.lines(0..3).len() == 3);
    for (view, shown) in
        [(0..0, vec![]), (0..1, vec!["b"]), (0..2, vec!["b", "c"]), (1..3, vec!["c", "a"]), (2..9, vec!["a"]), (3..9, vec![])]
    {
        let lines: Vec<_> = host.table.lines(view.clone()).iter().map(|line| (line.address.clone(), line.text.clone())).collect();
        let want: Vec<_> = shown.iter().map(|id| (format!("letter:{id}"), format!("About {id}"))).collect();
        assert_eq!(lines, want, "{view:?}");
    }
    fake.push(Step::Delete { table: "letters".into(), key: vec![text("b")] });
    host.until("one fewer, counted and listed", |h| h.table.total() == 2 && h.table.lines(0..9).len() == 2);
}

#[test]
fn an_item_can_be_selected_by_its_address_one_after_another() {
    let fake = serve(vec![letter("a", "open", 1), letter("b", "open", 3), letter("c", "open", 2)]);
    let mut host = open(&fake);
    for id in ["c", "a"] {
        let address = format!("letter:{id}");
        host.table.select(&address);
        host.table.set_tab(&mut host.grid, 0);
        host.until("the item", |h| {
            h.table.poll_selection(&mut h.grid);
            h.table.selected().is_some_and(|item| item.address == address)
        });
    }
}

fn letters_to_hands(rows: Vec<Row>) -> FakeTable {
    FakeTable { name: "inbox".into(), ..letters(rows) }
}

#[test]
fn a_message_goes_to_whose_inbox_it_is_with_nothing_in_it() {
    let fake = crewed(letters_to_hands(Vec::new()), vec![hand("ann", Some("ship.hail")), hand("bo", Some("ship.hail"))]);
    for name in ["ann", "bo"] {
        let mut host = inbox_of(&fake, name);
        host.until("what sends a message", |h| h.table.message().is_some());
        let (address, acts) = host.table.message().unwrap();
        assert_eq!((address, acts.text.as_deref()), (&*format!("fleet:f/ship:s/hand:{name}"), Some(&*format!("Message {name}"))));
        assert_eq!(acts.buttons.iter().map(|button| button.label.as_str()).collect::<Vec<_>>(), ["Hail"]);
        assert!(host.table.selected().is_none() && host.table.send(0, " ").is_err(), "a message needs words");
        host.table.send(0, "Heave to").unwrap();
        assert_eq!(host.table.sending(), Acting::Pending);
        assert!(host.table.send(0, "Heave to").is_err(), "sent twice, it goes once");
        host.until("the answer", |h| h.table.sending() == Acting::Idle);
        let requests = fake.requests();
        let sent: Json = serde_json::from_slice(&requests.iter().rfind(|request| request.method == "POST").unwrap().body).unwrap();
        assert_eq!((&sent["subjects"], &sent["params"]), (&json!(["fleet:f/ship:s"]), &json!({"hand": name, "words": "Heave to"})));
    }
}

#[test]
fn a_message_refused_says_why_and_marks_no_letter() {
    let mut held = letter("a", "waiting", 1);
    held.insert("to".into(), text("fleet:f/ship:s/hand:ann"));
    let fake = crewed(letters_to_hands(vec![held]), vec![hand("ann", Some("ship.hail"))]);
    let mut host = inbox_of(&fake, "ann");
    host.table.select("letter:a");
    host.until("the letter", |h| h.table.poll_selection(&mut h.grid));
    host.until("what sends a message", |h| h.table.message().is_some());
    host.table.send(0, "Mutiny").unwrap();
    host.until("the refusal", |h| h.table.sending() == Acting::Failed("not on this ship"));
    assert_eq!(host.table.acting(&mut host.grid), Acting::Idle);
    assert!(host.table.message().is_some(), "it can be sent again");
}

#[test]
fn no_message_is_offered_where_none_is_taken() {
    let mut mine = letter("a", "waiting", 1);
    mine.insert("to".into(), text("fleet:f/ship:s/hand:ann"));
    let fake = crewed(letters_to_hands(vec![mine]), vec![hand("ann", Some("ship.hail"))]);
    let endpoint = Endpoint::Tcp(fake.url().unwrap());
    let link = Link::subscribed(&inbox::link(""), "fleet:f/ship:s/hand:ann").unwrap();
    let mut own = Host::open_link(&ServedLink { endpoint, link });
    own.until("the letter", |h| rows(h).len() == 1);
    assert!(own.table.message().is_none(), "one's own inbox is no one to write to");

    let mut host = inbox_of(&fake, "ann");
    host.until("what sends a message", |h| h.table.message().is_some());
    let row = |message| Step::Upsert { table: "crew".into(), row: hand("ann", message) };
    let gone = Step::Delete { table: "crew".into(), key: vec![text("fleet:f/ship:s/hand:ann")] };
    // Names no verb, one only a crew runs, one its server lacks; then no such hand.
    for unsent in [row(None), row(Some("ship.secret")), row(Some("ship.sink")), gone] {
        fake.push(unsent);
        host.until("it goes", |h| h.table.message().is_none());
        assert!(host.table.send(0, "Heave to").is_err());
        fake.push(row(Some("ship.hail")));
        host.until("it comes back", |h| h.table.message().is_some());
    }
}

#[test]
fn a_crew_members_session_has_an_inbox() {
    assert!(inbox::has_one("session", "host:h/convoy:c%231/role:coder/session:s%232"));
    assert!(!inbox::has_one("convoy", "project:p/convoy:c%231") && !inbox::has_one("session", "host:h/session:s"));
}
