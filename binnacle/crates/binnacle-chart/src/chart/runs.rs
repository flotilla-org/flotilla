//! A state timeline's runs: each entity's states over time, a start, an
//! optional end and a state each. They are fed by what the chart sees of
//! the current-state table (a row's state and its current run's start) and
//! by a history source's transitions, so a later source of history is only
//! another feeder. Live state, bounded by the window, never saved.

use std::collections::{HashMap, VecDeque};

use binnacle_format::Value;

/// The most runs kept for one entity: past it the oldest go.
pub(super) const RUNS_PER_ENTITY: usize = 4096;

/// The most deleted entities whose runs are kept: past it the runs of the
/// one deleted longest ago go, so a table whose rows come and go holds
/// a bounded history even with no window to prune at.
pub(super) const GONE_ENTITIES: usize = 4096;

/// One run: from `start` (milliseconds since the epoch) until `end`, or
/// still going, in `state`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Run {
    pub start: i64,
    pub end: Option<i64>,
    pub state: Value,
}

/// Every entity's runs, each entity's in order of start and apart.
#[derive(Clone, Debug, Default)]
pub(super) struct Runs {
    by: HashMap<String, Vec<Run>>,
    /// The entities deleted, longest ago first.
    gone: VecDeque<String>,
}

impl Runs {
    /// The runs of `entity`, in order.
    pub fn of(&self, entity: &str) -> &[Run] {
        self.by.get(entity).map_or(&[], Vec::as_slice)
    }

    /// The earliest start held.
    pub fn earliest(&self) -> Option<i64> {
        (self.by.values())
            .filter_map(|r| r.first().map(|r| r.start))
            .min()
    }

    /// The row of `entity` is in `state` now, its current run starting at
    /// `start` (or, without one, seen first `now`) and ending at `end`.
    /// The same state from the same start is the run already held, which
    /// only takes the end; so is the same state with no start, while that
    /// run is open or ends where the row says. A run a delete ended is
    /// over: the row back in its state starts another.
    pub fn observe(
        &mut self,
        entity: &str,
        state: Value,
        start: Option<i64>,
        end: Option<i64>,
        now: i64,
    ) {
        let runs = self.by.entry(entity.to_owned()).or_default();
        if let Some(last) = runs.last_mut()
            && last.state == state
            && match start {
                Some(s) => s == last.start,
                None => last.end.is_none() || last.end == end,
            }
        {
            last.end = end;
            return;
        }
        let start = start.unwrap_or(now);
        insert(runs, Run { start, end, state });
    }

    /// A history row: `entity` went from `from` to `to` at `at`. The first
    /// change held for an entity says what it was in before, from `floor`
    /// (the start of the window read, or the earliest change read), if
    /// that is before the change.
    pub fn transition(
        &mut self,
        entity: &str,
        from: Option<Value>,
        to: Value,
        at: i64,
        floor: i64,
    ) {
        let runs = self.by.entry(entity.to_owned()).or_default();
        if let Some(from) = from
            && floor < at
            && runs.first().is_none_or(|r| r.start >= at)
        {
            let before = Run {
                start: floor,
                end: Some(at),
                state: from,
            };
            insert(runs, before);
        }
        let run = Run {
            start: at,
            end: None,
            state: to,
        };
        insert(runs, run);
    }

    /// The row of `entity` was deleted at `at`: its last run ends there.
    /// Past [`GONE_ENTITIES`] deleted, the runs of the one deleted
    /// longest ago go, unless it has come back (its last run is open).
    pub fn removed(&mut self, entity: &str, at: i64) {
        if let Some(last) = self.by.get_mut(entity).and_then(|r| r.last_mut())
            && last.end.is_none()
        {
            last.end = Some(at.max(last.start));
            self.gone.retain(|e| e != entity);
            self.gone.push_back(entity.to_owned());
        }
        while self.gone.len() > GONE_ENTITIES {
            let Some(oldest) = self.gone.pop_front() else {
                break;
            };
            let back = (self.by.get(&oldest))
                .and_then(|r| r.last())
                .is_some_and(|r| r.end.is_none());
            if !back {
                self.by.remove(&oldest);
            }
        }
    }

    /// Drops the runs that ended before `before`, which no window shows.
    /// The chart prunes at its window's start, so only when it has a
    /// window: without one, every run held is drawn, bounded by
    /// [`RUNS_PER_ENTITY`] an entity and [`GONE_ENTITIES`] deleted ones.
    pub fn prune(&mut self, before: i64) {
        self.by.retain(|_, runs| {
            runs.retain(|r| r.end.is_none_or(|e| e >= before));
            !runs.is_empty()
        });
        let by = &self.by;
        self.gone.retain(|e| by.contains_key(e));
    }
}

/// Puts `run` among `runs` by its start, replacing one with the same
/// start whatever its state (the later word on what began then, as a
/// live row's state is newer than a log row at the same time): the run
/// before ends where it starts, it ends where the next starts, and
/// neighbours in one state join. Past [`RUNS_PER_ENTITY`], once joined,
/// the oldest go.
fn insert(runs: &mut Vec<Run>, run: Run) {
    let at = match runs.binary_search_by_key(&run.start, |r| r.start) {
        Ok(i) => {
            runs[i] = run;
            i
        }
        Err(i) => {
            runs.insert(i, run);
            i
        }
    };
    if let Some(next) = runs.get(at + 1).map(|r| r.start) {
        let run = &mut runs[at];
        if run.end.is_none_or(|e| e > next) {
            run.end = Some(next);
        }
    }
    if at > 0 {
        let start = runs[at].start;
        let before = &mut runs[at - 1];
        if before.end.is_none_or(|e| e > start) {
            before.end = Some(start);
        }
    }
    // Joins a neighbour in the same state that it meets.
    let meets = |a: &Run, b: &Run| a.state == b.state && a.end == Some(b.start);
    if at + 1 < runs.len() && meets(&runs[at], &runs[at + 1]) {
        runs[at].end = runs[at + 1].end;
        runs.remove(at + 1);
    }
    if at > 0 && meets(&runs[at - 1], &runs[at]) {
        runs[at - 1].end = runs[at].end;
        runs.remove(at);
    }
    if runs.len() > RUNS_PER_ENTITY {
        runs.drain(..runs.len() - RUNS_PER_ENTITY);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    fn spans(runs: &Runs, entity: &str) -> Vec<(i64, Option<i64>)> {
        runs.of(entity).iter().map(|r| (r.start, r.end)).collect()
    }

    #[test]
    fn a_row_back_after_a_delete_with_no_start_begins_a_new_run_when_seen() {
        let mut runs = Runs::default();
        runs.observe("a", text("running"), None, None, 10);
        runs.observe("a", text("running"), None, None, 15);
        runs.removed("a", 20);
        runs.observe("a", text("running"), None, None, 30);
        assert_eq!(spans(&runs, "a"), [(10, Some(20)), (30, None)]);
    }

    #[test]
    fn past_the_cap_an_entitys_oldest_runs_go_and_the_newest_stay() {
        let mut runs = Runs::default();
        let states = [text("a"), text("b")];
        let n = RUNS_PER_ENTITY as i64;
        for i in 0..n {
            runs.observe("e", states[i as usize % 2].clone(), Some(i), None, i);
        }
        assert_eq!(runs.of("e").len(), RUNS_PER_ENTITY);
        assert_eq!(runs.of("e")[0].start, 0, "at the cap, none go");
        runs.observe("e", states[n as usize % 2].clone(), Some(n), None, n);
        let held = runs.of("e");
        assert_eq!(held.len(), RUNS_PER_ENTITY);
        assert_eq!((held[0].start, held[held.len() - 1].start), (1, n));
    }

    #[test]
    fn past_the_cap_of_deleted_entities_the_longest_gone_lose_their_runs() {
        let mut runs = Runs::default();
        let n = GONE_ENTITIES + 2;
        for i in 0..n {
            runs.observe(&format!("e{i}"), text("running"), Some(0), None, 0);
        }
        // e1 is deleted and comes back; the rest stay deleted.
        for i in 0..n {
            runs.removed(&format!("e{i}"), i as i64 + 1);
            if i == 1 {
                runs.observe("e1", text("idle"), Some(5), None, 5);
            }
        }
        assert!(runs.of("e0").is_empty(), "deleted longest ago");
        assert_eq!(spans(&runs, "e1"), [(0, Some(2)), (5, None)], "back");
        assert_eq!(spans(&runs, "e2"), [(0, Some(3))]);
        assert_eq!(spans(&runs, &format!("e{}", n - 1)), [(0, Some(n as i64))]);
    }
}
