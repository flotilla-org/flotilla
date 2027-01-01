//! The interfaces builds speak to each other over, and the range of versions each build speaks of
//! each. Two sides agree on the newest version both speak; with none in common they refuse,
//! naming both ranges. Raising an interface's `current` is a new version beside the old one;
//! raising its `oldest` retires shims that only the versions below it needed.

use std::{collections::BTreeMap, fmt, str::FromStr};

use rigging_old_names::{speaking, Since};
use serde::Serialize;

/// The versions one side speaks of an interface, `oldest` to `current` inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct VersionRange {
    pub oldest: u32,
    pub current: u32,
}

impl VersionRange {
    pub const fn new(oldest: u32, current: u32) -> Self {
        assert!(oldest <= current, "an interface's oldest version is at most its current one");
        Self { oldest, current }
    }
}

impl VersionRange {
    /// The range a Hello states. A Hello without `oldest_version` comes from a build before
    /// version ranges, which spoke only its `protocol_version` (shim `hello-without-oldest-version`).
    pub fn from_hello(protocol_version: u32, oldest_version: Option<u32>) -> Self {
        Self { oldest: oldest_version.unwrap_or(protocol_version), current: protocol_version }
    }
}

impl fmt::Display for VersionRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.oldest, self.current)
    }
}

impl FromStr for VersionRange {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let malformed = || format!("a version range is `oldest-current`, not {text:?}");
        let (oldest, current) = text.trim().split_once('-').ok_or_else(malformed)?;
        let oldest = oldest.parse().map_err(|_| malformed())?;
        let current = current.parse().map_err(|_| malformed())?;
        if oldest > current {
            return Err(malformed());
        }
        Ok(Self { oldest, current })
    }
}

/// The version resources are written at, `v` and the resource API's current version: the `vN` of
/// `flotilla.work/vN` in every path and `apiVersion`.
pub const RESOURCE_API_VERSION: &str = "v1";

const fn api_number(version: &str) -> u32 {
    let bytes = version.as_bytes();
    assert!(bytes.len() > 1 && bytes[0] == b'v', "a resource API version is v and a number");
    let mut number = 0;
    let mut index = 1;
    while index < bytes.len() {
        assert!(bytes[index].is_ascii_digit(), "a resource API version is v and a number");
        number = number * 10 + (bytes[index] - b'0') as u32;
        index += 1;
    }
    number
}

/// The resource API version a `group/vN` `apiVersion`, or a path's `vN` under `group`, states,
/// agreed with this build's range. Any other group, or no `vN`, is refused.
pub fn agree_api_version(stated: &str, group: &str) -> Result<u32, String> {
    let malformed = || format!("apiVersion: expected {group}/{RESOURCE_API_VERSION}, got {stated}");
    let version = stated.strip_prefix(group).and_then(|rest| rest.strip_prefix('/')).ok_or_else(malformed)?;
    let number = version.strip_prefix('v').and_then(|number| number.parse::<u32>().ok()).ok_or_else(malformed)?;
    Interface::ResourceApi
        .agree(VersionRange { oldest: number, current: number }, "this build", stated)
        .map_err(|refusal| refusal.to_string())
}

/// The version of [`Interface::Hosts`] from which a home's refusal of a command it cannot read says so
/// by its code, [`UNREADABLE_COMMAND`](crate::call::UNREADABLE_COMMAND).
pub const HOSTS_NAME_UNREADABLE: u32 = 26;

/// The version of [`Interface::Hosts`] from which a host says who a call is asked for by as
/// [`CommandCaller::by`](crate::CommandCaller).
pub const HOSTS_NAME_WHO_ASKED: u32 = 27;

/// The version of [`Interface::ClientSocket`] from which a daemon knows the query
/// [`FleetHosts`](crate::QueryId::FleetHosts). An older one cannot read a request that names it.
pub const CLIENT_READS_FLEET_HOSTS: u32 = 24;

/// The versions from which the commands and verbs that settle a promise and resolve a stall have
/// those names.
pub const SETTLE_AND_RESOLVE: Since = &[("client", 25), ("hosts", 28), ("vessel", 24)];

/// The versions from which the `convoys` table has no columns about the record that held a standing
/// role before its convoy did.
pub const CONVOY_ENSURE_GONE: Since = &[("client", 25), ("vessel", 24)];

/// An interface between builds. Each declares its range here, and nowhere else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    /// A client (the CLI, the TUI, a surface) on a daemon's main socket.
    ClientSocket,
    /// Host to host: the front door, its command call and replication through it.
    Hosts,
    /// The CLI pushed into a vessel, and the agent hooks it runs, on the vessel's environment socket.
    Vessel,
    /// The tables and resource HTTP API; its version is the `vN` of `flotilla.work/vN`.
    ResourceApi,
}

impl Interface {
    pub const ALL: [Interface; 4] = [Interface::ClientSocket, Interface::Hosts, Interface::Vessel, Interface::ResourceApi];

    /// The versions this build speaks of the interface.
    pub const fn range(self) -> VersionRange {
        match self {
            Interface::ClientSocket => VersionRange::new(23, 25),
            // The first versions whose builds read an artifact's address ending `about:<subject>`,
            // which this build writes.
            Interface::Hosts => VersionRange::new(25, 28),
            Interface::Vessel => VersionRange::new(23, 24),
            Interface::ResourceApi => VersionRange::new(1, api_number(RESOURCE_API_VERSION)),
        }
    }

    /// The short name `--version` and refusals use.
    pub const fn name(self) -> &'static str {
        match self {
            Interface::ClientSocket => "client",
            Interface::Hosts => "hosts",
            Interface::Vessel => "vessel",
            Interface::ResourceApi => "api",
        }
    }

    /// The newest version this build and a side speaking `theirs` both speak. `us` and `them`
    /// name the two sides in the refusal.
    pub fn agree(self, theirs: VersionRange, us: &str, them: &str) -> Result<u32, Disagreement> {
        Versions::BUILD.agree(self, theirs, us, them)
    }

    /// Runs `write`, in which what was renamed is written under the name a side speaking `version`
    /// of this interface knows.
    pub fn speaking<R>(self, version: u32, write: impl FnOnce() -> R) -> R {
        speaking(self.name(), version, write)
    }

    /// The range of this interface among `ranges` as [`ranges`] writes them, if it is stated there.
    pub fn stated_in(self, ranges: &str) -> Option<VersionRange> {
        ranges.split(',').filter_map(|range| range.trim().split_once('=')).find(|(name, _)| *name == self.name())?.1.parse().ok()
    }
}

/// The HTTP header a request states the versions it speaks in: a host its range of the interface it
/// calls in, as `oldest-current`; a caller of a verb or a table every range of its build, as
/// [`ranges`] writes them, for the one program calls both from a vessel and from its host.
pub const HEADER: &str = "flotilla-versions";

/// The versions one side speaks of every interface: a build's own, or those of a side that stands
/// in for another build's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Versions([VersionRange; Interface::ALL.len()]);

impl Versions {
    /// What this build speaks.
    pub const BUILD: Self = {
        let mut ranges = [VersionRange::new(0, 0); Interface::ALL.len()];
        let mut at = 0;
        while at < ranges.len() {
            ranges[Interface::ALL[at] as usize] = Interface::ALL[at].range();
            at += 1;
        }
        Self(ranges)
    };

    /// These, with `range` for `interface`.
    pub const fn with(mut self, interface: Interface, range: VersionRange) -> Self {
        self.0[interface as usize] = range;
        self
    }

    /// Each range by its interface's name, as the HTTP API's hello states them.
    pub fn by_name(&self) -> BTreeMap<&'static str, VersionRange> {
        Interface::ALL.iter().map(|interface| (interface.name(), self.range(*interface))).collect()
    }

    pub const fn range(&self, interface: Interface) -> VersionRange {
        self.0[interface as usize]
    }

    /// The newest version of `interface` that this side and one speaking `theirs` both speak. `us`
    /// and `them` name the two sides in the refusal.
    pub fn agree(&self, interface: Interface, theirs: VersionRange, us: &str, them: &str) -> Result<u32, Disagreement> {
        let ours = self.range(interface);
        let newest = ours.current.min(theirs.current);
        if newest >= ours.oldest.max(theirs.oldest) {
            return Ok(newest);
        }
        Err(Disagreement { interface, ours, theirs, us: us.to_owned(), them: them.to_owned() })
    }

    /// The newest version this side and a request stating `stated` in [`HEADER`] both speak.
    /// A request stating no range is refused: nothing says which versions it speaks.
    pub fn agree_header(&self, interface: Interface, stated: Option<&str>, us: &str, them: &str) -> Result<u32, String> {
        let stated = stated.ok_or_else(|| format!("{them} states no {} interface version range ({HEADER})", interface.name()))?;
        let theirs = stated.parse::<VersionRange>().map_err(|error| format!("{them}'s {HEADER}: {error}"))?;
        self.agree(interface, theirs, us, them).map_err(|refusal| refusal.to_string())
    }
}

/// Every interface's range, as `--version` reports them: `client=22-22, hosts=22-22, ...`.
impl fmt::Display for Versions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (at, interface) in Interface::ALL.into_iter().enumerate() {
            write!(f, "{}{}={}", if at == 0 { "" } else { ", " }, interface.name(), self.range(interface))?;
        }
        Ok(())
    }
}

/// Every interface's range by name, as the HTTP API's root document states them.
pub fn all() -> BTreeMap<&'static str, VersionRange> {
    Versions::BUILD.by_name()
}

/// Every interface's range this build speaks, as [`Versions`] writes them.
pub fn ranges() -> String {
    Versions::BUILD.to_string()
}

/// Two sides of an interface speak no version in common.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disagreement {
    pub interface: Interface,
    pub ours: VersionRange,
    pub theirs: VersionRange,
    pub us: String,
    pub them: String,
}

impl fmt::Display for Disagreement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let older = if self.ours.current < self.theirs.oldest { &self.us } else { &self.them };
        write!(
            f,
            "{} interface version mismatch: {} speaks {}, {} speaks {}; {older} is too old",
            self.interface.name(),
            self.us,
            self.ours,
            self.them,
            self.theirs
        )
    }
}

impl std::error::Error for Disagreement {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stated_range_is_read_back_by_its_interface_name() {
        for interface in Interface::ALL {
            assert_eq!(interface.stated_in(&ranges()), Some(interface.range()));
        }
        assert_eq!(Interface::Hosts.stated_in("client=22-22, hosts=21-23"), Some(VersionRange::new(21, 23)));
        assert_eq!(Interface::Hosts.stated_in("client=22-22"), None);
    }

    // A build that writes `about:` links with the first that reads it, and refuses the ones
    // before, which would not read an address it sent: the ranges are those each build stated.
    #[test]
    fn a_build_that_cannot_read_about_is_refused() {
        for (interface, first_to_read, before) in [
            (Interface::Hosts, VersionRange::new(23, 25), VersionRange::new(23, 24)),
            (Interface::Vessel, VersionRange::new(22, 23), VersionRange::new(22, 22)),
        ] {
            assert_eq!(interface.agree(first_to_read, "this build", "the first to read it"), Ok(first_to_read.current));
            let refusal = interface.agree(before, "this build", "the one before").expect_err("too old").to_string();
            assert!(refusal.ends_with("the one before is too old"), "{refusal}");
        }
    }
}
