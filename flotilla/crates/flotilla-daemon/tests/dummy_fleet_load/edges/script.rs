//! What goes on at GitHub while a run with the relay and one without are compared: a fixed list of
//! changes at fixed times, the same in every run. Each changes what the stand-in GitHub answers, and
//! then has GitHub's webhook for it.

use std::{fmt, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use flotilla_fake_forge::{
    github::{
        webhook::{About, Webhook},
        GitHub, CHECK_RUNS,
    },
    CheckState, FakeForge, ItemEdit, ItemState, NewPull, NewReview, RepoRef, ReviewState,
};
use serde::{Deserialize, Serialize};

/// How long the changes go on.
pub(crate) const LENGTH: Duration = Duration::from_secs(20 * 60);
/// How many pull requests the script changes that are there when it begins, numbered from 1. A convoy
/// works on each.
pub(crate) const PULLS: u64 = 8;
/// How many it opens, each from the branch of a convoy that has none.
pub(crate) const OPENED: u64 = 3;
/// How many issues it changes, the first of the repository's.
pub(crate) const ISSUES: u64 = 3;

/// The branch opened pull request `nth` is from.
pub(crate) fn opened_branch(nth: u64) -> String {
    format!("work-opened-{nth}")
}

/// The pull requests a crew submits, each as soon as this change to it is made. GitHub merges both by
/// itself just before, since only a merge keeps a pull request's promise.
pub(crate) const SUBMITTED: [Submitted; 2] = [
    // Opened as it is submitted, by a convoy whose branch had none.
    Submitted { name: "new", after: "merge new 2", convoy: 1 },
    // Its checks have pended since before the script, and it is merged as they pass.
    Submitted { name: "followed", after: "merge #8", convoy: OPENED as usize + 7 },
];
/// The change that makes the followed one's checks green.
pub(crate) const GREEN: &str = "checks passed #8";

pub(crate) struct Submitted {
    pub(crate) name: &'static str,
    pub(crate) after: &'static str,
    /// The convoy whose crew submits it, by its place among those started.
    pub(crate) convoy: usize,
}

/// What one step changes: a pull request by its number, one the script opens or an issue by its
/// place among those, from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    Pull(u64),
    Opened(u64),
    Issue(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    Open,
    Push,
    /// The head's check run of this place among them, from 1, comes to be.
    CreateRun(u64),
    PassRun(u64),
    /// The last check run ends, and with it the checks.
    EndChecks(CheckState),
    EndSuite,
    Review(ReviewState),
    Comment,
    Merge,
    Retitle,
    Label,
    Close,
}

/// One change, `at` so long after the script begins. Its name is what a setting calls it by.
#[derive(Debug, Clone, Copy)]
pub(super) struct Step {
    pub(super) at: Duration,
    of: Of,
    does: Does,
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.does {
            Does::Open => write!(f, "open")?,
            Does::Push => write!(f, "push")?,
            Does::CreateRun(run) => write!(f, "check {run} created")?,
            Does::PassRun(run) => write!(f, "check {run} passed")?,
            Does::EndChecks(CheckState::Success) => write!(f, "checks passed")?,
            Does::EndChecks(_) => write!(f, "checks failed")?,
            Does::EndSuite => write!(f, "suite completed")?,
            Does::Review(ReviewState::Approved) => write!(f, "approve")?,
            Does::Review(_) => write!(f, "ask for changes")?,
            Does::Comment => write!(f, "comment")?,
            Does::Merge => write!(f, "merge")?,
            Does::Retitle => write!(f, "retitle")?,
            Does::Label => write!(f, "label")?,
            Does::Close => write!(f, "close")?,
        }
        match self.of {
            Of::Pull(number) => write!(f, " #{number}"),
            Of::Opened(nth) => write!(f, " new {nth}"),
            Of::Issue(nth) => write!(f, " issue {nth}"),
        }
    }
}

/// The script, in the order of its times.
///
/// Every two minutes a branch is pushed to, whose twenty check runs are then each created and
/// completed: with their suite, 41 events a push, and some 22 a minute in all, as many as the
/// flotilla-org webhook sent on 21 December 2026. Pull request 7 has one event alone, its merge, so
/// that losing it leaves nothing else to show the change.
pub(super) fn steps() -> Vec<Step> {
    let step = |at: f64, of: Of, does: Does| Step { at: Duration::from_secs_f64(at), of, does };
    let mut steps = Vec::new();
    let (pass, fail) = (CheckState::Success, CheckState::Failure);
    let pushes = [(1, pass), (2, fail), (3, pass), (4, fail), (2, pass), (5, fail), (4, pass), (6, pass), (5, pass), (6, fail)];
    for (nth, (number, end)) in pushes.into_iter().enumerate() {
        let (from, of) = (20.0 + 120.0 * nth as f64, Of::Pull(number));
        steps.push(step(from, of, Does::Push));
        steps.extend((1..=CHECK_RUNS).map(|run| step(from + 2.0 + run as f64 * 0.5, of, Does::CreateRun(run))));
        steps.extend((1..CHECK_RUNS).map(|run| step(from + 16.0 + run as f64 * 3.5, of, Does::PassRun(run))));
        steps.push(step(from + 86.0, of, Does::EndChecks(end)));
        steps.push(step(from + 87.0, of, Does::EndSuite));
    }
    steps.extend([
        step(130.0, Of::Pull(7), Does::Merge),
        step(135.0, Of::Pull(1), Does::Review(ReviewState::Approved)),
        step(180.0, Of::Issue(1), Does::Label),
        step(220.0, Of::Opened(1), Does::Open),
        step(300.0, Of::Pull(1), Does::Merge),
        step(330.0, Of::Pull(2), Does::Comment),
        step(400.0, Of::Pull(3), Does::Review(ReviewState::RequestChanges)),
        step(422.0, Of::Pull(6), Does::Review(ReviewState::Approved)),
        step(440.0, Of::Pull(8), Does::EndChecks(pass)),
        step(440.5, Of::Pull(8), Does::Merge),
        step(446.0, Of::Opened(2), Does::Open),
        step(446.5, Of::Opened(2), Does::Merge),
        step(480.0, Of::Issue(2), Does::Retitle),
        step(560.0, Of::Pull(3), Does::Review(ReviewState::Approved)),
        step(590.0, Of::Pull(3), Does::Merge),
        step(700.0, Of::Pull(5), Does::Comment),
        step(820.0, Of::Opened(3), Does::Open),
        step(860.0, Of::Pull(4), Does::Review(ReviewState::Approved)),
        step(900.0, Of::Issue(1), Does::Close),
        step(1000.0, Of::Pull(4), Does::Merge),
        step(1050.0, Of::Issue(3), Does::Label),
        step(1130.0, Of::Pull(2), Does::Merge),
    ]);
    steps.sort_by_key(|step| step.at);
    steps
}

/// A change flotillad's record is to show, and by which of its values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Change {
    pub(crate) name: String,
    /// The table's: `merge`, `red check` and so on.
    pub(crate) kind: String,
    /// The change request or issue, as a record of it says.
    pub(crate) number: u64,
    pub(crate) value: Value,
    /// When GitHub's answer changed.
    pub(crate) at: DateTime<Utc>,
}

/// One value of a record: which, and what it says.
pub(crate) type Value = (String, String);

/// A record's checks: of which head, and how they are.
pub(crate) fn checks(head: &str, state: &str) -> Value {
    ("checks".into(), format!("{head} {state}"))
}

/// GitHub as the script changes it.
pub(super) struct Playing {
    pub(super) forge: Arc<FakeForge>,
    pub(super) github: Arc<GitHub>,
    pub(super) repository: RepoRef,
    /// The number of the first issue.
    pub(super) first_issue: u64,
    /// The numbers of the pull requests opened.
    pub(super) opened: Vec<u64>,
}

impl Playing {
    /// Makes `step`'s change, and says what GitHub sends of it and what a record is to show of it.
    pub(super) fn play(&mut self, step: Step) -> (Webhook, Option<Change>) {
        let at = Utc::now();
        let (forge, repo) = (Arc::clone(&self.forge), self.repository.clone());
        let mut number = match step.of {
            Of::Pull(number) => number,
            Of::Issue(nth) => self.first_issue + nth - 1,
            // Not opened yet when it is about to be.
            Of::Opened(nth) => self.opened.get(nth as usize - 1).copied().unwrap_or_default(),
        };
        let head = |number| forge.pull(&repo, number).expect("a pull request").pull.expect("a pull request").head_sha;
        let sends = |number, about: About<'_>, action| self.github.webhook(&repo, number, about, action).expect("a webhook");
        let label = |number, label: &str| {
            let mut labels = forge.item(&repo, number).expect("an issue").labels;
            labels.push(label.into());
            forge.set_labels(&repo, number, labels).expect("its labels").labels.join(",")
        };
        let state = |value: &str| ("state".to_owned(), value.to_owned());
        let (webhook, shows) = match step.does {
            Does::Open => {
                let Of::Opened(nth) = step.of else { unreachable!("a pull request already there is not opened") };
                let title = format!("Change opened {nth}");
                let pull = NewPull { head: opened_branch(nth), base: "main".into(), body: title.clone(), title, user: None, draft: false };
                number = forge.create_pull(&repo, pull).expect("a pull request").number;
                self.opened.push(number);
                (sends(number, About::Pull, "opened"), Some(("opened", state("Open"))))
            }
            Does::Push => {
                forge.push_head(&repo, number).expect("a push");
                let head = head(number);
                self.github.set_check_runs(&head, 0, 0);
                (sends(number, About::Pull, "synchronize"), Some(("push", ("head".into(), head))))
            }
            Does::CreateRun(run) => {
                let head = head(number);
                self.github.set_check_runs(&head, run, 0);
                if run == 1 {
                    forge.set_checks(&repo, number, CheckState::Pending).expect("checks");
                }
                let shows = (run == 1).then(|| ("checks pending", checks(&head, "Pending")));
                (sends(number, About::CheckRun(run), "created"), shows)
            }
            Does::PassRun(run) => {
                self.github.set_check_runs(&head(number), CHECK_RUNS, run);
                (sends(number, About::CheckRun(run), "completed"), None)
            }
            Does::EndChecks(end) => {
                forge.set_checks(&repo, number, end).expect("checks");
                let shows = match end {
                    CheckState::Success => ("checks passed", checks(&head(number), "Pass")),
                    _ => ("red check", checks(&head(number), "Fail")),
                };
                (sends(number, About::CheckRun(CHECK_RUNS), "completed"), Some(shows))
            }
            Does::EndSuite => (sends(number, About::CheckSuite, "completed"), None),
            Does::Review(given) => {
                let (body, value) = match given {
                    ReviewState::Approved => ("", "Approved"),
                    _ => ("This loses the error.", "ChangesRequested"),
                };
                let review = NewReview { user: "reviewer".into(), state: given, body: body.into() };
                let review = forge.add_review(&repo, number, review).expect("a review");
                (sends(number, About::Review(&review), "submitted"), Some(("review", ("review".into(), value.into()))))
            }
            Does::Comment => {
                let comment = forge.add_comment(&repo, number, "reviewer", "What of a restart?").expect("a comment");
                (sends(number, About::Comment(&comment), "created"), Some(("comment", ("feedback".into(), "true".into()))))
            }
            Does::Merge => {
                forge.merge(&repo, number, "squash", None).expect("a merge");
                (sends(number, About::Pull, "closed"), Some(("merge", state("Merged"))))
            }
            Does::Retitle => {
                let title = "Said better".to_owned();
                forge.edit(&repo, number, ItemEdit { title: Some(title.clone()), ..ItemEdit::default() }).expect("an edit");
                (sends(number, About::Issue, "edited"), Some(("issue", ("title".into(), title))))
            }
            Does::Label => {
                let labels = label(number, "urgent");
                (sends(number, About::Issue, "labeled"), Some(("issue", ("labels".into(), labels))))
            }
            Does::Close => {
                forge.edit(&repo, number, ItemEdit { state: Some(ItemState::Closed), ..ItemEdit::default() }).expect("an edit");
                (sends(number, About::Issue, "closed"), Some(("issue", state("Closed"))))
            }
        };
        let change = shows.map(|(kind, value)| Change { name: step.to_string(), kind: kind.into(), number, value, at });
        (webhook, change)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;

    // The script holds what the comparison needs: the webhook's rate, one event alone for the change
    // that is lost, a name for each, and no value that a record already had.
    #[test]
    fn the_script_changes_something_new_each_time_and_sends_as_many_events_as_flotilla_org() {
        let forge = Arc::new(FakeForge::new("https://github.com", Arc::new(flotilla_fake_forge::SystemClock)));
        let (repository, first_issue) = super::super::outside::seeded(&forge, 100, 10);
        let github = Arc::new(GitHub::new(Arc::clone(&forge), "github"));
        let mut playing = Playing { forge, github, repository, first_issue, opened: Vec::new() };
        let steps = steps();
        let a_minute = steps.len() as f64 / (LENGTH.as_secs_f64() / 60.0);
        assert!((20.0..24.0).contains(&a_minute), "{a_minute} events a minute");
        assert!(steps.iter().all(|step| step.at < LENGTH));
        let names = steps.iter().map(Step::to_string).filter(|name| name.starts_with("merge")).collect::<HashSet<_>>();
        assert_eq!(names.len(), 7, "each merge has a name");
        assert!(SUBMITTED.iter().all(|submitted| names.contains(submitted.after)));
        assert_eq!(steps.iter().filter(|step| step.of == Of::Pull(7)).count(), 1, "nothing else tells of #7");

        let mut held: HashMap<(u64, String), String> = HashMap::new();
        for step in steps {
            let (_, change) = playing.play(step);
            let Some(Change { name, number, value: (which, says), .. }) = change else { continue };
            assert_ne!(held.insert((number, which), says.clone()), Some(says), "{name}");
        }
        assert_eq!(playing.opened.len() as u64, OPENED);
    }
}
