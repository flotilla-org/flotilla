//! What a connection may do, stated as it opens and kept to by the daemon.

use serde::{Deserialize, Serialize};

use crate::packet::ChannelRole;

/// What a view may do in its session, least first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rights {
    #[default]
    Watch,
    /// Type, and leave the terminal's size to others.
    Type,
    TypeAndSize,
}

impl Rights {
    pub fn new(role: ChannelRole, size_vote: bool) -> Self {
        match (role, size_vote) {
            (ChannelRole::Watcher, _) => Self::Watch,
            (ChannelRole::Controller, false) => Self::Type,
            (ChannelRole::Controller, true) => Self::TypeAndSize,
        }
    }

    pub fn role(self) -> ChannelRole {
        if self == Self::Watch {
            ChannelRole::Watcher
        } else {
            ChannelRole::Controller
        }
    }

    pub fn size_vote(self) -> bool {
        self == Self::TypeAndSize
    }
}

/// The most a connection may do. A daemon that cannot read one refuses the
/// connection, so there is no field here that it may pass over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub sessions: SessionLimit,
    pub rights: Rights,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLimit {
    All,
    Named(Vec<String>),
    /// Sessions with every one of these tags.
    Tagged(Vec<String>),
}

impl Limit {
    pub fn check(&self) -> Result<(), String> {
        match &self.sessions {
            SessionLimit::Tagged(tags) if tags.is_empty() => Err("a limit to tagged sessions names no tag".into()),
            _ => Ok(()),
        }
    }

    pub fn allows(&self, session_id: &str, tags: &[String]) -> bool {
        match &self.sessions {
            SessionLimit::All => true,
            SessionLimit::Named(names) => names.iter().any(|name| name == session_id),
            SessionLimit::Tagged(wanted) => !wanted.is_empty() && wanted.iter().all(|tag| tags.contains(tag)),
        }
    }
}

/// Why a daemon refused something. A client words these; the daemon's own
/// message is for a log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The daemon no longer speaks any protocol that the client does.
    ClientTooOld,
    /// The daemon does not speak a protocol as new as the client needs.
    DaemonTooOld,
    /// The connection's limit is not one the daemon knows how to keep.
    InvalidLimit,
    /// The connection's limit leaves this out.
    NotAllowed,
    /// The change was meant for an earlier host of the session.
    StaleHolder,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClientTooOld => "client_too_old",
            Self::DaemonTooOld => "daemon_too_old",
            Self::InvalidLimit => "invalid_limit",
            Self::NotAllowed => "not_allowed",
            Self::StaleHolder => "stale_holder",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(json: &str) -> Result<Limit, String> {
        serde_json::from_str::<Limit>(json).map_err(|err| err.to_string()).and_then(|limit| limit.check().map(|()| limit))
    }

    #[test]
    fn a_limit_that_says_anything_unknown_is_no_limit_the_daemon_can_keep() {
        assert!(read(r#"{"sessions":"all","rights":"watch"}"#).is_ok());
        for unknown in [
            "null",
            "{}",
            r#"{"sessions":"all"}"#,
            r#"{"rights":"watch"}"#,
            r#"{"sessions":"all","rights":"look"}"#,
            r#"{"sessions":{"owned_by":"me"},"rights":"watch"}"#,
            r#"{"sessions":{"tagged":[]},"rights":"watch"}"#,
            r#"{"sessions":"all","rights":"watch","until":"noon"}"#,
        ] {
            assert!(read(unknown).is_err(), "{unknown}");
        }
    }

    #[test]
    fn sessions_are_allowed_by_name_or_by_every_tag() {
        let tags = |tags: &[&str]| tags.iter().map(ToString::to_string).collect::<Vec<_>>();
        let named = read(r#"{"sessions":{"named":["a"]},"rights":"type"}"#).unwrap();
        assert!(named.allows("a", &[]) && !named.allows("b", &tags(&["a"])));
        let tagged = read(r#"{"sessions":{"tagged":["x","y"]},"rights":"type"}"#).unwrap();
        assert!(tagged.allows("b", &tags(&["y", "z", "x"])) && !tagged.allows("x", &tags(&["x"])));
    }
}
