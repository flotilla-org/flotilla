//! What the picker's screen shows of a [`Form`].

use serde_json::Value;

use super::preview::{Clash, Field, Offer, Preview, SourceKind};
use super::{Chosen, Form, PROJECT, REASON, TITLE};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    /// What the picked workflow asks; empty until flotilla says what there is.
    pub question: String,
    /// The workflows flotilla offers, and the picked one where that isn't among them.
    pub kinds: Vec<Kind>,
    /// The workflows with no description, by name; and whether their list is open.
    pub others: Vec<Kind>,
    pub more: bool,
    /// What a start would open, where and with what.
    pub sentence: Vec<Word>,
    /// The person's choices that the sentence has no place for.
    pub picked: Vec<Word>,
    pub options: bool,
    /// The values the sentence doesn't say: all of them with the options open, else those a
    /// workflow needs.
    pub rows: Vec<Row>,
    /// The row whose menu is open.
    pub menu: Option<Row>,
    /// What the last choice changed, with the choices it dropped to restore.
    pub changed: String,
    pub troubles: Vec<Trouble>,
    /// Flotilla could not answer; the first trouble says why.
    pub unreachable: bool,
    /// Flotilla has yet to answer about the present choices.
    pub asking: bool,
    /// It would take a start of the present choices, given a message.
    pub ready: bool,
    pub texts: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kind {
    pub workflow: String,
    pub label: String,
    pub help: String,
    pub selected: bool,
}

/// A piece of a sentence: the value of row `key`, which can be changed, or words around it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Word {
    /// Empty for words that only join.
    pub key: String,
    pub text: String,
    pub own: bool,
    pub open: bool,
    /// Changed by typing, among the options.
    pub typed: bool,
    /// No answer changes it.
    pub steady: bool,
    /// Why it is what it is.
    pub about: String,
    /// The longest it can say, so what is under the sentence stays where it is.
    pub longest: String,
}

impl Word {
    fn plain(text: impl Into<String>) -> Self {
        let text = text.into();
        Self { longest: text.clone(), text, ..Self::default() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowKind {
    #[default]
    One,
    Many,
    Text,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    pub kind: RowKind,
    pub label: String,
    /// What a start would use; a text row's own text.
    pub value: String,
    /// What an empty text row would use.
    pub placeholder: String,
    pub source: String,
    pub own: bool,
    pub open: bool,
    /// What undoing the person's choice goes back to, once flotilla has said.
    pub back_to: String,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub label: String,
    pub note: String,
    pub selected: bool,
    /// Choosing it drops another choice, or nothing can choose it.
    pub dimmed: bool,
    pub refused: bool,
}

/// Something a start would be refused for, with the row whose choice undone would mend it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trouble {
    pub text: String,
    pub undo: String,
    pub fix: String,
    /// What stands behind `text`, by line, for a person who asks why; and whether one has.
    pub why: String,
    pub why_open: bool,
}

/// Shown in place of a value while flotilla cannot be reached.
const UNKNOWN: &str = "…";

const NOT_SET: &str = "not set";
const YOUR_PICK: &str = "your pick";
const LAST_TIME: &str = "from last time";

/// For a workflow that says nothing of itself.
const QUESTION: &str = "What should it do?";

/// The values the sentence says.
const SAID: [&str; 4] = [PROJECT, SURFACE, "model", PLACEMENT];
const SURFACE: &str = "surface";
const PLACEMENT: &str = "placement";

/// The longest text the sentence repeats of one typed.
const TYPED: usize = 40;

/// What opens, for a value of `surface`.
fn opens(surface: &str, many: bool) -> Option<&'static str> {
    Some(match (surface, many) {
        ("agent-view", false) => "a conversation",
        ("agent-view", true) => "the agents' conversations",
        ("cli", false) => "the agent's terminal",
        ("cli", true) => "the agents' terminals",
        ("any", _) => "a conversation or a terminal",
        _ => return None,
    })
}

/// How a person sets `field`.
pub(super) fn kind(field: &Field) -> RowKind {
    match field.name.as_str() {
        "features" => RowKind::Many,
        "needs" | "promises" | TITLE | REASON => RowKind::Text,
        name if name.starts_with("inputs.") && !matches!(field.input_type.as_deref(), Some("choice" | "flag")) => RowKind::Text,
        _ => RowKind::One,
    }
}

/// The order the rows show in: what most starts change first.
fn rank(field: &Field) -> usize {
    // A reason is asked for only by some machines, so nothing is under it to move.
    let order = [PROJECT, "model", "harness", "placement", "account", "inputs", "surface", "needs", "promises", "features", TITLE, REASON];
    let name = field.name.split('.').next().unwrap_or_default();
    order.iter().position(|held| *held == name).unwrap_or(order.len())
}

impl Form {
    pub fn view(&self) -> View {
        let settled = self.settled();
        let mut view = View {
            more: self.more,
            options: self.options,
            texts: self.texts,
            ready: settled.is_some_and(|preview| preview.ready) && self.workflow.is_some(),
            ..View::default()
        };
        match &self.answer {
            Some((asked, Err(reason))) if *asked == self.request(None) => {
                view.unreachable = true;
                view.troubles.push(Trouble { text: format!("flotilla could not say what it would use: {reason}"), ..Trouble::default() });
            }
            _ => view.asking = settled.is_none(),
        }
        if self.known.is_some() || view.unreachable {
            view.question = QUESTION.to_owned();
        }
        let Some(known) = &self.known else { return view };
        self.workflows(known, &mut view);
        if self.workflow.is_none() {
            return view;
        }
        let mut fields: Vec<&Field> = known.fields.iter().filter(|field| field.key().is_some()).collect();
        fields.sort_by_key(|field| rank(field));
        let roles = known.fields.iter().filter(|field| field.name == "harness").count();
        let rows: Vec<(&Field, Row)> =
            fields.into_iter().map(|field| (field, self.row_of(known, field, !view.unreachable, roles > 1))).collect();
        view.menu = rows.iter().map(|(_, row)| row).find(|row| self.row.as_ref() == Some(&row.key)).cloned();
        view.sentence = self.sentence(&rows, roles > 1);
        for (field, row) in rows {
            if SAID.contains(&field.name.as_str()) {
                continue;
            }
            let empty = row.kind == RowKind::Many && row.choices.is_empty();
            if (self.options && !empty) || field.required() {
                view.rows.push(row);
            } else if row.own && !view.picked.iter().any(|word| word.key == row.key) {
                let before = if view.picked.is_empty() { "Also picked: " } else { ", " };
                view.picked.push(Word::plain(format!("{before}{} ", lower(&row.label))));
                view.picked.push(self.word(&row, short(&row.value)));
            }
        }
        if !view.picked.is_empty() {
            view.picked.push(Word::plain("."));
        }
        if let Some(preview) = settled {
            view.changed = self.changed(preview);
            view.troubles.extend(preview.refusals.iter().map(|refusal| {
                let mended = self.refused(preview, refusal).and_then(|key| {
                    let field = preview.field(&key)?;
                    let other = self.without(&key)?;
                    let refused = other.refusals.iter().any(|held| held.field == refusal.field && held.role == refusal.role);
                    let back = other.field(&key).filter(|_| !refused)?;
                    let value = value(back)?;
                    // A draw's "Usually X" is nothing to use.
                    let fix = match (kind(field), back.value.is_null()) {
                        (RowKind::One, false) => format!("Use {value} instead"),
                        _ => "Undo my pick".to_owned(),
                    };
                    Some((key, fix))
                });
                let (undo, fix) = mended.unwrap_or_default();
                let text = refusal.said().to_owned();
                Trouble { why: refusal.details.join("\n"), why_open: self.why.as_ref() == Some(&text), text, undo, fix }
            }));
        }
        view
    }

    fn workflows(&self, known: &Preview, view: &mut View) {
        let Some(workflows) = known.workflows() else { return };
        for offer in &workflows.options {
            let selected = self.workflow.as_ref() == Some(&offer.value);
            let label = offer.label.clone().unwrap_or_else(|| offer.value.clone());
            let kind = Kind { workflow: offer.value.clone(), label, help: offer.help.clone().unwrap_or_default(), selected };
            if selected {
                view.question = offer.prompt.clone().unwrap_or_else(|| QUESTION.to_owned());
            }
            if offer.offered != Some(true) {
                view.others.push(kind.clone());
            }
            if offer.offered == Some(true) || selected {
                view.kinds.push(kind);
            }
        }
    }

    /// What a start would open, where and with what.
    fn sentence(&self, rows: &[(&Field, Row)], many: bool) -> Vec<Word> {
        let find = |name: &str| rows.iter().find(|(field, _)| field.name == name);
        let mut said = Vec::new();
        match find(SURFACE) {
            Some((field, row)) => {
                let value = |value: &str| opens(value, many).map_or_else(|| value.to_owned(), str::to_owned);
                let held = self.chosen.get(SURFACE).and_then(|chosen| chosen.values.first()).cloned().or_else(|| field.text());
                let text = held.filter(|_| row.value != UNKNOWN).map_or_else(|| row.value.clone(), |held| value(&held));
                let longest = longest(field.options.iter().map(|offer| value(&offer.value)).chain([text.clone()]));
                said.extend([Word::plain("Opens "), Word { longest, ..self.word(row, text) }, Word::plain(" ")]);
            }
            None => said.push(Word::plain("Starts ")),
        }
        said.push(Word::plain(if self.stays { "in a workspace of its own" } else { "here" }));
        if let Some((_, row)) = find(PROJECT) {
            said.extend([Word::plain(", in "), Word { steady: true, ..self.word(row, row.value.clone()) }]);
        }
        let agents = self.agents(rows);
        let last = agents.len().saturating_sub(1);
        for (at, (word, roles)) in agents.into_iter().enumerate() {
            said.push(Word::plain(match at {
                0 => ", with ",
                at if at == last => " and ",
                _ => ", ",
            }));
            said.push(word);
            if many {
                said.push(Word::plain(format!(" as {}", roles.join(" and "))));
            }
        }
        if let Some((field, row)) = find(PLACEMENT) {
            let chosen = self.chosen.get(PLACEMENT).and_then(|chosen| chosen.values.first());
            let (machine, sandbox) = match chosen {
                Some(chosen) => {
                    let offer = field.options.iter().find(|offer| offer.value == *chosen);
                    offer.map_or((None, None), |offer| (offer.machine.clone(), offer.sandbox))
                }
                None if row.value == UNKNOWN => (None, None),
                None => (field.machine.clone(), field.sandbox),
            };
            let text = match row.value.as_str() {
                NOT_SET => "a machine yet to be settled".to_owned(),
                label => machine.unwrap_or_else(|| label.to_owned()),
            };
            let machines = field.options.iter().map(|offer| offer.machine.clone().unwrap_or_else(|| named(field, &offer.value)));
            let longest = longest(machines.chain([text.clone()]));
            let on = if sandbox == Some(true) { ", in a sandbox on " } else { ", on " };
            said.extend([Word { longest: ", in a sandbox on ".to_owned(), ..Word::plain(on) }, Word { longest, ..self.word(row, text) }]);
        }
        said.push(Word::plain("."));
        said
    }

    /// Each agent's model, or its harness where flotilla gives it none, with the roles that have it.
    fn agents(&self, rows: &[(&Field, Row)]) -> Vec<(Word, Vec<String>)> {
        let mut agents: Vec<(Word, Vec<String>)> = Vec::new();
        let of = |name: &str, role: &Option<String>| rows.iter().find(|(field, _)| field.name == name && field.role == *role);
        for (field, row) in rows.iter().filter(|(field, _)| matches!(field.name.as_str(), "model" | "harness")) {
            if field.name == "harness" && of("model", &field.role).is_some() {
                continue;
            }
            let role = field.role.clone().unwrap_or_default();
            if let Some((_, roles)) = agents.iter_mut().find(|(word, _)| word.key == row.key) {
                roles.push(role);
                continue;
            }
            let mut text = said(field, row);
            if row.value == NOT_SET {
                let harness = of("harness", &field.role).filter(|(held, harness)| held.name != field.name && harness.value != NOT_SET);
                let harness = harness.map_or_else(|| "an agent".to_owned(), |(field, row)| said(field, row));
                text = format!("{harness} ({} {NOT_SET})", field.label.to_lowercase());
            }
            let most = longest(field.options.iter().map(|offer| named(field, &offer.value)));
            let longest = longest([format!("{most} {USUAL}"), format!("usually {most}"), text.clone()]);
            agents.push((Word { longest, ..self.word(row, text) }, vec![role]));
        }
        agents
    }

    fn word(&self, row: &Row, text: String) -> Word {
        Word {
            key: row.key.clone(),
            longest: text.clone(),
            text,
            own: row.own,
            open: self.row.as_ref() == Some(&row.key) && self.at_word,
            typed: row.kind == RowKind::Text,
            steady: false,
            about: row.source.clone(),
        }
    }

    fn row_of(&self, known: &Preview, field: &Field, reached: bool, many_roles: bool) -> Row {
        let key = field.key().unwrap_or_default();
        let chosen = self.chosen.get(&key);
        let own = self.own(&key);
        let kind = kind(field);
        let own_value = || match chosen {
            Some(chosen) => chosen.values.iter().map(|value| named(field, value)).collect::<Vec<_>>().join(", "),
            None => self.project.as_deref().map(|project| named(field, project)).unwrap_or_default(),
        };
        let project = self.project_name().filter(|_| key == PROJECT);
        // The last answer's, until the next is here.
        let flotillas = || match (reached, self.goes_with(&key)) {
            (false, _) => UNKNOWN.to_owned(),
            (true, Some((_, harness))) => named(field, harness),
            (true, None) => value(field).unwrap_or_else(|| NOT_SET.to_owned()),
        };
        let mut row = Row {
            kind,
            label: match &field.role {
                Some(role) if many_roles => format!("{} ({role})", field.label),
                _ => field.label.clone(),
            },
            own,
            open: self.row.as_ref() == Some(&key) && !self.at_word,
            source: self.source(field, &key, chosen, reached),
            value: match (own, kind) {
                (true, _) => own_value(),
                (false, RowKind::Text) => String::new(),
                // Undoing a project goes back to one that is known, so no answer changes it.
                (false, _) => project.map_or_else(flotillas, |project| named(field, &project)),
            },
            ..Row::default()
        };
        if kind == RowKind::Text {
            row.placeholder = match (reached, value(field)) {
                (true, Some(value)) => value,
                (true, None) => field.description.clone().unwrap_or_default(),
                (false, _) => UNKNOWN.to_owned(),
            };
        }
        if own && self.row.as_ref() == Some(&key) {
            let other = self.without(&key);
            row.back_to = other.and_then(|other| value(other.field(&key)?)).unwrap_or_default();
        }
        let held = |offer: &Offer| match chosen {
            Some(chosen) => chosen.values.contains(&offer.value),
            None if key == PROJECT && self.project.is_some() => self.project.as_ref() == Some(&offer.value),
            None => match self.goes_with(&key) {
                Some((_, harness)) => offer.value == harness,
                None => reached && holds(&field.value, &offer.value),
            },
        };
        row.choices = match field.input_type.as_deref() {
            Some("flag") => ["true", "false"]
                .map(|value| {
                    let selected = match chosen {
                        Some(chosen) => chosen.values.iter().any(|held| held == value),
                        None => reached && holds(&field.value, value),
                    };
                    Choice { value: value.to_owned(), label: named(field, value), selected, ..Choice::default() }
                })
                .to_vec(),
            _ => field
                .options
                .iter()
                .map(|offer| {
                    let (note, dimmed) = self.note(known, field, offer);
                    Choice {
                        value: offer.value.clone(),
                        label: match field.name.as_str() {
                            SURFACE => upper(&named(field, &offer.value)),
                            _ => named(field, &offer.value),
                        },
                        note,
                        selected: held(offer),
                        dimmed,
                        refused: offer.refused.is_some(),
                    }
                })
                .collect(),
        };
        row.key = key;
        row
    }

    /// What `offer` says of itself: why it cannot be chosen, or what choosing it would change.
    fn note(&self, known: &Preview, field: &Field, offer: &Offer) -> (String, bool) {
        if let Some(refused) = &offer.refused {
            // An older flotilla gives no details.
            let said = if offer.details.is_empty() { refused.clone() } else { offer.details.join("; ") };
            return (said, true);
        }
        // A harness that only goes with the model changes with it.
        let follows = |clash: &&Clash| field.name == "model" && clash.field == "harness" && self.clashing(clash).is_empty();
        let clashes: Vec<&Clash> = offer.clashes.iter().filter(|clash| !follows(clash)).collect();
        let Some(first) = clashes.first() else {
            let undrawn = offer.never_drawn.as_ref().map(|why| format!("never drawn, only chosen: {why}"));
            return (undrawn.or_else(|| offer.help.clone()).unwrap_or_default(), false);
        };
        let mut dropped: Vec<String> = clashes.iter().flat_map(|clash| self.clashing(clash)).collect();
        dropped.dedup();
        let names: Vec<String> = dropped.iter().filter_map(|key| known.field(key)).map(|field| field.label.to_lowercase()).collect();
        match names.is_empty() {
            true => (first.reason.clone(), true),
            false => (format!("{} · will change {}", first.reason, names.join(" and ")), true),
        }
    }

    fn source(&self, field: &Field, key: &str, chosen: Option<&Chosen>, reached: bool) -> String {
        if let Some(chosen) = chosen {
            return if chosen.last_time { LAST_TIME } else { YOUR_PICK }.to_owned();
        }
        if key == PROJECT {
            if self.project.is_some() {
                return YOUR_PICK.to_owned();
            }
            if self.origin.is_some() {
                return "the project you were in".to_owned();
            }
        }
        if !reached {
            return String::new();
        }
        if let Some((model, _)) = self.goes_with(key) {
            return format!("goes with {model}");
        }
        let named = |what: &str| match &field.source.name {
            Some(name) => format!("set by the {name} {what}"),
            None => format!("set by the {what}"),
        };
        match field.source.kind {
            // Not chosen here, yet flotilla took it from the request: nothing to add.
            SourceKind::Request | SourceKind::Unknown => String::new(),
            SourceKind::Project => named("project"),
            SourceKind::Fleet => "set for the fleet".to_owned(),
            SourceKind::Workflow => "set by the workflow".to_owned(),
            SourceKind::Builtin => "flotilla's default".to_owned(),
            SourceKind::Computed => field.source.reason.clone().unwrap_or_default(),
            SourceKind::Draw if field.odds.len() > 1 => {
                let mut odds: Vec<_> = field.odds.iter().collect();
                odds.sort_by(|a, b| b.chance.total_cmp(&a.chance));
                let odds: Vec<String> =
                    odds.iter().map(|odds| format!("{} {:.0}%", self::named(field, &odds.value), odds.chance * 100.0)).collect();
                format!("drawn at start: {}", odds.join(", "))
            }
            SourceKind::Draw => "the only one that fits".to_owned(),
            SourceKind::Unset if field.required() => "needed".to_owned(),
            SourceKind::Unset => String::new(),
        }
    }

    /// Flotilla's answer to the present choices less row `key`'s.
    fn without(&self, key: &str) -> Option<&Preview> {
        self.undone.get(&self.request(Some(key)))?.as_ref().ok()
    }

    /// One line on the choices the last one dropped.
    fn changed(&self, preview: &Preview) -> String {
        let Some(replaced) = &self.replaced else { return String::new() };
        let changes = replaced.dropped.iter().filter_map(|key| preview.field(key)).map(|field| {
            let now = value(field).unwrap_or_else(|| "unset".to_owned());
            // A draw's "Usually X" reads on from "to".
            let now = now.strip_prefix("Usually ").map_or(now.clone(), |usual| format!("usually {usual}"));
            format!("{} to {now}", field.label.to_lowercase())
        });
        format!("Changed {}: {}.", changes.collect::<Vec<_>>().join(" and "), replaced.reason)
    }
}

/// How the sentence says it is a value set for a start that picks none.
const USUAL: &str = "(the usual)";

/// What the sentence says of an agent's `row`: a draw reads on from "with".
fn said(field: &Field, row: &Row) -> String {
    let set = matches!(field.source.kind, SourceKind::Project | SourceKind::Fleet | SourceKind::Workflow | SourceKind::Builtin);
    if row.own || row.value == UNKNOWN || row.value == NOT_SET {
        return row.value.clone();
    }
    match set && !field.value.is_null() {
        true => format!("{} {USUAL}", row.value),
        false if field.value.is_null() => lower(&row.value),
        false => row.value.clone(),
    }
}

fn longest(texts: impl IntoIterator<Item = String>) -> String {
    texts.into_iter().max_by_key(|text| text.chars().count()).unwrap_or_default()
}

/// `text` as it reads inside a sentence, and at the start of one.
fn lower(text: &str) -> String {
    recased(text, |first| first.to_lowercase().collect())
}

fn upper(text: &str) -> String {
    recased(text, |first| first.to_uppercase().collect())
}

fn recased(text: &str, recase: impl Fn(char) -> String) -> String {
    let mut rest = text.chars();
    rest.next().map_or_else(String::new, |first| recase(first) + rest.as_str())
}

/// A typed text on one line, cut short.
fn short(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(TYPED) {
        Some((at, _)) => format!("{}…", line[..at].trim_end()),
        None => line,
    }
}

/// What people call `value` of `field`.
fn named(field: &Field, value: &str) -> String {
    if let (SURFACE, Some(opens)) = (field.name.as_str(), opens(value, false)) {
        return opens.to_owned();
    }
    if field.input_type.as_deref() == Some("flag") {
        return if value == "true" { "Yes" } else { "No" }.to_owned();
    }
    let label = field.options.iter().find(|offer| offer.value == value).and_then(|offer| offer.label.clone());
    label.unwrap_or_else(|| value.to_owned())
}

/// What a start would use for `field`: a draw never as settled while more than one is open.
fn value(field: &Field) -> Option<String> {
    let first = field.odds.iter().max_by(|a, b| a.chance.total_cmp(&b.chance));
    if let (true, Some(first)) = (field.value.is_null(), first) {
        let level: Vec<String> =
            field.odds.iter().filter(|odds| (odds.chance - first.chance).abs() < 0.005).map(|odds| named(field, &odds.value)).collect();
        return Some(match level.as_slice() {
            [usual] => format!("Usually {usual}"),
            [one, other] => format!("Either {one} or {other}"),
            all => format!("Any of {}", all.len()),
        });
    }
    let text = |value: &Value| match value {
        Value::String(value) => Some(named(field, value)),
        Value::Bool(value) => Some(named(field, &value.to_string())),
        Value::Number(value) => Some(value.to_string()),
        // A promise: its kind and the name it is kept under.
        Value::Object(promise) => {
            let part = |name: &str| promise.get(name).and_then(Value::as_str).unwrap_or_default();
            Some(format!("{}:{}", part("kind"), part("label")))
        }
        Value::Null | Value::Array(_) => None,
    };
    match &field.value {
        Value::Array(values) => Some(values.iter().filter_map(text).collect::<Vec<_>>().join(", ")).filter(|value| !value.is_empty()),
        value => text(value).filter(|value| !value.is_empty()),
    }
}

/// Whether `value`, a text, a flag or a list of texts, is or holds `text`.
fn holds(value: &Value, text: &str) -> bool {
    match value {
        Value::String(value) => value == text,
        Value::Bool(value) => value.to_string() == text,
        Value::Array(values) => values.iter().any(|value| holds(value, text)),
        _ => false,
    }
}
