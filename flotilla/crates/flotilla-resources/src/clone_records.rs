//! Clones as the engine holds them (#3108): the port every clone reader and requester uses,
//! served over the decided store.
//!
//! A clone is one repository cloned once into one environment, shared by the checkouts made from
//! it. Each try at it is a launch of its own (`clone-<key>#<n>`): a launch that ended (given up,
//! lost) is never revived. A new request, or `flotilla reconcile clone`, on an ended clone starts its
//! next launch, and each checkout names the launch it was made from. Nothing here is stored in
//! this shape.

use std::collections::BTreeMap;

use crate::lifecycle_reads::{RecordChange, RequestError};
use flotilla_protocol::LifecycleReading;

use crate::{CloneSpec, RepositoryKey, RepositorySpec};

/// One launch of a clone as a reader sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneRecord {
    /// The launch: `<clone>#<n>`.
    pub name: String,
    /// The home that holds it: the host of its environment.
    pub home: String,
    pub spec: CloneSpec,
    /// Found already at its path by startup discovery, not cloned there.
    pub discovered: bool,
    /// When this launch was requested.
    pub requested_at: chrono::DateTime<chrono::Utc>,
    pub reading: LifecycleReading,
    /// It gave up because its remote refused this host access to the repository.
    pub refused: bool,
    /// The remote's default branch, as the launch found it when it was realised.
    pub default_branch: Option<String>,
}

impl CloneRecord {
    /// The clone this launch is of: its name without the launch number.
    pub fn clone_name(&self) -> &str {
        launched(&self.name)
    }
}

/// What is said of clone launch `launch` of `url` on `host`, which gave up for `cause`.
pub fn gave_up(launch: &str, url: &str, host: &str, cause: &str) -> String {
    format!("clone {launch} of {url} on {host} gave up: {cause}")
}

/// Whether `message`, a clone's error, says its remote refused it access to the repository: another
/// try with the same credential cannot succeed.
pub fn access_refused(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    // Git's own line for one that is not there names it between the two words.
    message.lines().any(|line| line.contains("repository") && line.contains("not found"))
        || [
            "authentication failed",
            "could not read username",
            "could not read password",
            "permission denied (publickey",
            "the requested url returned error: 403",
            "the requested url returned error: 404",
        ]
        .iter()
        .any(|said| message.contains(said))
}

/// The newest of `launches`, all held at one home, by the clone each is a launch of.
pub fn newest_launches(launches: Vec<CloneRecord>) -> BTreeMap<String, CloneRecord> {
    newest(launches, |launch| launch.clone_name().to_owned())
}

/// The refused launches among `launches` that still stand, by the environment each is in: of the
/// clones of one repository there, the launch requested last, when it was refused.
pub fn standing_refusals(launches: Vec<CloneRecord>) -> BTreeMap<String, CloneRecord> {
    let mut newest = newest(launches, |launch| launch.spec.env_ref.clone());
    newest.retain(|_, launch| launch.refused);
    newest
}

fn newest(launches: Vec<CloneRecord>, group: impl Fn(&CloneRecord) -> String) -> BTreeMap<String, CloneRecord> {
    let order = |record: &CloneRecord| (record.requested_at, crate::launch_name::LaunchName::number_of(&record.name));
    let mut newest = BTreeMap::<String, CloneRecord>::new();
    for launch in launches {
        let group = group(&launch);
        if newest.get(&group).is_none_or(|held| order(held) < order(&launch)) {
            newest.insert(group, launch);
        }
    }
    newest
}

/// The clone a launch (`<clone>#<n>`) is of; a name with no launch number is a clone's own.
pub fn launched(name: &str) -> &str {
    crate::launch_name::LaunchName::launch_of(name)
}

/// The clone of `repository` in environment `environment`: `clone-<key>`, keyed by the
/// repository's identity (its forge repository, or its canonical remote), not by a transport.
pub fn clone_name(repository: &RepositorySpec, environment: &str) -> Result<String, String> {
    Ok(format!("clone-{}", repository.clone_key(environment)?))
}

/// What a `flotilla reconcile` of a clone did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneRenewal {
    /// Its latest launch had ended; this launch was requested after it.
    Started(String),
    /// Its latest launch has not ended: it is tried again when what it waits on changes.
    Live(CloneRecord),
}

/// The clone port, served by the engine's [`crate::lifecycle_reads::LifecycleReads`]. Each read
/// is keyed or indexed. [`CloneRecords::request`] and [`CloneRecords::renew`] are the only
/// writes, and only for this home: the Clone controller writes every edge after them.
pub trait CloneRecords: Send + Sync {
    /// The stored kinds these clones are read from: a log entry of any other kind changes none.
    fn codes(&self) -> Vec<flotilla_schema::KindCode>;
    /// `name` held at `home`, or at this home when `None`. A launch name (`<clone>#<n>`) reads
    /// that launch; a clone's name reads its latest launch.
    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<CloneRecord>, String>;
    /// Every launch of every clone of `repository`, across homes.
    fn of_repository(&self, repository: &RepositoryKey) -> Result<Vec<CloneRecord>, String>;
    /// Every launch held at this home, ended or not; refused while one of them cannot be read.
    fn here(&self) -> Result<Vec<CloneRecord>, String>;
    /// Every launch at every home this one follows that can be read.
    fn every(&self) -> Result<Vec<CloneRecord>, String>;
    /// The launch that serves a request for `spec`, a clone of `repository`, at this home: the
    /// latest launch of [`clone_name`] when that has not ended, else its next launch, requested
    /// now. The clone is named for the repository's identity, never by the caller, and a spec
    /// for another repository is refused.
    fn request(&self, repository: &RepositorySpec, spec: &CloneSpec, discovered: bool) -> Result<String, RequestError>;
    /// Starts the next launch of clone `clone`, with its latest launch's request, if that launch
    /// has ended.
    fn renew(&self, clone: &str) -> Result<CloneRenewal, String>;
    /// The clones' changes from now on, as their records are written or replicated here. Where
    /// none are followed, the channel is closed.
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        tokio::sync::broadcast::channel(1).1
    }
    /// A cursor over the clones' changes from now on, read from the log; none where no log is
    /// held.
    fn cursor(&self) -> Option<Box<dyn crate::lifecycle_reads::ChangeCursor<RecordChange>>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_names_its_clone() {
        assert_eq!(launched("clone-abc#3"), "clone-abc");
        assert_eq!(launched("clone-abc"), "clone-abc");
        assert_eq!(launched("clone-a#b"), "clone-a#b");
    }
}
