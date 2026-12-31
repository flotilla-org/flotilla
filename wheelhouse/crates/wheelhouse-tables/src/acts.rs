//! What can be done with a row, for a page or a menu to offer
//! (docs/core/sidebar-design/inbox.md): its server's verbs with the fields
//! each asks for, and for a table's selected row the few that fit under one
//! text box as buttons.
//! Nothing here knows a verb: all of it comes from the catalogue.
use binnacle_core::{ActionMark, Availability, Grid, Key, ParamValue};
use binnacle_described::question;
use binnacle_memory::PumpSource;
use rigging_verbs::{applies, for_person, Applicability, Catalogue, Effect, Fields, Param, Picks, Verb};

use crate::described::Described;
use crate::{Kind, Table};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    /// Text of several lines.
    Text,
    Line,
    Number,
    /// One of its options; a boolean's are `true` and `false`.
    Choice,
}

/// A parameter an act asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub label: String,
    pub kind: FieldKind,
    pub required: bool,
    pub default: String,
    pub options: Vec<String>,
}

/// A verb of the selected row, or of what it is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Act {
    pub verb: String,
    pub label: String,
    pub help: String,
    /// What to ask before it runs; empty for nothing.
    pub confirm: String,
    /// Why it can't run on this row; empty when it can.
    pub unavailable: String,
    pub destructive: bool,
    pub fields: Vec<Field>,
    /// It runs on what the row is about, not on the row's own subject.
    pub about: bool,
}

/// An act run with the text box's text, and one of its options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub act: usize,
    pub label: String,
    /// The field and the option it stands for.
    option: Option<(usize, usize)>,
    /// The field that takes the text.
    pub text: Option<usize>,
    /// It can't run without text.
    pub needs_text: bool,
    /// Its act asks first, so it opens the act's form, which holds the question.
    pub asks: bool,
}

/// The selected row's acts, in the catalogue's order, and those that fit
/// under one text box, the likeliest last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Acts {
    pub acts: Vec<Act>,
    pub buttons: Vec<Button>,
    /// What the text box asks for; `None` where no button takes text.
    pub text: Option<String>,
    /// An act can do more than its button, or has none.
    pub more: bool,
}

/// How the last act run on the selected item stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acting<'a> {
    Idle,
    Pending,
    Failed(&'a str),
}

/// The acts as last read, for which row, data and catalogue.
#[derive(Debug, Default)]
pub(crate) struct Read {
    of: Option<(Key, u64, u64)>,
    acts: Acts,
}

impl Table {
    /// The selected row's acts, read again only when it, the table or the
    /// catalogue changed.
    pub fn acts(&mut self) -> &Acts {
        let of = self.selected_row().map(|row| {
            let catalogue = if let Kind::Described(d) = &self.kind { d.feed.served.server.catalogue } else { 0 };
            (row, self.revision, catalogue)
        });
        if self.acts.of != of {
            self.acts.of = of;
            self.acts.acts = match (&mut self.kind, of) {
                (Kind::Described(d), Some((row, ..))) => d.acts(row),
                _ => Acts::default(),
            };
        }
        &self.acts.acts
    }

    /// Runs button `button` of [`Table::acts`] with `text`.
    pub fn press(&mut self, grid: &mut Grid, button: usize, text: &str) -> Result<(), String> {
        let (act, given) = self.acts().pressed(button, text)?;
        self.run_act(grid, act, &given)
    }

    /// Runs act `act` with a text for each of its fields, in order: an error
    /// says which one can't be sent as it is, or that the last act on the
    /// item has no answer yet.
    pub fn run_act(&mut self, grid: &mut Grid, act: usize, given: &[impl AsRef<str>]) -> Result<(), String> {
        let act = self.acts().acts.get(act).ok_or("no such act")?;
        let (verb, values) = (act.verb.clone(), act.values(given)?);
        idle(self.acting(grid))?;
        self.act(&verb, &values, grid).then_some(()).ok_or_else(|| "its server no longer offers it".to_owned())
    }

    /// How the last act on the selected item stands, by its row's mark.
    pub fn acting<'a>(&self, grid: &'a mut Grid) -> Acting<'a> {
        self.selected_row().map_or(Acting::Idle, |row| acting(grid, row))
    }

    /// As [`Table::acting`], of the item at `address`; `None` once it left.
    pub fn acting_on<'a>(&self, grid: &'a mut Grid, address: &str) -> Option<Acting<'a>> {
        self.row_of(address).map(|row| acting(grid, row))
    }
}

impl Acts {
    /// What pressing button `button` with `text` runs: an act, with a text for
    /// each of its fields.
    pub(crate) fn pressed(&self, button: usize, text: &str) -> Result<(usize, Vec<String>), String> {
        let button = self.buttons.get(button).ok_or("no such button")?;
        let act = &self.acts[button.act];
        if button.asks {
            return Err(act.confirm.clone());
        }
        let mut given = vec![String::new(); act.fields.len()];
        if let Some((field, option)) = button.option {
            given[field].clone_from(&act.fields[field].options[option]);
        }
        if let Some(field) = button.text {
            given[field] = text.to_owned();
        }
        Ok((button.act, given))
    }
}

impl Act {
    /// It has a form to fill in, or a question to answer, before it runs.
    pub fn asks(&self) -> bool {
        !self.fields.is_empty() || !self.confirm.is_empty()
    }

    /// Its parameters, from a text for each of its fields: an error says which
    /// one can't be sent as it is.
    pub fn values(&self, given: &[impl AsRef<str>]) -> Result<Vec<(String, ParamValue)>, String> {
        if !self.unavailable.is_empty() {
            return Err(self.unavailable.clone());
        }
        let mut values = Vec::new();
        for (at, field) in self.fields.iter().enumerate() {
            let text = given.get(at).map_or("", |text| text.as_ref());
            if text.trim().is_empty() {
                if field.required {
                    return Err(format!("{} is needed", field.label));
                }
                continue;
            }
            let value = match field.kind {
                FieldKind::Number => {
                    let number = text.trim().parse().ok().filter(|n: &f64| n.is_finite());
                    ParamValue::Number(number.ok_or_else(|| format!("{} is not a number", field.label))?)
                }
                FieldKind::Choice if field.options == BOOLEAN => ParamValue::Boolean(text == BOOLEAN[0]),
                _ => ParamValue::Text(text.to_owned()),
            };
            values.push((field.name.clone(), value));
        }
        Ok(values)
    }
}

pub(crate) fn acting(grid: &mut Grid, row: Key) -> Acting<'_> {
    match grid.snapshot().action_mark(row) {
        Some(ActionMark::Pending { .. }) => Acting::Pending,
        Some(ActionMark::Failed { reason }) => Acting::Failed(reason),
        _ => Acting::Idle,
    }
}

/// Whether another act may run: pressed twice, one is sent once.
pub(crate) fn idle(acting: Acting) -> Result<(), String> {
    match acting {
        Acting::Pending => Err("the last one has no answer yet".to_owned()),
        _ => Ok(()),
    }
}

const BOOLEAN: [&str; 2] = ["true", "false"];

impl Described {
    /// Row `row`'s acts.
    fn acts(&mut self, row: Key) -> Acts {
        let offered = PumpSource::row_actions(&mut self.source, row);
        let source = &self.source;
        let fields = source.row_fields(row).unwrap_or_default();
        self.feed
            .served
            .server
            .verbs
            .catalogue(|catalogue| {
                let mut acts = Acts::default();
                // The row's own verbs, then those of what it is about.
                let mut ranked: Vec<(u8, Button)> = Vec::new();
                for (name, availability) in &offered {
                    let Some(verb) = catalogue.verb(name).filter(|verb| offered_on_one(verb)) else {
                        continue;
                    };
                    let Some(target) = source.verb_target(row, name) else { continue };
                    let given = |param: &Param| target.fills.iter().any(|(name, _)| *name == param.name);
                    let act = act(catalogue, verb, availability, target.question(verb, &fields).unwrap_or_default(), given);
                    let act = Act { about: target.about, ..act };
                    // What a row names for a verb to need is what it is most
                    // about: a crew of its convoy, not the convoy.
                    let needed = catalogue.params(name).any(|param| param.required && given(param));
                    let before = ranked.len();
                    if (!target.about || needed) && act.unavailable.is_empty() {
                        let rank = |button: &Button| match (needed, button.text) {
                            (true, _) => 2,
                            (false, Some(_)) => 1,
                            (false, None) => 0,
                        };
                        ranked.extend(buttons(acts.acts.len(), &act).into_iter().map(|button| (rank(&button), button)));
                    }
                    let shown = ranked[before..].first().map_or(0, |(_, button)| button.option.iter().count() + button.text.iter().count());
                    acts.more |= ranked.len() == before || shown < act.fields.len();
                    acts.acts.push(act);
                }
                ranked.sort_by_key(|(rank, _)| *rank);
                acts.buttons = ranked.into_iter().map(|(_, button)| button).collect();
                let text = acts.buttons.last().filter(|button| button.text.is_some());
                let text = text.or_else(|| acts.buttons.iter().rev().find(|button| button.text.is_some()));
                acts.text = text.and_then(|button| Some(acts.acts[button.act].fields[button.text?].label.clone()));
                acts
            })
            .unwrap_or_default()
    }
}

/// Whether `verb` is one to offer on a single row. One that only reads isn't:
/// there is nowhere to show its answer.
fn offered_on_one(verb: &Verb) -> bool {
    verb.effect != Effect::Read && verb.picks != Picks::Set
}

/// What a person can do now with a subject of `kind` whose row says `fields`,
/// for a menu: a verb that doesn't apply to it is left out.
pub(crate) fn applicable(catalogue: &Catalogue, kind: &str, fields: &Fields) -> Vec<Act> {
    (catalogue.verbs_for(kind))
        .filter(|verb| offered_on_one(verb) && verb.broken.is_none())
        .filter(|verb| for_person(verb, fields) && applies(verb, fields) == Applicability::Applies)
        .map(|verb| act(catalogue, verb, &Availability::Available, question(verb, fields).unwrap_or_default(), |_| false))
        .collect()
}

pub(crate) fn act(catalogue: &Catalogue, verb: &Verb, availability: &Availability, confirm: String, given: impl Fn(&Param) -> bool) -> Act {
    Act {
        verb: verb.name.clone(),
        label: verb.label.clone(),
        help: verb.help.clone().unwrap_or_default(),
        confirm,
        destructive: verb.effect == Effect::Destructive,
        unavailable: match (&verb.broken, availability) {
            (Some(reason), _) | (None, Availability::Inapplicable { condition: reason } | Availability::Broken { reason }) => {
                reason.clone()
            }
            (None, Availability::Available) => String::new(),
        },
        fields: catalogue.params(&verb.name).filter(|param| !given(param)).map(field).collect(),
        about: false,
    }
}

fn field(param: &Param) -> Field {
    let kind = match param.ty.as_str() {
        "text" | "json" => FieldKind::Text,
        "integer" | "number" => FieldKind::Number,
        "bool" | "enum" => FieldKind::Choice,
        _ => FieldKind::Line,
    };
    Field {
        name: param.name.clone(),
        label: param.label.clone(),
        kind,
        required: param.required,
        default: param.default.clone().unwrap_or_default(),
        options: match param.ty.as_str() {
            "bool" => BOOLEAN.map(String::from).to_vec(),
            _ => param.options.clone().unwrap_or_default(),
        },
    }
}

/// `act` as buttons under a text box, where that is all it needs: one, or
/// one for each option of the choice it needs, its first last. One that asks
/// first is a button only where its question is all there is to answer.
pub(crate) fn buttons(at: usize, act: &Act) -> Vec<Button> {
    let of = |kind: FieldKind| act.fields.iter().enumerate().filter(move |(_, field)| field.kind == kind);
    let mut choices = of(FieldKind::Choice).filter(|(_, field)| field.required);
    let mut texts = of(FieldKind::Text);
    let (choice, text) = (choices.next(), texts.next());
    let more = choices.next().is_some() || texts.next().is_some();
    let other = act.fields.iter().any(|field| field.required && matches!(field.kind, FieldKind::Line | FieldKind::Number));
    let asks = !act.confirm.is_empty();
    if more || other || (asks && !act.fields.is_empty()) {
        return Vec::new();
    }
    let button = |label: String, option| Button {
        act: at,
        label,
        option,
        text: text.map(|(at, _)| at),
        needs_text: text.is_some_and(|(_, field)| field.required),
        asks,
    };
    match choice {
        None => vec![button(act.label.clone(), None)],
        Some((at, field)) => {
            let options = field.options.iter().enumerate();
            options.map(|(option, value)| button(crate::capitalized(value), Some((at, option)))).rev().collect()
        }
    }
}
