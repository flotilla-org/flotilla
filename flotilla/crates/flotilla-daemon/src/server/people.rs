//! This home's copy of the fleet's people kept the same as each followed home's (#5370). The two
//! compare what they hold as they connect, and again as either's daemon starts; after that, each
//! change this home keeps is sent on at once. Nothing is asked on a timer but a door that failed.

use std::{path::PathBuf, sync::Arc};

use flotilla_muster::{ask, muster::Have, Asker, Exchange, Exchanged, People};
use flotilla_protocol::{
    result_set::FLEET_HEADER,
    versions::{Interface, HEADER},
};
use tokio::sync::Notify;
use tracing::{debug, warn};

use super::change_stream::{backoff, IO_DEADLINE};

/// Another home, asked through its front door.
pub(super) struct OtherHome {
    pub(super) home: String,
    /// The local endpoint of its front door.
    pub(super) door: PathBuf,
    /// This host's fleet, which each request states.
    pub(super) fleet: Option<String>,
}

enum Failed {
    /// Asking again helps only once something changes: the home runs an earlier build, or this one's
    /// own records can't be read.
    UntilChange(String),
    Again(String),
}

/// Keeps `people` and those of `other` the same until dropped. `anew` tells of each run of its
/// daemon that answers.
pub(super) async fn keep_same(people: Arc<People>, other: OtherHome, anew: Arc<Notify>) {
    let mut changes = people.changes();
    let mut theirs = None;
    let mut failures: u32 = 0;
    loop {
        changes.borrow_and_update();
        let failed = other.compare(&people, &mut theirs).await.err();
        let wait = match failed {
            None => {
                failures = 0;
                None
            }
            Some(Failed::UntilChange(reason)) => {
                debug!(home = %other.home, %reason, "the fleet's people are not compared with a home's");
                None
            }
            // A change the home did not take may be a removal, and the follower of its door may see
            // nothing wrong meanwhile: its own round is already open.
            Some(Failed::Again(reason)) => {
                failures = failures.saturating_add(1);
                let wait = backoff(failures, None);
                warn!(home = %other.home, %reason, wait_secs = wait.as_secs(), "comparing the fleet's people with a home's failed");
                Some(wait)
            }
        };
        // What the home has is not known after a failure, or once another run of it answers.
        if failures > 0 {
            theirs = None;
        }
        let again = async {
            match wait {
                Some(wait) => tokio::time::sleep(wait).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return },
            () = anew.notified() => theirs = None,
            () = again => {}
        }
    }
}

impl OtherHome {
    /// Gives the home what it lacks and takes what this one does. `theirs` is what it was last known
    /// to have.
    async fn compare(&self, people: &Arc<People>, theirs: &mut Option<Have>) -> Result<(), Failed> {
        let lacked = |theirs: &Have| people.lacked_by(theirs).map_err(Failed::UntilChange);
        let mut changes = theirs.as_ref().map(lacked).transpose()?.unwrap_or_default();
        // Once to hear what it has, and once more to give it what that shows it lacks.
        for _ in 0..2 {
            let have = people.have().map_err(Failed::UntilChange)?;
            let answer = self.ask(&Exchange { have, changes, everything: false }).await?;
            for refused in &answer.not_kept {
                warn!(home = %self.home, change = %refused.id, why = %refused.why, "a home did not keep a change to the fleet's people");
            }
            if !answer.changes.is_empty() {
                let keeper = Arc::clone(people);
                let taken = tokio::task::spawn_blocking(move || keeper.take(Asker::Member, answer.changes)).await;
                let not_kept = taken.map_err(|error| Failed::Again(error.to_string()))?.map_err(Failed::Again)?;
                for refused in not_kept {
                    warn!(home = %self.home, change = %refused.id, why = %refused.why, "a home's change to the fleet's people was not kept");
                }
            }
            changes = lacked(&answer.have)?;
            *theirs = Some(answer.have);
            if changes.is_empty() {
                break;
            }
        }
        Ok(())
    }

    async fn ask(&self, exchange: &Exchange) -> Result<Exchanged, Failed> {
        let again = |reason: &dyn std::fmt::Display| Failed::Again(format!("its front door: {reason}"));
        let versions = (HEADER, Interface::Hosts.range().to_string());
        let headers = [versions].into_iter().chain(self.fleet.clone().map(|fleet| (FLEET_HEADER, fleet)));
        let asked = async {
            let stream = flotilla_transport::traffic::connect_unix(&self.door).await.map_err(|error| again(&error))?;
            // The home answers through another process (Tender): its answer is the runtime's own work.
            let _busy = rigging_process::busy::busy();
            Ok(ask(stream, headers, exchange).await)
        };
        let answered = tokio::time::timeout(IO_DEADLINE, asked).await.map_err(|_| again(&"it did not answer"))??;
        // Refused is asked again too: a home that can't tell who calls just then refuses so.
        answered.map_err(
            |unanswered| if unanswered.is_older_build() { Failed::UntilChange(unanswered.to_string()) } else { again(&unanswered) },
        )
    }
}
