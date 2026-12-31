//! What can be done with any row of a table, and what was run on one, for its
//! row's menu (docs/design/sidebar-headers.md, "A row's menu"): whatever is
//! selected in the table stays so.
use binnacle_core::{Axis, Grid, Key, Located, ParamValue};
use binnacle_memory::PumpSource;

use crate::acts::{acting, applicable, idle, Act, Acting};
use crate::subjects::Subject;
use crate::{Kind, Line, Table};

struct Run {
    /// The window whose menu ran it.
    window: u64,
    row: Key,
    subject: Subject,
    drafts: Vec<String>,
}

/// The runs that have no answer yet, and those refused that nobody has read.
/// How each stands is its row's mark, which outlives the row.
#[derive(Default)]
pub(crate) struct RowRuns {
    runs: Vec<Run>,
    /// The refused ones in the order of their rows, in a buffer used again.
    placed: Vec<(u64, usize)>,
}

/// What came of a run, once its row has no more to say of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It was done: what was typed for it can go.
    Done { drafts: Vec<String> },
    /// It was refused, and its row has left.
    Refused { subject: Subject, why: String },
}

/// Why a row's last run was refused, under the row at `position`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal<'a> {
    pub position: u64,
    pub address: &'a str,
    pub why: &'a str,
}

impl Table {
    /// What a person can do now with the item at `address`, by its row and
    /// its server's verbs: nothing before those have come, or once it left.
    pub fn acts_on(&self, address: &str) -> Vec<Act> {
        let (Some(row), Kind::Described(d)) = (self.row_of(address), &self.kind) else { return Vec::new() };
        let (Some(kind), Some(fields)) = (d.source.row_subject_kind(row), d.source.row_fields(row)) else { return Vec::new() };
        d.feed.served.server.verbs.catalogue(|catalogue| applicable(catalogue, kind, &fields)).unwrap_or_default()
    }

    /// Moves whenever [`Table::acts_on`] may say something else.
    pub fn acts_revision(&self) -> (u64, u64) {
        let catalogue = if let Kind::Described(d) = &self.kind { d.feed.served.server.catalogue } else { 0 };
        (catalogue, self.revision)
    }

    /// Its server's verbs have come, or it offers none.
    pub(crate) fn verbs_read(&self) -> bool {
        let Kind::Described(d) = &self.kind else { return true };
        d.feed.served.server.read()
    }

    /// Runs `verb` on `subject`, for the menu of its row in `window`. Its row
    /// says how it goes from now on.
    pub(crate) fn run_on(
        &mut self,
        grid: &mut Grid,
        window: u64,
        subject: Subject,
        verb: &str,
        params: &[(String, ParamValue)],
        drafts: Vec<String>,
    ) -> Result<(), String> {
        let row = self.row_of(&subject.address).ok_or("it is no longer listed")?;
        idle(acting(grid, row))?;
        let Kind::Described(d) = &mut self.kind else { return Err("nothing serves it".to_owned()) };
        if !d.invoke(grid, verb, &[row], params) {
            return Err("its server no longer offers it".to_owned());
        }
        self.row_runs.runs.retain(|run| run.row != row);
        self.row_runs.runs.push(Run { window, row, subject, drafts });
        Ok(())
    }

    /// The next run of `window`'s menus that has ended, but for one whose row
    /// is still there to say why it was refused.
    pub fn ended(&mut self, grid: &mut Grid, window: u64) -> Option<Ended> {
        let at = (self.row_runs.runs.iter()).position(|run| {
            run.window == window
                && match acting(grid, run.row) {
                    Acting::Idle => true,
                    Acting::Pending => false,
                    Acting::Failed(_) => !self.holds(run.row),
                }
        })?;
        let run = self.row_runs.runs.remove(at);
        let Acting::Failed(why) = acting(grid, run.row) else { return Some(Ended::Done { drafts: run.drafts }) };
        let ended = Ended::Refused { subject: run.subject, why: why.to_owned() };
        grid.set_action_mark(run.row, None);
        Some(ended)
    }

    /// How the last run on `line`'s row stands.
    pub fn line_acting<'a>(&self, grid: &'a mut Grid, line: &Line) -> Acting<'a> {
        match line.row {
            Some(row) if !self.row_runs.runs.is_empty() => acting(grid, row),
            _ => Acting::Idle,
        }
    }

    /// Reads the refusals the rows have to say, in the rows' order, and how
    /// many there are.
    pub fn read_refusals(&mut self, grid: &mut Grid) -> usize {
        let RowRuns { runs, placed } = &mut self.row_runs;
        placed.clear();
        let Kind::Described(d) = &mut self.kind else { return 0 };
        for (at, run) in runs.iter().enumerate() {
            if matches!(acting(grid, run.row), Acting::Failed(_)) {
                if let Located::Found(position) = d.source.locate(Axis::Rows, run.row) {
                    placed.push((position, at));
                }
            }
        }
        placed.sort_unstable();
        placed.len()
    }

    /// The refusal at `index` of those last read.
    pub fn refusal<'a>(&'a self, grid: &'a mut Grid, index: usize) -> Option<Refusal<'a>> {
        let &(position, at) = self.row_runs.placed.get(index)?;
        let run = self.row_runs.runs.get(at)?;
        let Acting::Failed(why) = acting(grid, run.row) else { return None };
        Some(Refusal { position, address: &run.subject.address, why })
    }

    /// The person has read why the last run on the item at `address` was
    /// refused.
    pub fn clear_refusal(&mut self, grid: &mut Grid, address: &str) {
        self.row_runs.runs.retain(|run| {
            let read = run.subject.address == address && matches!(acting(grid, run.row), Acting::Failed(_));
            if read {
                grid.set_action_mark(run.row, None);
            }
            !read
        });
    }
}
