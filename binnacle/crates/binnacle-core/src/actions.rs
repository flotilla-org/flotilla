//! Row Actions: what a row's menu offers to do with the row. A Table Source
//! gives a catalogue per table and a host action provider adds its own; the
//! Grid asks for each action's availability only for the focused row, when
//! the row menu opens or Activate is pressed, and never for every row. It
//! holds the catalogue and the open menu, and emits `ActionInvoked` for the
//! action run. The Action Marks the Table Source sets on rows it holds by
//! Key, so they survive sorting, filtering and Resync.

use std::collections::HashMap;

use crate::effect::Effect;
use crate::gesture::Gesture;
use crate::grid::Grid;
use crate::types::Key;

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

/// One line of the row menu: an action the row takes, where it came from,
/// and whether it can run now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMenuEntry<'a> {
    pub action: &'a RowAction,
    pub origin: ActionOrigin,
    pub availability: Availability,
}

impl RowMenuEntry<'_> {
    /// The entry's text: its label, with the condition, or "broken: " and
    /// the reason, when it is greyed.
    pub fn text(&self) -> String {
        let label = &self.action.label;
        match &self.availability {
            Availability::Available => label.clone(),
            Availability::Inapplicable { condition } => format!("{label} ({condition})"),
            Availability::Broken { reason } => format!("{label} (broken: {reason})"),
        }
    }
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

/// Each origin's availability for one row, as it is answered.
#[derive(Clone, Debug, Default)]
struct Answers([Option<Vec<(String, Availability)>>; 2]);

/// The Grid's Row Action state.
#[derive(Clone, Debug, Default)]
pub(crate) struct ActionState {
    /// Each origin's catalogue, in the order given.
    catalogue: [Vec<RowAction>; 2],
    /// The row whose availability was asked for and each origin's answer
    /// so far, held while the menu is open on it or an Activate waits on it.
    asked: Option<(Key, Answers)>,
    /// The open row menu's cursor; the menu is on the asked row.
    menu: Option<usize>,
    /// The column of an Activate waiting on the asked row's availability.
    activating: Option<Key>,
    /// The Action Marks the Table Source has set, by row Key.
    marks: HashMap<Key, ActionMark>,
}

impl ActionState {
    pub(crate) fn any(&self) -> bool {
        self.catalogue.iter().any(|c| !c.is_empty())
    }

    /// Whether every origin with a catalogue has answered for the asked row.
    fn ready(&self) -> bool {
        self.asked.as_ref().is_some_and(|(_, answers)| {
            ActionOrigin::ALL
                .iter()
                .all(|o| self.catalogue[o.index()].is_empty() || answers.0[o.index()].is_some())
        })
    }

    /// The asked row's entries in menu order, once every origin has answered.
    fn entries(&self) -> Vec<RowMenuEntry<'_>> {
        let Some((_, answers)) = self.asked.as_ref().filter(|_| self.ready()) else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        let groups = [
            (ActionKind::Open, ActionOrigin::Source),
            (ActionKind::Open, ActionOrigin::Host),
            (ActionKind::Invoke, ActionOrigin::Source),
            (ActionKind::Invoke, ActionOrigin::Host),
        ];
        for (kind, origin) in groups {
            let Some(answer) = &answers.0[origin.index()] else {
                continue;
            };
            for (i, action) in self.catalogue[origin.index()].iter().enumerate() {
                if action.kind != kind || !self.stands(origin, i) {
                    continue;
                }
                let Some((_, availability)) = answer.iter().find(|(id, _)| *id == action.id) else {
                    continue;
                };
                let availability = match &action.broken {
                    Some(reason) => Availability::Broken {
                        reason: reason.clone(),
                    },
                    None => availability.clone(),
                };
                entries.push(RowMenuEntry {
                    action,
                    origin,
                    availability,
                });
            }
        }
        entries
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

    /// Lets the asked row go once neither the menu nor an Activate wants it.
    fn release(&mut self) {
        if self.menu.is_none() && self.activating.is_none() {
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
    /// menu does not open. A catalogue that changes closes the row menu and
    /// drops an Activate waiting on availability.
    pub fn set_row_actions(&mut self, origin: ActionOrigin, actions: Vec<RowAction>) {
        if self.actions.catalogue[origin.index()] == actions {
            return;
        }
        self.actions.catalogue[origin.index()] = actions;
        self.close_row_menu();
        self.actions.activating = None;
        self.actions.asked = None;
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
    /// menu shows, or Activate goes on, once every origin with a catalogue
    /// has answered, so every origin that declares one must answer, an
    /// empty answer when it has nothing: until then Activate waits (Cancel,
    /// or focus leaving the row, drops it). Answers are matched by row
    /// alone; one for a row not asked about is ignored, and so is an id
    /// the origin's catalogue lacks. Asked about the same row again, the
    /// Grid keeps the answers it has until each origin answers anew, its
    /// new answer replacing its old one.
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
        let Some((_, answers)) = self.actions.asked.as_mut().filter(|(r, _)| *r == row) else {
            return;
        };
        answers.0[origin.index()] = Some(actions);
        if self.actions.menu.is_some() {
            self.place_cursor();
            self.pending_damage.selection = true;
        }
        if let Some(col) = self.actions.activating
            && self.actions.ready()
        {
            self.activate_with(row, col);
            self.actions.activating = None;
            self.actions.release();
        }
    }

    /// Asks for `row`'s availability, keeping the answers already given if
    /// it is the row asked about; another row's menu or waiting Activate is
    /// dropped.
    fn ask(&mut self, row: Key) {
        if self.actions.asked.as_ref().is_none_or(|(r, _)| *r != row) {
            self.close_row_menu();
            self.actions.activating = None;
            self.actions.asked = Some((row, Answers::default()));
        }
        self.push(Effect::RowActionsRequested { rows: vec![row] });
    }

    /// Opens the row menu on the focused row and asks for its actions'
    /// availability: nothing happens without a catalogue or a focused row,
    /// or while an edit is open.
    pub(crate) fn open_row_menu(&mut self) {
        if self.refuses_row_menu() {
            return;
        }
        let Some(row) = self.focused_row() else {
            return;
        };
        self.ask(row);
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

    /// Closes the row menu, running nothing.
    pub fn close_row_menu(&mut self) {
        if self.actions.menu.take().is_some() {
            self.actions.release();
            self.pending_damage.selection = true;
        }
    }

    pub(crate) fn row_menu_open(&self) -> bool {
        self.actions.menu.is_some()
    }

    /// Runs the open row menu's entry at `index` (a click on it): nothing
    /// if it is greyed or there is none.
    pub fn choose_row_action(&mut self, index: usize) {
        let (Some(_), Some((row, _))) = (self.actions.menu, &self.actions.asked) else {
            return;
        };
        let row = *row;
        let entries = self.actions.entries();
        let Some(entry) = entries.get(index).filter(|e| e.availability.is_available()) else {
            return;
        };
        let id = entry.action.id.clone();
        self.close_row_menu();
        // TODO(#436): an Open action emits `FacetOpened` instead.
        self.push(Effect::ActionInvoked {
            action: id,
            rows: vec![row],
        });
    }

    /// Takes an Action while the row menu is open, which it holds: the
    /// cursor moves along the rows, Activate runs the entry under it, text
    /// runs the entry whose key it is, and Cancel (or the menu key again)
    /// closes it. Scrolling passes through; anything else is ignored.
    /// Returns whether it took the Action.
    pub(crate) fn row_menu_action(&mut self, action: &crate::effect::Action) -> bool {
        use crate::effect::{Action, FocusStep};
        let Some(cursor) = self.actions.menu else {
            return false;
        };
        let entries = self.actions.entries();
        match action {
            Action::Scroll { .. } | Action::ScrollTo { .. } | Action::ScrollBy { .. } => {
                return false;
            }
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
                axis: crate::types::Axis::Rows,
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
        self.ask(row);
        self.actions.activating = Some(col);
    }

    /// Runs the asked row's default action if it is available, else its
    /// first available Open action, else emits `Activated` as without
    /// actions. An Open action emits `ActionInvoked` as an Invoke one does,
    /// until the Facets slice (#436) gives Facets their own Effect.
    fn activate_with(&mut self, row: Key, col: Key) {
        let entries = self.actions.entries();
        let available = |e: &&RowMenuEntry| e.availability.is_available();
        let chosen = (entries.iter().filter(available))
            .find(|e| e.action.default)
            .or_else(|| {
                (entries.iter().filter(available)).find(|e| e.action.kind == ActionKind::Open)
            })
            .map(|e| e.action.id.clone());
        match chosen {
            Some(action) => self.push(Effect::ActionInvoked {
                action,
                rows: vec![row],
            }),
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

    pub(crate) fn action_mark(&self, row: Key) -> Option<&ActionMark> {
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
        let (row, _) = self.actions.asked.as_ref()?;
        let entries = self.actions.entries();
        Some(RowMenu {
            row: *row,
            answered: self.actions.ready(),
            cursor: cursor.min(entries.len().saturating_sub(1)),
            entries,
        })
    }

    /// Closes the row menu, and drops a waiting Activate, once focus has
    /// left their row.
    pub(crate) fn follow_row_menu(&mut self) {
        if let Some((row, _)) = self.actions.asked
            && self.focused_row() != Some(row)
        {
            self.close_row_menu();
            self.actions.activating = None;
            self.actions.asked = None;
        }
    }

    /// Drops an Activate still waiting on the row's availability (Cancel).
    pub(crate) fn cancel_activate(&mut self) {
        self.actions.activating = None;
        self.actions.release();
    }
}
