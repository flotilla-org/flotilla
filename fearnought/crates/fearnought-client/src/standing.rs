use conversation_events::{Event, Interrupt, Outcome, STATUS, STATUS_IDLE, STATUS_REQUIRES_ACTION};

/// Where a conversation stands: what its newest events leave it doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Moment {
    Running,
    Idle,
    /// It waits on an approval or an answer.
    NeedsInput,
    /// Its last run ended in an error, and none has started since.
    Failed,
}

/// Folds a thread's events, in order, into its [`Moment`].
#[derive(Clone, Debug, Default)]
pub struct Standing {
    /// The `status` document, once the thread has published one. A producer
    /// says idle only once no queued prompt follows, so where there is one, a
    /// run's end alone isn't idle.
    status: Option<String>,
    run_open: bool,
    interrupts: Vec<Interrupt>,
    failure: Option<String>,
    event: Option<Event>,
}

impl Standing {
    /// What came before is lost: what follows tells the thread's runs anew.
    pub(crate) fn restart(&mut self) {
        *self = Standing { status: self.status.take(), ..Standing::default() };
    }

    pub fn push(&mut self, event: &Event) {
        let before = self.moment();
        match event {
            Event::RunStarted(_) => {
                self.run_open = true;
                self.interrupts.clear();
                self.failure = None;
            }
            Event::RunFinished(finished) => {
                self.run_open = false;
                self.interrupts = match &finished.outcome {
                    Some(Outcome::Interrupt { interrupts }) => interrupts.clone(),
                    _ => vec![],
                };
            }
            Event::RunError(error) => {
                self.run_open = false;
                self.interrupts.clear();
                self.failure = Some(error.message.clone());
            }
            Event::StateSnapshot(document) if document.key.as_deref() == Some(STATUS) => {
                self.status = document.snapshot.as_str().map(str::to_owned);
                if self.status.as_deref() == Some(STATUS_IDLE) {
                    self.interrupts.clear();
                }
            }
            _ => return,
        }
        let after = self.moment();
        let restated = matches!(event, Event::RunFinished(_)) && after == Moment::NeedsInput;
        if before != after || self.event.is_none() || restated {
            self.event = Some(event.clone());
        }
    }

    pub fn moment(&self) -> Moment {
        if self.failure.is_some() {
            return Moment::Failed;
        }
        if !self.interrupts.is_empty() {
            return Moment::NeedsInput;
        }
        match self.status.as_deref() {
            Some(STATUS_REQUIRES_ACTION) if !self.run_open => Moment::NeedsInput,
            Some(STATUS_IDLE) | None if !self.run_open => Moment::Idle,
            _ => Moment::Running,
        }
    }

    /// What it waits on, where [`Moment::NeedsInput`] named them.
    pub fn interrupts(&self) -> &[Interrupt] {
        &self.interrupts
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// The event that brought the thread to its moment.
    pub fn event(&self) -> Option<&Event> {
        self.event.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json, Value};

    use super::*;

    // Each step is what a feeder writes, and where it leaves the thread: a
    // run's end alone isn't idle while a queued prompt may follow it, an
    // interrupt waits until a run takes its answer, whatever else is said, and
    // a failure stays until a run starts.
    #[test]
    fn a_thread_stands_where_its_newest_events_leave_it() {
        let status = |value: &str| json!({"type": "StateSnapshot", "key": "status", "snapshot": value});
        let started = json!({"type": "RunStarted"});
        let finished = json!({"type": "RunFinished"});
        let waits = json!({"type": "RunFinished", "outcome": {"type": "interrupt", "interrupts": [{"id": "i"}]}});
        let steps: Vec<(Value, Moment)> = vec![
            (started.clone(), Moment::Running),
            // No status document yet: the runs alone say.
            (finished.clone(), Moment::Idle),
            (started.clone(), Moment::Running),
            (status("running"), Moment::Running),
            (finished.clone(), Moment::Running),
            (started.clone(), Moment::Running),
            (waits, Moment::NeedsInput),
            (status("requires_action"), Moment::NeedsInput),
            // As when a message is sent while it waits.
            (status("running"), Moment::NeedsInput),
            (started.clone(), Moment::Running),
            (status("running"), Moment::Running),
            (finished, Moment::Running),
            (status("idle"), Moment::Idle),
            (started.clone(), Moment::Running),
            (json!({"type": "RunError", "message": "it broke"}), Moment::Failed),
            (status("idle"), Moment::Failed),
            (started, Moment::Running),
        ];
        let mut standing = Standing::default();
        assert_eq!(standing.moment(), Moment::Idle);
        for (at, (event, moment)) in steps.into_iter().enumerate() {
            standing.push(&from_value(event.clone()).unwrap());
            assert_eq!(standing.moment(), moment, "step {at}: {event}");
        }
    }
}
