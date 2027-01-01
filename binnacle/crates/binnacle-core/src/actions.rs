//! Row Actions: what a row's menu offers to do with the row, or with the
//! picks the view shows. A Table Source gives a catalogue per table and a
//! host action provider adds its own; the Grid asks for each action's
//! availability only for the targets (the picks the view shows, else the
//! focused row), when the row menu opens or Activate is pressed, and never
//! for every row. It holds the catalogue, the open menu, the parameter
//! form and the Confirming state, and emits `ActionInvoked` for the action
//! run, or `FacetOpened` for an Open action with a route. The Action Marks
//! the Table Source sets on rows it holds by Key, so they survive sorting,
//! filtering and Resync.

use std::collections::{BTreeMap, HashMap};

use crate::effect::Effect;
use crate::gesture::Gesture;
use crate::grid::Grid;
use crate::types::{Axis, Key};

/// What a Row Action does: a verb or a host's own action run on the row, or
/// one of the row's ways of being opened (a Facet).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionKind {
    Invoke,
    Open,
}

/// Which rows a Row Action takes: one row, each row on its own, or the rows
/// as one set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Picks {
    #[default]
    One,
    Each,
    Set,
}

/// Where a Row Action comes from, which places it in the row menu: the
/// Table Source's catalogue, or the host action provider's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActionOrigin {
    Source,
    Host,
}

impl ActionOrigin {
    pub const ALL: [ActionOrigin; 2] = [ActionOrigin::Source, ActionOrigin::Host];

    fn index(self) -> usize {
        match self {
            ActionOrigin::Source => 0,
            ActionOrigin::Host => 1,
        }
    }
}

/// One action of a catalogue. `id` names it in `ActionInvoked`, and is
/// unique across the Table Source's and the host's catalogues: where two
/// give one id, the first in a catalogue stands, and the Table Source's
/// over the host's. `key` runs it while the row menu is open (where two
/// share a key, the first in menu order has it, greyed or not); `default`
/// makes it what Activate runs; `broken` says why it can't run on any row,
/// and greys it wherever a row takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RowAction {
    pub id: String,
    pub kind: ActionKind,
    pub label: String,
    pub help: Option<String>,
    pub key: Option<char>,
    pub picks: Picks,
    /// What to ask before it runs, filled from each target's cells.
    pub confirm: Option<String>,
    pub destructive: bool,
    pub default: bool,
    pub broken: Option<String>,
    /// What its form asks for before it runs.
    pub params: Vec<ActionParam>,
}

impl RowAction {
    /// An action run on the row, labelled `label`.
    pub fn invoke(id: impl Into<String>, label: impl Into<String>) -> Self {
        RowAction::new(id.into(), ActionKind::Invoke, label.into())
    }

    /// A way to open the row, labelled `label`.
    pub fn open(id: impl Into<String>, label: impl Into<String>) -> Self {
        RowAction::new(id.into(), ActionKind::Open, label.into())
    }

    fn new(id: String, kind: ActionKind, label: String) -> Self {
        RowAction {
            id,
            kind,
            label,
            help: None,
            key: None,
            picks: Picks::One,
            confirm: None,
            destructive: false,
            default: false,
            broken: None,
            params: Vec::new(),
        }
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn key(mut self, key: char) -> Self {
        self.key = Some(key);
        self
    }

    pub fn picks(mut self, picks: Picks) -> Self {
        self.picks = picks;
        self
    }

    pub fn confirm(mut self, template: impl Into<String>) -> Self {
        self.confirm = Some(template.into());
        self
    }

    pub fn destructive(mut self, destructive: bool) -> Self {
        self.destructive = destructive;
        self
    }

    /// Makes it the action Activate runs on a row where it is available.
    pub fn default_action(mut self, default: bool) -> Self {
        self.default = default;
        self
    }

    pub fn broken(mut self, reason: impl Into<String>) -> Self {
        self.broken = Some(reason.into());
        self
    }

    /// Adds `param` to its form, after those before. Names are unique:
    /// `ActionInvoked` gives each value by its name.
    pub fn param(mut self, param: ActionParam) -> Self {
        self.params.push(param);
        self
    }
}

/// What a parameter takes: any text (spaces count as text), a number
/// (surrounding spaces ignored), exactly `true` or `false`, exactly one of
/// `options`, or a subject of address kind `kind`: any text, an address or
/// a name the server resolves, which a host may offer to fill with the
/// Subject Picker over table `view` (else the kind's root table) narrowed
/// by the `where` clause `where_`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParamType {
    Text,
    Number,
    Boolean,
    Enum(Vec<String>),
    Subject {
        kind: String,
        view: Option<String>,
        where_: Option<String>,
    },
}

/// A parameter a Row Action's form asks for, named `name` in
/// `ActionInvoked`, with its field's text filled from `default` when the
/// form opens.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActionParam {
    pub name: String,
    pub label: String,
    pub ty: ParamType,
    pub required: bool,
    pub default: Option<String>,
}

impl ActionParam {
    pub fn new(name: impl Into<String>, label: impl Into<String>, ty: ParamType) -> Self {
        ActionParam {
            name: name.into(),
            label: label.into(),
            ty,
            required: false,
            default: None,
        }
    }

    pub fn required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    pub fn default_text(mut self, text: impl Into<String>) -> Self {
        self.default = Some(text.into());
        self
    }

    /// The value `text` gives it: none when empty and not required, else
    /// the reason it is not one (only its type is checked).
    fn check(&self, text: &str) -> Result<Option<ParamValue>, &'static str> {
        if text.is_empty() {
            return match self.required {
                true => Err("required"),
                false => Ok(None),
            };
        }
        match &self.ty {
            ParamType::Text | ParamType::Subject { .. } => Ok(ParamValue::Text(text.into())),
            ParamType::Number => (text.trim().parse::<f64>().ok())
                .filter(|n| n.is_finite())
                .map(ParamValue::Number)
                .ok_or("not a number"),
            ParamType::Boolean => match text {
                "true" => Ok(ParamValue::Boolean(true)),
                "false" => Ok(ParamValue::Boolean(false)),
                _ => Err("not true or false"),
            },
            ParamType::Enum(options) => match options.iter().any(|o| o == text) {
                true => Ok(ParamValue::Text(text.into())),
                false => Err("not an option"),
            },
        }
        .map(Some)
    }
}

/// Whether `clause` names the variable `row.subject`, standing alone and
/// not as part of a longer name. The clause is not parsed beyond that, so a
/// quoted `'row.subject'` counts too, which only withholds a picker.
fn uses_row_subject(clause: &str) -> bool {
    let name = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    clause.match_indices(ROW_SUBJECT).any(|(at, _)| {
        let before = clause[..at].chars().next_back();
        let after = clause[at + ROW_SUBJECT.len()..].chars().next();
        !before.is_some_and(name) && !after.is_some_and(name)
    })
}

/// A request for the host to run the Subject Picker for parameter `param`
/// of Row Action `action`, as [`Effect::PickSubject`] carries it: rows of
/// address kind `kind` from table `view` (else the kind's root table),
/// narrowed by the `where` clause `where_` with `row.subject` bound to
/// `subject`, the invoking row's address when the form has one target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickSubject {
    pub action: String,
    pub param: String,
    pub kind: String,
    pub view: Option<String>,
    pub where_: Option<String>,
    pub subject: Option<String>,
}

impl PickSubject {
    /// Whether `where_` names [`ROW_SUBJECT`], so it can't be read without
    /// `subject`.
    pub fn needs_subject(&self) -> bool {
        self.where_.as_deref().is_some_and(uses_row_subject)
    }
}

/// A parameter's value as `ActionInvoked` carries it; an enum's option is
/// its text.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    Text(String),
    Number(f64),
    Boolean(bool),
}

/// Whether a row can take a Row Action now: it can, it can't because
/// `condition` fails for it, or the action is broken for `reason`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Availability {
    Available,
    Inapplicable { condition: String },
    Broken { reason: String },
}

impl Availability {
    pub fn is_available(&self) -> bool {
        matches!(self, Availability::Available)
    }
}

/// What a `one` action says while two or more rows are its targets.
const ONE_ROW: &str = "acts on one row";
/// The variable a `where` clause names the invoking row's subject by.
pub const ROW_SUBJECT: &str = "row.subject";
/// How many targets' lines a confirm prompt shows.
const CONFIRM_LINES: usize = 5;

/// One line of the row menu: an action a target takes, where it came from,
/// whether it can run now, and on how many of the targets it would.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMenuEntry<'a> {
    pub action: &'a RowAction,
    pub origin: ActionOrigin,
    pub availability: Availability,
    /// How many of the targets it is available for.
    pub applies: usize,
    pub targets: usize,
}

impl RowMenuEntry<'_> {
    /// The entry's text: its label, with the split when there are several
    /// targets ("Abandon 3 of 5 (2 don't apply)"), or with the condition,
    /// or "broken: " and the reason, when it is greyed.
    pub fn text(&self) -> String {
        let label = &self.action.label;
        let (applies, targets) = (self.applies, self.targets);
        match &self.availability {
            Availability::Available if targets < 2 => label.clone(),
            Availability::Available if applies == targets => format!("{label} {targets}"),
            Availability::Available => {
                let left = targets - applies;
                let verb = if left == 1 { "doesn't" } else { "don't" };
                format!("{label} {applies} of {targets} ({left} {verb} apply)")
            }
            Availability::Inapplicable { condition } => format!("{label} ({condition})"),
            Availability::Broken { reason } => format!("{label} (broken: {reason})"),
        }
    }
}

/// What a Facet opens: a subject's address, or the row a `facet-of` key
/// refers to, by its table (`None` for this one) and each referred field
/// with the value the key holds for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FacetSubject {
    Address(String),
    Related {
        resource: Option<String>,
        fields: Vec<(String, String)>,
    },
}

/// What the host runs to open a Facet: its recipe with the recipe's fields
/// by name, or a command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FacetOpening {
    Endpoint {
        recipe: String,
        fields: BTreeMap<String, String>,
    },
    Command(Vec<String>),
}

/// The route an Open action takes on a row: the subject it opens (`None`
/// when the row names none), the presentation, and the opening.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FacetRoute {
    pub subject: Option<FacetSubject>,
    pub presentation: Option<String>,
    pub opening: FacetOpening,
}

/// The open row menu, as a Snapshot gives it: the row it is on, its
/// entries in menu order (the Open actions, then the Table Source's, then
/// the host's), and the entry the cursor is on. `answered` is false while
/// availability is still due, and the entries are empty until it comes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMenu<'a> {
    pub row: Key,
    pub entries: Vec<RowMenuEntry<'a>>,
    pub cursor: usize,
    pub answered: bool,
}

/// A row's state while a Row Action acts on it, which the Table Source sets
/// with [`Grid::set_action_mark`] and clears. Adapters draw `Pending` only
/// once it has held a moment (about 150 ms), so a fast answer never
/// flickers, with `progress` when given; `Failed` draws with its reason
/// until the source clears it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ActionMark {
    Pending { progress: Option<String> },
    Failed { reason: String },
}

/// The parameter form, as a Snapshot gives it: the action asking, each
/// parameter's field text in the order the action gives them, and the
/// field the cursor is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowForm<'a> {
    pub action: &'a RowAction,
    pub fields: &'a [String],
    pub field: usize,
    subject: Option<&'a str>,
}

impl RowForm<'_> {
    /// Whether field `index` offers the Subject Picker: its parameter is a
    /// subject whose `where` clause names no `row.subject`, or names it and
    /// the form has one target with a subject.
    pub fn offers_picker(&self, index: usize) -> bool {
        match self.action.params.get(index).map(|p| &p.ty) {
            Some(ParamType::Subject { where_, .. }) => {
                self.subject.is_some() || !where_.as_deref().is_some_and(uses_row_subject)
            }
            _ => false,
        }
    }

    /// Why field `index` holds no value for its parameter, if it doesn't:
    /// "required", "not a number", "not true or false" or "not an option".
    pub fn problem(&self, index: usize) -> Option<&'static str> {
        let (param, text) = (self.action.params.get(index)?, self.fields.get(index)?);
        param.check(text).err()
    }
}

/// The Confirming state, as a Snapshot gives it: the action asking, and the
/// targets it would run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowConfirm<'a> {
    pub action: &'a RowAction,
    pub targets: &'a [Key],
    /// What each target listed asks in place of the template, in their
    /// order ([`Grid::row_questions_answered`]).
    pub questions: &'a [Option<String>],
}

impl RowConfirm<'_> {
    /// The prompt's lines: each target's line is the question its Table
    /// Source gave for it, else the action's confirm template with each
    /// `{column}` filled by `cell`, the target's text in the column named so
    /// (a name it gives none for stays as written).
    /// With several targets the count comes first, then the first five
    /// lines and "…and N more".
    pub fn lines(&self, mut cell: impl FnMut(Key, &str) -> Option<String>) -> Vec<String> {
        let template = self.action.confirm.as_deref().unwrap_or_default();
        let n = self.targets.len();
        let mut lines = Vec::new();
        if n > 1 {
            lines.push(format!("{n} rows"));
        }
        for (i, &row) in self.targets.iter().take(CONFIRM_LINES).enumerate() {
            lines.push(match self.questions.get(i) {
                Some(Some(question)) => question.clone(),
                _ => fill(template, |name| cell(row, name)),
            });
        }
        if n > CONFIRM_LINES {
            lines.push(format!("…and {} more", n - CONFIRM_LINES));
        }
        lines
    }
}

/// `template` with each `{name}` that `cell` gives text for filled with it.
fn fill(template: &str, mut cell: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let name = after.find('}').map(|close| &after[..close]);
        match name.filter(|n| !n.contains('{')).map(|n| (n, cell(n))) {
            Some((name, text)) => {
                match text {
                    Some(text) => out.push_str(&text),
                    None => out.push_str(&rest[open..open + name.len() + 2]),
                }
                rest = &after[name.len() + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// One origin's availability for one row, once answered.
type Answer = Option<Vec<(String, Availability)>>;

/// The targets whose availability was asked for, each origin's answer for
/// each so far, the routes of each one's Open actions, and the questions its
/// actions ask, by action id.
#[derive(Clone, Debug)]
struct Asked {
    /// The row the menu is on or Activate was pressed on; none for a
    /// confirmed action's second look.
    row: Option<Key>,
    targets: Vec<Key>,
    answers: Vec<[Answer; 2]>,
    routes: Vec<Vec<(String, FacetRoute)>>,
    subjects: Vec<Option<String>>,
    questions: Vec<Vec<(String, String)>>,
}

impl Asked {
    fn new(row: Option<Key>, targets: Vec<Key>) -> Self {
        let answers = vec![Default::default(); targets.len()];
        let routes = vec![Vec::new(); targets.len()];
        let subjects = vec![None; targets.len()];
        let questions = vec![Vec::new(); targets.len()];
        Asked {
            row,
            targets,
            answers,
            routes,
            subjects,
            questions,
        }
    }

    /// What action `id` of `origin` asks on each of `targets` the prompt
    /// lists, where the Table Source gave a question for it.
    fn questions(&self, origin: ActionOrigin, id: &str, targets: &[Key]) -> Vec<Option<String>> {
        if origin != ActionOrigin::Source {
            return Vec::new();
        }
        (targets.iter().take(CONFIRM_LINES))
            .map(|row| {
                let t = self.targets.iter().position(|k| k == row)?;
                let (_, question) = self.questions[t].iter().find(|(i, _)| i == id)?;
                Some(question.clone())
            })
            .collect()
    }

    /// What `origin` answered for action `id` on each target.
    fn takes<'a>(
        &'a self,
        origin: ActionOrigin,
        id: &'a str,
    ) -> impl Iterator<Item = Option<&'a Availability>> + 'a {
        self.answers.iter().map(move |a| {
            let answer = a[origin.index()].as_ref()?;
            answer.iter().find(|(i, _)| i == id).map(|(_, a)| a)
        })
    }
}

/// An action waiting on the user's yes or no, then, once `confirmed`, on
/// its targets' availability again.
#[derive(Clone, Debug)]
struct Confirming {
    origin: ActionOrigin,
    id: String,
    targets: Vec<Key>,
    values: Vec<(String, ParamValue)>,
    questions: Vec<Option<String>>,
    confirmed: bool,
}

/// An action whose form is open: its targets, each parameter's field, the
/// address of its one target's subject, what it asks next, and the field a
/// pick is pending for.
#[derive(Clone, Debug)]
struct Filling {
    origin: ActionOrigin,
    id: String,
    targets: Vec<Key>,
    fields: Vec<String>,
    field: usize,
    subject: Option<String>,
    questions: Vec<Option<String>>,
    picking: Option<usize>,
}

/// The Grid's Row Action state.
#[derive(Clone, Debug, Default)]
pub(crate) struct ActionState {
    /// Each origin's catalogue, in the order given.
    catalogue: [Vec<RowAction>; 2],
    /// The targets asked about, held while the menu is open on them, an
    /// Activate waits on them or a confirmed action looks again.
    asked: Option<Asked>,
    /// The open row menu's cursor; the menu is on the asked row.
    menu: Option<usize>,
    /// The column of an Activate waiting on the asked row's availability.
    activating: Option<Key>,
    /// The Action Marks the Table Source has set, by row Key.
    marks: HashMap<Key, ActionMark>,
    form: Option<Filling>,
    confirming: Option<Confirming>,
}

impl ActionState {
    pub(crate) fn any(&self) -> bool {
        self.catalogue.iter().any(|c| !c.is_empty())
    }

    /// Whether every origin with a catalogue has answered for every target.
    fn ready(&self) -> bool {
        self.asked.as_ref().is_some_and(|asked| {
            ActionOrigin::ALL.iter().all(|o| {
                self.catalogue[o.index()].is_empty()
                    || asked.answers.iter().all(|a| a[o.index()].is_some())
            })
        })
    }

    /// The standing action `id` of `origin`.
    fn find(&self, origin: ActionOrigin, id: &str) -> Option<&RowAction> {
        self.catalogue[origin.index()].iter().find(|a| a.id == id)
    }

    /// The menu's entries over the asked targets in menu order, once every
    /// origin has answered: each action some target takes, available if it
    /// is for any target, though a `one` action is greyed while there are
    /// several.
    fn entries(&self) -> Vec<RowMenuEntry<'_>> {
        let Some(asked) = self.asked.as_ref().filter(|_| self.ready()) else {
            return Vec::new();
        };
        let targets = asked.targets.len();
        let mut entries = Vec::new();
        let groups = [
            (ActionKind::Open, ActionOrigin::Source),
            (ActionKind::Open, ActionOrigin::Host),
            (ActionKind::Invoke, ActionOrigin::Source),
            (ActionKind::Invoke, ActionOrigin::Host),
        ];
        for (kind, origin) in groups {
            for (i, action) in self.catalogue[origin.index()].iter().enumerate() {
                if action.kind != kind || !self.stands(origin, i) {
                    continue;
                }
                let mut taken = asked.takes(origin, &action.id).flatten().peekable();
                let Some(&first) = taken.peek() else {
                    continue;
                };
                let applies = taken.filter(|a| a.is_available()).count();
                let availability = match &action.broken {
                    Some(reason) => Availability::Broken {
                        reason: reason.clone(),
                    },
                    None if action.picks == Picks::One && targets > 1 => {
                        Availability::Inapplicable {
                            condition: ONE_ROW.into(),
                        }
                    }
                    None if applies > 0 => Availability::Available,
                    None => first.clone(),
                };
                entries.push(RowMenuEntry {
                    action,
                    origin,
                    availability,
                    applies,
                    targets,
                });
            }
        }
        entries
    }

    /// The asked targets action `id` of `origin` is available for.
    fn applying(&self, origin: ActionOrigin, id: &str) -> Vec<Key> {
        let Some(asked) = &self.asked else {
            return Vec::new();
        };
        (asked.targets.iter().zip(asked.takes(origin, id)))
            .filter(|(_, a)| a.is_some_and(Availability::is_available))
            .map(|(&k, _)| k)
            .collect()
    }

    /// Whether the action at `index` of `origin`'s catalogue is the one its
    /// id names: the first with it, and the Table Source's over the host's.
    fn stands(&self, origin: ActionOrigin, index: usize) -> bool {
        let catalogue = &self.catalogue[origin.index()];
        let id = &catalogue[index].id;
        let first = catalogue.iter().position(|a| a.id == *id) == Some(index);
        first
            && (origin == ActionOrigin::Source
                || !self.catalogue[ActionOrigin::Source.index()]
                    .iter()
                    .any(|a| a.id == *id))
    }

    fn prompting(&self) -> Option<&Confirming> {
        self.confirming.as_ref().filter(|c| !c.confirmed)
    }

    /// Lets the asked targets go once neither the menu, an Activate nor a
    /// confirmed action wants them.
    fn release(&mut self) {
        let looking = self.confirming.as_ref().is_some_and(|c| c.confirmed);
        if self.menu.is_none() && self.activating.is_none() && !looking {
            self.asked = None;
        }
    }
}

impl Grid {
    /// Declares `origin`'s catalogue of Row Actions, replacing what it
    /// declared before; an empty one withdraws it. An origin that declares
    /// one must answer each [`Effect::RowActionsRequested`] with
    /// [`Grid::row_actions_answered`] (empty when it has nothing for the
    /// row), or Activate waits on it. While neither the Table Source nor the
    /// host declares any, Activate emits `Activated` at once and the row
    /// menu does not open. A catalogue that changes closes the form and the
    /// Confirming prompt and drops an action waiting on availability; an
    /// open row menu asks for its targets' availability again and shows the
    /// new catalogue once answered, or closes when no catalogue is left.
    pub fn set_row_actions(&mut self, origin: ActionOrigin, actions: Vec<RowAction>) {
        if self.actions.catalogue[origin.index()] == actions {
            return;
        }
        self.actions.catalogue[origin.index()] = actions;
        self.actions.activating = None;
        self.actions.form = None;
        self.actions.confirming = None;
        let asked = self.actions.asked.take();
        match asked.filter(|a| self.actions.menu.is_some() && a.row.is_some() && self.actions.any())
        {
            Some(asked) => {
                self.actions.asked = Some(Asked::new(asked.row, asked.targets.clone()));
                self.actions.menu = Some(0);
                self.pending_damage.selection = true;
                self.push(Effect::RowActionsRequested {
                    rows: asked.targets,
                });
            }
            None => {
                if self.actions.menu.take().is_some() {
                    self.pending_damage.selection = true;
                }
            }
        }
    }

    /// Reports that a Row Action's run named `subject` to open: emits
    /// `Opened` for the host.
    pub fn opened(&mut self, subject: impl Into<String>) {
        self.push(Effect::Opened {
            subject: subject.into(),
        });
    }

    /// Reports what Row Action `action`'s run `invocation` gave for
    /// `subject`: emits `ActionResult` with `result` as it came (JSON).
    pub fn action_result(
        &mut self,
        action: impl Into<String>,
        invocation: impl Into<String>,
        subject: impl Into<String>,
        result: impl Into<String>,
    ) {
        self.push(Effect::ActionResult {
            action: action.into(),
            invocation: invocation.into(),
            subject: subject.into(),
            result: result.into(),
        });
    }

    /// Puts an answered menu's cursor on its first available entry.
    fn place_cursor(&mut self) {
        if self.actions.menu.is_none() || !self.actions.ready() {
            return;
        }
        let entries = self.actions.entries();
        let cursor = (entries.iter())
            .position(|e| e.availability.is_available())
            .unwrap_or(0);
        self.actions.menu = Some(cursor);
    }

    /// Answers a `RowActionsRequested` for `row` with `origin`'s part: each
    /// action of its catalogue the row takes, with its availability. The
    /// menu shows, or Activate or a confirmed action goes on, once every
    /// origin with a catalogue has answered for every row asked about, so
    /// every origin that declares one must answer, an empty answer when it
    /// has nothing: until then Activate waits (Cancel, or focus leaving the
    /// row, drops it). Answers are matched by row alone; one for a row not
    /// asked about is ignored, and so is an id the origin's catalogue
    /// lacks. Asked about the same rows again, the Grid keeps the answers
    /// it has until each origin answers anew, its new answer replacing its
    /// old one.
    pub fn row_actions_answered(
        &mut self,
        origin: ActionOrigin,
        row: Key,
        actions: Vec<(String, Availability)>,
    ) {
        // An origin with no catalogue has nothing to say.
        if self.actions.catalogue[origin.index()].is_empty() {
            return;
        }
        // Focus may have left the asked row since the last Snapshot.
        self.follow_row_menu();
        let Some(asked) = self.actions.asked.as_mut() else {
            return;
        };
        let Some(t) = asked.targets.iter().position(|&k| k == row) else {
            return;
        };
        asked.answers[t][origin.index()] = Some(actions);
        let activated = asked.row;
        if self.actions.menu.is_some() {
            self.place_cursor();
            self.pending_damage.selection = true;
        }
        if !self.actions.ready() {
            return;
        }
        if let (Some(col), Some(row)) = (self.actions.activating, activated) {
            self.activate_with(row, col);
            self.actions.activating = None;
            self.actions.release();
        } else if self
            .actions
            .confirming
            .as_ref()
            .is_some_and(|c| c.confirmed)
        {
            self.run_confirmed();
        }
    }

    /// Gives the address of `row`'s subject, ahead of its availability
    /// through [`Grid::row_actions_answered`]: a form opened on that row
    /// alone carries it in [`Effect::PickSubject`] as the invoking row's
    /// subject. Ignored for a row not asked about; a new answer replaces
    /// the last.
    pub fn row_subject_answered(&mut self, row: Key, subject: impl Into<String>) {
        self.follow_row_menu();
        if let Some(asked) = self.actions.asked.as_mut()
            && let Some(t) = asked.targets.iter().position(|&k| k == row)
        {
            asked.subjects[t] = Some(subject.into());
        }
    }

    /// Gives the routes of `row`'s Open actions, by action id, ahead of
    /// their availability through [`Grid::row_actions_answered`]: choosing
    /// one on that row alone emits `FacetOpened` with its route in place of
    /// `ActionInvoked`. Ignored for a row not asked about; a new answer
    /// replaces the last.
    pub fn facet_routes_answered(&mut self, row: Key, routes: Vec<(String, FacetRoute)>) {
        self.follow_row_menu();
        if let Some(asked) = self.actions.asked.as_mut()
            && let Some(t) = asked.targets.iter().position(|&k| k == row)
        {
            asked.routes[t] = routes;
        }
    }

    /// Gives what the Table Source's actions ask on `row` before they run,
    /// by action id, ahead of their availability through
    /// [`Grid::row_actions_answered`]: the Confirming prompt shows it in
    /// place of the action's confirm template, whose `{column}`s the row may
    /// lack or hold for something else. An action with no template asks
    /// nothing all the same. Ignored for a row not asked about; a new answer
    /// replaces the last.
    pub fn row_questions_answered(&mut self, row: Key, questions: Vec<(String, String)>) {
        self.follow_row_menu();
        if let Some(asked) = self.actions.asked.as_mut()
            && let Some(t) = asked.targets.iter().position(|&k| k == row)
        {
            asked.questions[t] = questions;
        }
    }

    /// What running the action `id` on `rows` with `values` emits:
    /// `FacetOpened` if it runs on one row that gave a route for it, else
    /// `ActionInvoked`.
    fn run_effect(&self, id: String, rows: Vec<Key>, values: Vec<(String, ParamValue)>) -> Effect {
        let route = match (self.actions.asked.as_ref(), rows.as_slice()) {
            (Some(asked), [row]) => (asked.targets.iter().position(|k| k == row))
                .and_then(|t| asked.routes[t].iter().find(|(r, _)| *r == id)),
            _ => None,
        };
        match route {
            Some((_, route)) => Effect::FacetOpened {
                subject: route.subject.clone(),
                presentation: route.presentation.clone(),
                opening: route.opening.clone(),
            },
            None => Effect::ActionInvoked {
                action: id,
                rows,
                values,
            },
        }
    }

    /// The targets the row menu acts on: the picks the view shows, else the
    /// focused row. A pick a `Refiltered` may have left is not shown until
    /// it is located.
    fn targets(&self) -> Vec<Key> {
        let picks: Vec<Key> = (self.selection.picks[Axis::Rows.index()].iter())
            .copied()
            .filter(|&k| !self.refiltering.unsure(Axis::Rows, k))
            .collect();
        match picks.is_empty() {
            true => self.focused_row().into_iter().collect(),
            false => picks,
        }
    }

    /// Asks for `targets`' availability for the menu or an Activate on
    /// `row`, keeping the answers already given if they are the targets
    /// asked about; anything else waiting is dropped.
    fn ask(&mut self, row: Key, targets: Vec<Key>) {
        let same = (self.actions.asked.as_ref())
            .is_some_and(|a| a.row == Some(row) && a.targets == targets);
        if !same {
            self.close_row_menu();
            self.actions.activating = None;
            self.actions.confirming = None;
            self.actions.asked = Some(Asked::new(Some(row), targets.clone()));
        }
        self.push(Effect::RowActionsRequested { rows: targets });
    }

    /// Opens the row menu on the focused row and asks for its targets'
    /// availability: nothing happens without a catalogue or a focused row,
    /// or while an edit is open.
    pub(crate) fn open_row_menu(&mut self) {
        if self.refuses_row_menu() {
            return;
        }
        let Some(row) = self.focused_row() else {
            return;
        };
        let targets = self.targets();
        self.ask(row, targets);
        self.actions.menu = Some(0);
        self.pending_damage.selection = true;
    }

    pub(crate) fn refuses_row_menu(&self) -> bool {
        !self.actions.any()
            || self.focused_row().is_none()
            || matches!(self.gesture, Gesture::Editing { .. })
    }

    fn focused_row(&self) -> Option<Key> {
        self.focus.and_then(|f| f[0].key)
    }

    /// Closes the row menu, the form or the Confirming prompt, running
    /// nothing.
    pub fn close_row_menu(&mut self) {
        if self.actions.prompting().is_some() {
            self.actions.confirming = None;
            self.pending_damage.selection = true;
        }
        if self.actions.form.take().is_some() {
            self.pending_damage.selection = true;
        }
        self.close_menu();
    }

    fn close_menu(&mut self) {
        if self.actions.menu.take().is_some() {
            self.actions.release();
            self.pending_damage.selection = true;
        }
    }

    pub(crate) fn row_menu_open(&self) -> bool {
        self.actions.menu.is_some()
            || self.actions.form.is_some()
            || self.actions.prompting().is_some()
    }

    /// Runs the open row menu's entry at `index` (a click on it) on the
    /// targets it is available for: nothing if it is greyed or there is
    /// none.
    pub fn choose_row_action(&mut self, index: usize) {
        if self.actions.menu.is_none() {
            return;
        }
        let entries = self.actions.entries();
        let Some(entry) = entries.get(index).filter(|e| e.availability.is_available()) else {
            return;
        };
        let (origin, id) = (entry.origin, entry.action.id.clone());
        let targets = self.actions.applying(origin, &id);
        // Run while the routes asked for are held, then close only the menu.
        self.run(origin, id, targets);
        self.close_menu();
    }

    /// Runs action `id` of `origin` on `targets`: opens its form first if
    /// it has parameters, with each field's default filled, else its
    /// Confirming prompt if it has a confirm template.
    fn run(&mut self, origin: ActionOrigin, id: String, targets: Vec<Key>) {
        // An action no catalogue holds any more runs nothing.
        let Some(action) = self.actions.find(origin, &id) else {
            return;
        };
        self.pending_damage.selection = true;
        let questions = (self.actions.asked.as_ref())
            .map(|asked| asked.questions(origin, &id, &targets))
            .unwrap_or_default();
        if !action.params.is_empty() {
            let fields = (action.params.iter())
                .map(|p| p.default.clone().unwrap_or_default())
                .collect();
            let subject = match (self.actions.asked.as_ref(), targets.as_slice()) {
                (Some(asked), [row]) => (asked.targets.iter().position(|k| k == row))
                    .and_then(|t| asked.subjects[t].clone()),
                _ => None,
            };
            self.actions.form = Some(Filling {
                origin,
                id,
                targets,
                fields,
                field: 0,
                subject,
                questions,
                picking: None,
            });
        } else if action.confirm.is_some() {
            self.actions.confirming = Some(Confirming {
                origin,
                id,
                targets,
                values: Vec::new(),
                questions,
                confirmed: false,
            });
        } else {
            let effect = self.run_effect(id, targets, Vec::new());
            self.push(effect);
        }
    }

    /// Sets the text of the open form's field `index`. Adapters hold the
    /// text being typed, as with a cell edit, and give it here. While a
    /// pick is pending only its field takes text, which ends the pick.
    pub fn fill_param(&mut self, index: usize, text: impl Into<String>) {
        let Some(form) = self.actions.form.as_mut() else {
            return;
        };
        if form.picking.is_some_and(|p| p != index) {
            return;
        }
        if let Some(field) = form.fields.get_mut(index) {
            *field = text.into();
            form.picking = None;
            self.pending_damage.selection = true;
        }
    }

    /// Asks the host to run the Subject Picker for the open form's field
    /// `index` (Alt+Down on it, or its Pick button): if its parameter is a
    /// subject that offers one ([`RowForm::offers_picker`]), moves the
    /// form's cursor there, emits [`Effect::PickSubject`] and holds the
    /// pick pending, the form taking no other input, until the host ends
    /// it with [`Grid::fill_param`] or [`Grid::pick_cancelled`]. Nothing
    /// happens otherwise, or while a pick is pending.
    pub fn pick_subject(&mut self, index: usize) {
        if self
            .actions
            .form
            .as_ref()
            .is_none_or(|f| f.picking.is_some())
        {
            return;
        }
        let Some(form) = self.row_form().filter(|f| f.offers_picker(index)) else {
            return;
        };
        let action = form.action;
        let param = &action.params[index];
        let ParamType::Subject { kind, view, where_ } = &param.ty else {
            return;
        };
        let pick = PickSubject {
            action: action.id.clone(),
            param: param.name.clone(),
            kind: kind.clone(),
            view: view.clone(),
            where_: where_.clone(),
            subject: form.subject.map(str::to_owned),
        };
        if let Some(form) = self.actions.form.as_mut() {
            form.field = index;
            form.picking = Some(index);
        }
        self.pending_damage.selection = true;
        self.push(Effect::PickSubject(pick));
    }

    /// Ends a pending pick with its field unchanged: the user closed the
    /// Subject Picker without picking.
    pub fn pick_cancelled(&mut self) {
        if let Some(form) = self.actions.form.as_mut() {
            form.picking = None;
        }
    }

    /// Submits the open form once every field holds a value of its
    /// parameter's type (or is empty and not required): the action goes on
    /// to its Confirming prompt, else runs, as a confirmed action does, on
    /// its targets still available and still picks the view shows, with
    /// the values, the same for every target. Nothing happens otherwise.
    pub fn submit_params(&mut self) {
        let Some(form) = self.actions.form.as_ref().filter(|f| f.picking.is_none()) else {
            return;
        };
        let Some(action) = self.actions.find(form.origin, &form.id) else {
            return;
        };
        let mut values = Vec::new();
        for (param, text) in action.params.iter().zip(&form.fields) {
            match param.check(text) {
                Ok(Some(value)) => values.push((param.name.clone(), value)),
                Ok(None) => {}
                Err(_) => return,
            }
        }
        let confirmed = action.confirm.is_none();
        let Some(form) = self.actions.form.take() else {
            return;
        };
        self.pending_damage.selection = true;
        self.actions.confirming = Some(Confirming {
            origin: form.origin,
            id: form.id,
            targets: form.targets,
            values,
            questions: form.questions,
            confirmed: false,
        });
        if confirmed {
            self.look_again();
        }
    }

    /// Answers the Confirming prompt: yes asks for its targets'
    /// availability again, and once every origin has answered runs the
    /// action on those still available that are still picks the view shows
    /// or the focused row (none left runs nothing); no closes it. Nothing
    /// happens without a prompt.
    pub fn confirm_row_action(&mut self, yes: bool) {
        if self.actions.prompting().is_none() {
            return;
        }
        self.pending_damage.selection = true;
        if !yes {
            self.actions.confirming = None;
            return;
        }
        self.look_again();
    }

    /// Confirms the Confirming action and asks for its targets'
    /// availability again, to run once every origin has answered.
    fn look_again(&mut self) {
        let Some(c) = self.actions.confirming.as_mut() else {
            return;
        };
        c.confirmed = true;
        let targets = c.targets.clone();
        self.actions.asked = Some(Asked::new(None, targets.clone()));
        self.push(Effect::RowActionsRequested { rows: targets });
    }

    /// Runs a confirmed action, its targets answered again.
    fn run_confirmed(&mut self) {
        let Some(c) = self.actions.confirming.take() else {
            return;
        };
        let still = self.actions.applying(c.origin, &c.id);
        let (shown, focused) = (self.targets(), self.focused_row());
        let rows: Vec<Key> = (c.targets.into_iter())
            .filter(|k| still.contains(k) && (shown.contains(k) || focused == Some(*k)))
            .collect();
        let effect = (!rows.is_empty()).then(|| self.run_effect(c.id, rows, c.values));
        self.actions.asked = None;
        if let Some(effect) = effect {
            self.push(effect);
        }
    }

    /// Takes an Action while the row menu, the form or the Confirming prompt
    /// is open, which holds it. In the menu the cursor moves along the rows,
    /// Activate runs the entry under it, text runs the entry whose key it
    /// is, and Cancel (or the menu key again) closes it. In the form a move
    /// along the rows moves between fields, Activate submits and Cancel
    /// closes it. In the prompt `y` confirms,
    /// `n` and Cancel cancel, and Activate cancels a destructive action and
    /// confirms any other. Scrolling passes through; anything else is
    /// ignored. Returns whether it took the Action.
    pub(crate) fn row_menu_action(&mut self, action: &crate::effect::Action) -> bool {
        use crate::effect::{Action, FocusStep};
        if matches!(
            action,
            Action::Scroll { .. } | Action::ScrollTo { .. } | Action::ScrollBy { .. }
        ) {
            return false;
        }
        if let Some(c) = self.actions.prompting() {
            let destructive = (self.actions.find(c.origin, &c.id)).is_some_and(|a| a.destructive);
            match action {
                Action::Cancel => self.confirm_row_action(false),
                Action::Activate => self.confirm_row_action(!destructive),
                Action::TypeText(text) if text == "y" => self.confirm_row_action(true),
                Action::TypeText(text) if text == "n" => self.confirm_row_action(false),
                _ => {}
            }
            return true;
        }
        if let Some(form) = self.actions.form.as_mut() {
            if form.picking.is_some() {
                return true;
            }
            match action {
                Action::Cancel => self.close_row_menu(),
                Action::Activate => self.submit_params(),
                &Action::MoveFocus {
                    axis: Axis::Rows,
                    by,
                    forward,
                    ..
                } => {
                    let last = form.fields.len().saturating_sub(1);
                    form.field = match (by, forward) {
                        (FocusStep::Item, true) => (form.field + 1).min(last),
                        (FocusStep::Item, false) => form.field.saturating_sub(1),
                        (_, true) => last,
                        (_, false) => 0,
                    };
                    self.pending_damage.selection = true;
                }
                _ => {}
            }
            return true;
        }
        let Some(cursor) = self.actions.menu else {
            return false;
        };
        let entries = self.actions.entries();
        match action {
            Action::Cancel | Action::OpenRowMenu => self.close_row_menu(),
            Action::Activate => self.choose_row_action(cursor),
            // The menu holds every key: text that is not one character runs
            // nothing and goes no further.
            Action::TypeText(text) => {
                let mut chars = text.chars();
                let (Some(c), None) = (chars.next(), chars.next()) else {
                    return true;
                };
                if let Some(index) = entries.iter().position(|e| e.action.key == Some(c)) {
                    self.choose_row_action(index);
                }
            }
            &Action::MoveFocus {
                axis: Axis::Rows,
                by,
                forward,
                ..
            } if !entries.is_empty() => {
                let last = entries.len() - 1;
                self.actions.menu = Some(match (by, forward) {
                    (FocusStep::Item, true) => (cursor + 1).min(last),
                    (FocusStep::Item, false) => cursor.saturating_sub(1),
                    (_, true) => last,
                    (_, false) => 0,
                });
                self.pending_damage.selection = true;
            }
            _ => {}
        }
        true
    }

    /// Activate on the row and column `row` and `col` (Enter, or a
    /// double-click): without a catalogue it emits `Activated` at once;
    /// with one it asks for the row's availability first. A repeat while
    /// one waits on the row takes the latest column and asks again, for an
    /// origin that missed the first.
    pub(crate) fn activate_row(&mut self, row: Key, col: Key) {
        if !self.actions.any() {
            return self.activate(row, col);
        }
        self.ask(row, vec![row]);
        self.actions.activating = Some(col);
    }

    /// Runs the asked row's default action if it is available, else its
    /// first available Open action, else emits `Activated` as without
    /// actions.
    fn activate_with(&mut self, row: Key, col: Key) {
        let entries = self.actions.entries();
        let available = |e: &&RowMenuEntry| e.availability.is_available();
        let chosen = (entries.iter().filter(available))
            .find(|e| e.action.default)
            .or_else(|| {
                (entries.iter().filter(available)).find(|e| e.action.kind == ActionKind::Open)
            })
            .map(|e| (e.origin, e.action.id.clone()));
        match chosen {
            Some((origin, id)) => self.run(origin, id, vec![row]),
            None => self.activate(row, col),
        }
    }

    /// Sets the Action Mark of the row with `row`, or clears it (`None`).
    /// The Grid keeps it by Key, through sorts, filters and Resyncs, until
    /// the Table Source clears it; it never clears one itself, so the source
    /// clears the marks of rows it removes for good.
    pub fn set_action_mark(&mut self, row: Key, mark: Option<ActionMark>) {
        let changed = match mark {
            Some(mark) => self.actions.marks.insert(row, mark.clone()) != Some(mark),
            None => self.actions.marks.remove(&row).is_some(),
        };
        // A mark changes how rows draw, not where: as with picks.
        self.pending_damage.selection |= changed;
    }

    /// What `row`'s last action left on it, without the cost of a Snapshot.
    pub fn action_mark(&self, row: Key) -> Option<&ActionMark> {
        self.actions.marks.get(&row)
    }

    /// Cancel with nothing else to end: on a focused row marked Failed, emits
    /// `ActionMarkDismissed` for the Table Source to clear it.
    pub(crate) fn dismiss_mark(&mut self) {
        if let Some(row) = self.focused_row()
            && matches!(self.action_mark(row), Some(ActionMark::Failed { .. }))
        {
            self.push(Effect::ActionMarkDismissed { row });
        }
    }

    /// The open row menu, for the Snapshot.
    pub(crate) fn row_menu(&self) -> Option<RowMenu<'_>> {
        let cursor = self.actions.menu?;
        let row = self.actions.asked.as_ref()?.row?;
        let entries = self.actions.entries();
        Some(RowMenu {
            row,
            answered: self.actions.ready(),
            cursor: cursor.min(entries.len().saturating_sub(1)),
            entries,
        })
    }

    /// The parameter form, for the Snapshot.
    pub(crate) fn row_form(&self) -> Option<RowForm<'_>> {
        let form = self.actions.form.as_ref()?;
        Some(RowForm {
            action: self.actions.find(form.origin, &form.id)?,
            fields: &form.fields,
            field: form.field,
            subject: form.subject.as_deref(),
        })
    }

    /// The Confirming prompt, for the Snapshot.
    pub(crate) fn row_confirm(&self) -> Option<RowConfirm<'_>> {
        let c = self.actions.prompting()?;
        Some(RowConfirm {
            action: self.actions.find(c.origin, &c.id)?,
            targets: &c.targets,
            questions: &c.questions,
        })
    }

    /// Closes the row menu, and drops a waiting Activate, once focus has
    /// left their row; closes the menu once its targets change.
    pub(crate) fn follow_row_menu(&mut self) {
        let Some(Asked {
            row: Some(row),
            targets,
            ..
        }) = &self.actions.asked
        else {
            return;
        };
        if self.focused_row() != Some(*row) {
            self.close_row_menu();
            self.actions.activating = None;
            self.actions.asked = None;
        } else if self.actions.menu.is_some() && self.targets() != *targets {
            self.close_row_menu();
        }
    }

    /// Drops an Activate still waiting on the row's availability (Cancel).
    pub(crate) fn cancel_activate(&mut self) {
        self.actions.activating = None;
        self.actions.release();
    }
}
