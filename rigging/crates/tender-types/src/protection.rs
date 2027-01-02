//! How a connection's path is protected, as facts rather than a score. What to
//! show, and any least a service insists on, is decided by whoever reads them.
//!
//! An instance sees only its own links. What it did not see itself says who
//! told it, and what nobody said is absent: not known, never safe or unsafe.

use std::{
    fmt::{self, Display, Formatter},
    slice,
};

use serde::{Deserialize, Serialize};

use crate::Fingerprint;

/// How one connection between this instance and another is protected.
/// [`Protection::default`] is a connection nothing is known of.
#[derive(Serialize, Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct Protection {
    /// The stretches between this instance and the far one, nearest first.
    /// `None` is not known; an empty path is this instance's own publication,
    /// which never leaves this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<Link>>,
    /// Whether the two ends encrypt the stream themselves, so that nobody
    /// between them can read it. `None` is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_to_end: Option<bool>,
    #[serde(default)]
    pub readers: Readers,
}

/// Who between the two ends could read the stream.
#[derive(Serialize, Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct Readers {
    #[serde(default)]
    pub known: Vec<Reader>,
    /// Whether there are others besides, such as a hub. `None` is not known: an
    /// instance cannot see past the first relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub others: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Reader {
    pub instance: Fingerprint,
    pub source: Source,
}

/// One stretch of a path, from the instance nearer this one to the next.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Link {
    pub from: Fingerprint,
    pub to: Fingerprint,
    /// Who says these two are joined, and whatever else this says of them.
    pub source: Source,
    /// What carries it; `None` is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<Carrier>,
    /// How it is protected; `None` is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection: Option<LinkProtection>,
}

/// Where a fact comes from.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Source {
    /// This instance saw it: a link of its own, whose far end proved its key.
    Observed,
    /// Another instance said so.
    Told { by: Fingerprint },
    /// Nobody said how the two are joined: other instances may be between them.
    #[serde(other)]
    NotKnown,
}

/// What carries a link's bytes. A carrier this version does not know reads as
/// [`Carrier::Other`], so a newer Tender's facts still read.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Carrier {
    /// A socket on this machine, or on Windows a named pipe.
    Local,
    Ssh,
    /// A hub that both ends dialed, which passes their bytes on.
    Hub,
    #[serde(untagged)]
    Other(String),
}

/// How a link is protected by what carries it.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct LinkProtection {
    /// Whether the carrier encrypts it between the two ends of the link.
    pub encrypted: bool,
    /// What an encrypted carrier checked the far machine against, beside the
    /// instance's own key; `None` when nothing was, or it is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<HostKey>,
}

/// The key a carrier accepted the far machine by.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum HostKey {
    /// The one key the route names.
    Pinned,
    /// Whatever this account's own SSH configuration accepts.
    SshConfig,
    #[serde(untagged)]
    Other(String),
}

/// What an instance sees of a link of its own.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Carried {
    pub carrier: Carrier,
    pub protection: LinkProtection,
}

impl Carried {
    pub fn local() -> Self {
        Self { carrier: Carrier::Local, protection: LinkProtection { encrypted: false, host_key: None } }
    }

    pub fn ssh(host_key: HostKey) -> Self {
        Self { carrier: Carrier::Ssh, protection: LinkProtection { encrypted: true, host_key: Some(host_key) } }
    }

    /// Each end's own way to the hub is encrypted, and the hub between them is
    /// not kept from reading it.
    pub fn hub() -> Self {
        Self { carrier: Carrier::Hub, protection: LinkProtection { encrypted: false, host_key: None } }
    }

    /// Whether what carries it could read it, and is no instance that could be named.
    pub fn read_by_carrier(&self) -> bool {
        self.carrier == Carrier::Hub
    }
}

impl Protection {
    /// A connection from `own` along `path`, the instances after it, as this
    /// instance learned it: its own link to the first of them, which `carried`
    /// it as far as it saw, and the rest as that one told it. Tender's relays
    /// read what they carry.
    pub fn along(own: &Fingerprint, path: &[Fingerprint], carried: Option<Carried>) -> Self {
        let told = |index: usize| match (index, path.first()) {
            (0, _) | (_, None) => Source::Observed,
            (_, Some(first)) => Source::Told { by: first.clone() },
        };
        let hub = carried.as_ref().is_some_and(Carried::read_by_carrier);
        let from = slice::from_ref(own).iter().chain(path);
        let (carrier, protection) = carried.map(|carried| (carried.carrier, carried.protection)).unzip();
        let links = from.zip(path).enumerate().map(|(index, (from, to))| Link {
            from: from.clone(),
            to: to.clone(),
            source: told(index),
            carrier: carrier.clone().filter(|_| index == 0),
            protection: protection.clone().filter(|_| index == 0),
        });
        let relays = &path[..path.len().saturating_sub(1)];
        Self {
            path: Some(links.collect()),
            end_to_end: Some(false),
            readers: Readers {
                known: relays.iter().enumerate().map(|(index, relay)| Reader { instance: relay.clone(), source: told(index) }).collect(),
                others: if hub { Some(true) } else { relays.is_empty().then_some(false) },
            },
        }
    }

    /// A caller's connection to `own`, `via` the relay that delivered it if
    /// any. A relay does not say how the caller reached it, and an instance
    /// calling itself crosses no link.
    pub fn arriving(own: &Fingerprint, caller: &Fingerprint, via: Option<&Fingerprint>, carried: Option<Carried>) -> Self {
        let Some(relay) = via else {
            return if caller == own { Self::along(own, &[], None) } else { Self::along(own, slice::from_ref(caller), carried) };
        };
        let mut protection = Self::along(own, &[relay.clone(), caller.clone()], carried);
        if let Some(far) = protection.path.as_mut().and_then(|path| path.last_mut()) {
            far.source = Source::NotKnown;
        }
        protection
    }
}

impl Display for Source {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Observed => f.write_str("seen here"),
            Self::Told { by } => write!(f, "told by {}", by.0),
            Self::NotKnown => f.write_str("nobody said how these are joined"),
        }
    }
}

impl Display for Link {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{} to {}: ", self.from.0, self.to.0)?;
        match &self.carrier {
            Some(Carrier::Local) => f.write_str("a socket on this machine")?,
            Some(Carrier::Ssh) => f.write_str("ssh")?,
            Some(Carrier::Hub) => f.write_str("a hub")?,
            Some(Carrier::Other(other)) => f.write_str(other)?,
            None => f.write_str("carrier not known")?,
        }
        match &self.protection {
            Some(LinkProtection { encrypted: false, .. }) => f.write_str(", not encrypted")?,
            Some(LinkProtection { encrypted: true, host_key }) => match host_key {
                Some(HostKey::Pinned) => f.write_str(", encrypted, host key pinned")?,
                Some(HostKey::SshConfig) => f.write_str(", encrypted, host key as the SSH configuration accepts")?,
                Some(HostKey::Other(other)) => write!(f, ", encrypted, host key {other}")?,
                None => f.write_str(", encrypted")?,
            },
            None => f.write_str(", protection not known")?,
        }
        write!(f, " ({})", self.source)
    }
}

/// Every fact in one line, what is not known included.
impl Display for Protection {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.path.as_deref() {
            None => f.write_str("path not known; ")?,
            Some([]) => f.write_str("stays on this machine; ")?,
            Some(links) => links.iter().try_for_each(|link| write!(f, "{link}; "))?,
        }
        f.write_str(match self.end_to_end {
            Some(true) => "encrypted end to end; ",
            Some(false) => "not encrypted end to end; ",
            None => "end to end not known; ",
        })?;
        let Readers { known, others } = &self.readers;
        let known: Vec<_> = known.iter().map(|reader| format!("{} ({})", reader.instance.0, reader.source)).collect();
        match (known.is_empty(), others) {
            (true, Some(false)) => f.write_str("no instance between can read it"),
            (true, Some(true)) => f.write_str("something between can read it, such as a hub"),
            (true, None) => f.write_str("who between can read it is not known"),
            (false, Some(false)) => write!(f, "can be read by {}", known.join(", ")),
            (false, Some(true)) => write!(f, "can be read by {} and others", known.join(", ")),
            (false, None) => write!(f, "can be read by {}, others not known", known.join(", ")),
        }
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use serde_json::{from_value, json, to_value};

    use super::*;

    fn instance(name: impl ToString) -> Fingerprint {
        Fingerprint(name.to_string())
    }

    // Along any path: the links join end to end, only this instance's own link
    // is observed or says what carries it, every relay is a reader, and whether
    // there are more is known only with no relay.
    #[hegel::test]
    fn only_the_first_link_is_observed(tc: TestCase) {
        let own = instance("own");
        let hops = tc.draw(gs::integers::<usize>().max_value(8));
        let path: Vec<_> = (0..hops).map(instance).collect();
        let carried = tc.draw(gs::booleans()).then(|| Carried::ssh(HostKey::Pinned));
        let protection = Protection::along(&own, &path, carried.clone());
        let links = protection.path.clone().expect("a path");
        assert_eq!(links.iter().map(|link| link.to.clone()).collect::<Vec<_>>(), path);
        assert!(links.windows(2).all(|pair| pair[0].to == pair[1].from));
        for (index, link) in links.iter().enumerate() {
            let observed = index == 0;
            assert_eq!(link.source == Source::Observed, observed);
            assert_eq!(link.carrier.is_some(), observed && carried.is_some());
            assert_eq!(link.protection.is_some(), observed && carried.is_some());
        }
        let readers: Vec<_> = protection.readers.known.iter().map(|reader| reader.instance.clone()).collect();
        assert_eq!(readers, path[..hops.saturating_sub(1)]);
        assert_eq!(protection.readers.others, (hops < 2).then_some(false));
        assert_eq!(protection.end_to_end, Some(false));
        assert_eq!(from_value::<Protection>(to_value(&protection).expect("JSON")).expect("reads back"), protection);
    }

    // A caller through a relay: what lies between the two is not known.
    #[test]
    fn a_relayed_caller_has_an_unknown_far_stretch() {
        let (own, relay, caller) = (instance("own"), instance("relay"), instance("caller"));
        let links = Protection::arriving(&own, &caller, Some(&relay), Some(Carried::local())).path.expect("a path");
        assert_eq!((links[0].source.clone(), links[0].carrier.clone()), (Source::Observed, Some(Carrier::Local)));
        assert_eq!((links[1].source.clone(), links[1].carrier.clone()), (Source::NotKnown, None));
    }

    // Every unknown reads as not known, and what is known is all said.
    #[test]
    fn the_text_says_what_is_not_known() {
        assert_eq!(Protection::default().to_string(), "path not known; end to end not known; who between can read it is not known");
        let relayed = Protection::along(&instance("a"), &[instance("b"), instance("c")], Some(Carried::ssh(HostKey::Pinned)));
        assert_eq!(
            relayed.to_string(),
            "a to b: ssh, encrypted, host key pinned (seen here); b to c: carrier not known, protection not known (told by b); \
             not encrypted end to end; can be read by b (seen here), others not known"
        );
    }

    // A hub is no instance, so it is never named, and never left to be guessed.
    #[test]
    fn a_hub_is_said_to_be_a_possible_reader() {
        let own = instance("a");
        for path in [vec![instance("b")], vec![instance("b"), instance("c")]] {
            let protection = Protection::along(&own, &path, Some(Carried::hub()));
            assert_eq!((protection.end_to_end, protection.readers.others), (Some(false), Some(true)));
        }
        let arriving = Protection::arriving(&own, &instance("b"), None, Some(Carried::hub()));
        assert_eq!(
            arriving.to_string(),
            "a to b: a hub, not encrypted (seen here); not encrypted end to end; something between can read it, such as a hub"
        );
        assert_eq!(to_value(Carrier::Hub).expect("JSON"), json!("hub"));
    }

    // What a newer Tender says still reads: carriers, keys, sources and fields
    // this version does not know, and one that says nothing says nothing known.
    #[test]
    fn a_newer_tenders_facts_read() {
        let link = json!({
            "from": "a", "to": "b", "source": { "kind": "attested", "by": "c" }, "carrier": "iroh", "relayed": true,
            "protection": { "encrypted": true, "host_key": "certificate", "cipher": "x" },
        });
        let read: Protection = from_value(json!({ "path": [link], "end_to_end": true, "colour": 1 })).expect("reads");
        let link = &read.path.expect("a path")[0];
        assert_eq!(link.source, Source::NotKnown);
        assert_eq!(link.carrier, Some(Carrier::Other("iroh".into())));
        assert_eq!(link.protection.clone().expect("said").host_key, Some(HostKey::Other("certificate".into())));
        assert_eq!(from_value::<Protection>(json!({})).expect("reads"), Protection::default());
        assert_eq!(to_value(Carrier::Ssh).expect("JSON"), json!("ssh"));
    }
}
