//! Why a terminal Slot waits, and the words that say so (CONTEXT.md, "Slot Host").

use std::fmt;

/// Why a Slot has no resolution, as its placeholder tells the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitReason {
    /// No resolution has arrived, and nothing says why.
    NoRoute,
    /// The host's Tender doesn't trust this machine.
    Untrusted,
    /// This machine's Tender doesn't follow the host.
    NotFollowed,
    Unreachable,
    /// Flotilla says the session no longer exists.
    Gone,
    /// The crew failed, before or after it started, with the reason
    /// flotilla published.
    Failed(Option<String>),
    /// The crew's work is over.
    Finished,
    /// The crew's work is over, and flotilla didn't say how it went.
    Unsaid,
    /// The crew's work is over, and flotilla has yet to answer how it went.
    Unheard,
    /// This launch of a crew still at work has ended.
    Ended,
}

impl WaitReason {
    /// The reason a provider's `reason` fact names. Free text it doesn't
    /// recognise is not a reason: the Slot waits for a route.
    pub fn from_code(code: &str) -> Self {
        match code {
            "untrusted" => Self::Untrusted,
            "not-followed" => Self::NotFollowed,
            "unreachable" => Self::Unreachable,
            "gone" => Self::Gone,
            _ => Self::NoRoute,
        }
    }

    pub fn code(&self) -> u32 {
        match self {
            Self::NoRoute => 0,
            Self::Untrusted => 1,
            Self::NotFollowed => 2,
            Self::Unreachable => 3,
            Self::Gone => 4,
            Self::Failed(_) => 5,
            Self::Finished => 6,
            Self::Ended => 7,
            Self::Unsaid => 8,
            Self::Unheard => 9,
        }
    }
}

/// A host as the UI names it: by name, or by its hash when it has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostLabel {
    Named(String),
    Hash(String),
}

impl HostLabel {
    pub fn new(name: Option<&str>, id: &str) -> Self {
        match name.filter(|name| !name.is_empty()) {
            Some(name) => Self::Named(name.to_owned()),
            None => Self::Hash(id.to_owned()),
        }
    }

    /// The host an entity id (`host:<id>/…`) lives on.
    pub fn host_id(entity_id: &str) -> Option<&str> {
        entity_id.strip_prefix("host:").map(|rest| rest.split_once('/').map_or(rest, |(id, _)| id)).filter(|id| !id.is_empty())
    }
}

/// A fallback shows as "host ab12cd34 (unnamed)", never as a bare name.
impl fmt::Display for HostLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Named(name) => f.write_str(name),
            Self::Hash(hash) => write!(f, "host {hash} (unnamed)"),
        }
    }
}

/// A Slot's wait: the reason and the host it concerns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotWait {
    pub reason: WaitReason,
    pub host: Option<HostLabel>,
}

impl SlotWait {
    /// The placeholder's title; `None` for no route, whose words the Slot
    /// Host's renderer keeps.
    pub fn title(&self) -> Option<&'static str> {
        Some(match &self.reason {
            WaitReason::NoRoute => return None,
            WaitReason::Untrusted => "This host doesn't trust this machine",
            WaitReason::NotFollowed => "This machine doesn't follow this host",
            WaitReason::Unreachable => "This host is unreachable",
            WaitReason::Gone => "This session is gone",
            WaitReason::Failed(_) => "This crew failed",
            WaitReason::Finished => "This crew has finished",
            WaitReason::Unsaid | WaitReason::Unheard => "This crew has ended",
            WaitReason::Ended => "This session has ended",
        })
    }

    pub fn detail(&self) -> Option<String> {
        let host = self.host.as_ref().map_or_else(|| "its host".to_owned(), HostLabel::to_string);
        Some(match &self.reason {
            WaitReason::NoRoute => return None,
            WaitReason::Untrusted => format!("The Tender on {host} doesn't trust this machine. Trust it there, and this connects."),
            WaitReason::NotFollowed => {
                format!("The Tender on this machine doesn't follow {host}. Give it a route to {host}, and this connects.")
            }
            WaitReason::Unreachable => format!("{host} doesn't answer. It connects on its own once {host} does."),
            WaitReason::Gone => format!("Flotilla says this session no longer exists on {host}. Close this tab."),
            WaitReason::Failed(why) => why.clone().unwrap_or_else(|| "Flotilla gives no reason.".to_owned()),
            WaitReason::Unsaid => "Flotilla didn't say how it ended.".to_owned(),
            WaitReason::Unheard => "It isn't known yet how it ended.".to_owned(),
            WaitReason::Finished | WaitReason::Ended => "Its terminal has ended, so there is nothing to attach to.".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(reason: WaitReason, host: HostLabel) -> SlotWait {
        SlotWait { reason, host: Some(host) }
    }

    #[test]
    fn each_reason_names_the_host_by_name() {
        let feta = HostLabel::new(Some("feta"), "ab12cd34");
        for reason in [WaitReason::Untrusted, WaitReason::NotFollowed, WaitReason::Unreachable, WaitReason::Gone] {
            let wait = wait(reason, feta.clone());
            let detail = wait.detail().unwrap();
            assert!(detail.contains("feta"), "{:?}: {detail}", wait.reason);
            assert!(!detail.contains("ab12cd34"));
            assert!(wait.title().is_some());
        }
    }

    #[test]
    fn no_route_has_no_words_of_its_own() {
        let wait = wait(WaitReason::NoRoute, HostLabel::new(Some("feta"), "x"));
        assert_eq!((wait.title(), wait.detail()), (None, None));
    }

    #[test]
    fn a_host_without_a_name_shows_its_hash_marked_as_one() {
        let label = HostLabel::new(None, "ab12cd34");
        assert_eq!(label, HostLabel::Hash("ab12cd34".into()));
        assert_eq!(label.to_string(), "host ab12cd34 (unnamed)");
        assert!(wait(WaitReason::Untrusted, label).detail().unwrap().contains("host ab12cd34 (unnamed)"));
    }

    #[test]
    fn a_code_reads_back_and_free_text_is_no_route() {
        assert_eq!(WaitReason::from_code("untrusted"), WaitReason::Untrusted);
        assert_eq!(WaitReason::from_code("gone"), WaitReason::Gone);
        assert_eq!(WaitReason::from_code("no Tender instance reachable"), WaitReason::NoRoute);
        assert_eq!(HostLabel::host_id("host:feta/convoy:a/session:s"), Some("feta"));
        assert_eq!(HostLabel::host_id("project:p"), None);
    }
}
