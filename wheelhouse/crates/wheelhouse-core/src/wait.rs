//! Why a terminal Slot waits, and the words that say so (CONTEXT.md, "Slot Host").

use std::fmt;

/// Why a Slot has no resolution, as its placeholder tells the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    /// The session speaks a protocol newer than this Wheelhouse.
    ProtocolTooOld,
}

impl WaitReason {
    /// The reason a provider's `reason` fact names. Free text it doesn't
    /// recognise is not a reason: the Slot waits for a route.
    pub fn from_code(code: &str) -> Self {
        match code.trim() {
            "untrusted" => Self::Untrusted,
            "not-followed" => Self::NotFollowed,
            "unreachable" => Self::Unreachable,
            "gone" => Self::Gone,
            "protocol-too-old" => Self::ProtocolTooOld,
            _ => Self::NoRoute,
        }
    }

    /// The code `from_code` reads back, and the C side switches on.
    pub fn code(self) -> u32 {
        self as u32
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
        match name.map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => Self::Named(name.to_owned()),
            None => Self::Hash(id.to_owned()),
        }
    }

    /// The host an entity id (`host:<id>/…`) lives on.
    pub fn host_id(entity_id: &str) -> Option<&str> {
        entity_id.strip_prefix("host:").map(|rest| rest.split('/').next().unwrap_or(rest)).filter(|id| !id.is_empty())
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
    pub fn title(&self) -> &'static str {
        match self.reason {
            WaitReason::NoRoute => "This terminal can't attach yet",
            WaitReason::Untrusted => "This host doesn't trust this machine",
            WaitReason::NotFollowed => "This machine doesn't follow this host",
            WaitReason::Unreachable => "This host is unreachable",
            WaitReason::Gone => "This session is gone",
            WaitReason::ProtocolTooOld => "This Wheelhouse is too old for this session",
        }
    }

    pub fn detail(&self) -> String {
        let host = self.host.as_ref().map_or_else(|| "its host".to_owned(), HostLabel::to_string);
        match self.reason {
            WaitReason::NoRoute => "Its provider hasn't said how to attach yet. It connects on its own once it does.".to_owned(),
            WaitReason::Untrusted => format!("The Tender on {host} doesn't trust this machine. Trust it there, and this connects."),
            WaitReason::NotFollowed => {
                format!("The Tender on this machine doesn't follow {host}. Give it a route to {host}, and this connects.")
            }
            WaitReason::Unreachable => format!("{host} doesn't answer. It connects on its own once {host} does."),
            WaitReason::Gone => format!("Flotilla says this session no longer exists on {host}. Close this tab."),
            WaitReason::ProtocolTooOld => format!("The session on {host} speaks a newer protocol than this Wheelhouse. Update Wheelhouse."),
        }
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
        for reason in
            [WaitReason::Untrusted, WaitReason::NotFollowed, WaitReason::Unreachable, WaitReason::Gone, WaitReason::ProtocolTooOld]
        {
            let wait = wait(reason, feta.clone());
            assert!(wait.detail().contains("feta"), "{reason:?}: {}", wait.detail());
            assert!(!wait.detail().contains("ab12cd34"));
            assert!(!wait.detail().contains("hasn't said how to attach"));
        }
    }

    #[test]
    fn only_no_route_says_the_provider_hasnt_said() {
        let wait = wait(WaitReason::NoRoute, HostLabel::new(Some("feta"), "x"));
        assert_eq!(wait.title(), "This terminal can't attach yet");
        assert!(wait.detail().contains("hasn't said how to attach yet"));
    }

    #[test]
    fn a_host_without_a_name_shows_its_hash_marked_as_one() {
        let label = HostLabel::new(Some("  "), "ab12cd34");
        assert_eq!(label, HostLabel::Hash("ab12cd34".into()));
        assert_eq!(label.to_string(), "host ab12cd34 (unnamed)");
        assert!(wait(WaitReason::Untrusted, label).detail().contains("host ab12cd34 (unnamed)"));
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
