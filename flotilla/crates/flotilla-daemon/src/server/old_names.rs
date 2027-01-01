//! Which old names this daemon still reads, and who needs each (`flotilla fleet old-names`). A name
//! is needed by every host, vessel and client installed with the fleet whose versions are from
//! before the name it has now, and by each of them that has not said what it speaks.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use flotilla_core::in_process::sides_heard::{Heard, Side};
use flotilla_projections::ports::LifecycleReads;
use flotilla_protocol::{
    old_names::{OldNameRow, OldNameSide, OldNamesResponse},
    versions::{Interface, VersionRange},
    CommandAction, CommandValue,
};
use flotilla_resources::{crew_sessions, host_direct_environment_name, Host, ResourceProvenance};
use flotilla_schema::shape::Shaped;
use rigging_old_names::{needed_by, OldName, Since};

use super::remote_commands::RemoteCommandRouter;
use crate::fleet_members::FleetMembers;

/// The old names of the verbs and tables a daemon serves. Blocking.
pub(in crate::server) type Served = Arc<dyn Fn() -> Result<Vec<OldName>, String> + Send + Sync>;

/// The old names read in commands and their answers.
pub(in crate::server) fn in_commands() -> Vec<OldName> {
    let mut names = CommandAction::SHAPE.old_names();
    names.extend(CommandValue::SHAPE.old_names());
    names
}

/// A side, and the versions of the interface it calls in that it states, if it does.
struct Known {
    interface: Interface,
    speaks: Option<VersionRange>,
    side: OldNameSide,
}

impl Known {
    fn needs(&self, since: Since) -> bool {
        match self.speaks {
            Some(range) => needed_by(since, self.interface.name(), range.current),
            None => since.iter().any(|(interface, _)| *interface == self.interface.name()),
        }
    }
}

fn heard_side(side: &str, name: &str, host: &str, heard: Option<&Heard>, silent: &str) -> OldNameSide {
    let speaks = heard.and_then(|heard| heard.speaks);
    OldNameSide {
        side: side.into(),
        name: name.to_owned(),
        host: Some(host.to_owned()),
        speaks: speaks.map(|range| range.to_string()),
        heard_at: heard.map(|heard| heard.at),
        why: speaks.is_none().then(|| if heard.is_some() { "it states no version".to_owned() } else { silent.to_owned() }),
    }
}

/// Where crews run now: the vessels, and whether a crew of each, or of the host itself, started before
/// this daemon did. Such a crew may still run the programs of the build before, whatever newer ones
/// beside it say, until it ends.
#[derive(Default)]
struct Running {
    vessels: BTreeMap<String, bool>,
    earlier_on_the_host: bool,
}

/// The vessels, and the clients a fleet update replaces, as `heard`; and the clients it does not
/// reach. A vessel that is gone needs nothing, whatever it said.
fn of_this_host(host: &str, running: &Running, heard: &BTreeMap<Side, Heard>) -> (Vec<Known>, Vec<OldNameSide>) {
    const EARLIER: &str = "a crew there started before the daemon did, and may run older programs";
    let mut known = Vec::new();
    for (vessel, earlier) in &running.vessels {
        let heard = heard.get(&Side::Vessel(vessel.clone()));
        let mut side = Known {
            interface: Interface::Vessel,
            speaks: heard.and_then(|heard| heard.speaks),
            side: heard_side("vessel", vessel, host, heard, "it has not called since the daemon started"),
        };
        if *earlier {
            side.speaks = None;
            side.side.why = Some(EARLIER.to_owned());
        }
        known.push(side);
    }
    if running.earlier_on_the_host {
        let side = heard_side("client", "crews on the host itself", host, None, EARLIER);
        known.push(Known { interface: Interface::ClientSocket, speaks: None, side });
    }
    let mut outside = Vec::new();
    for (side, heard) in heard {
        match side {
            Side::Vessel(_) => {}
            Side::Client(name) => known.push(Known {
                interface: Interface::ClientSocket,
                speaks: heard.speaks,
                side: heard_side("client", name, host, Some(heard), ""),
            }),
            Side::Outside(name) => outside.push(heard_side("client", name, host, Some(heard), "")),
        }
    }
    (known, outside)
}

fn row<'a>(name: &OldName, sides: impl IntoIterator<Item = &'a Known>) -> OldNameRow {
    let mut needed_by: Vec<OldNameSide> = Vec::new();
    for known in sides.into_iter().filter(|known| known.needs(name.since)) {
        // A side known on two interfaces is one side.
        if !needed_by.contains(&known.side) {
            needed_by.push(known.side.clone());
        }
    }
    OldNameRow {
        kind: name.kind.to_string(),
        of: name.of.clone(),
        name: name.name.to_owned(),
        now: name.now.clone(),
        since: name.since.iter().map(|(interface, version)| ((*interface).to_owned(), *version)).collect(),
        uses: name.uses(),
        needed_by,
    }
}

/// Where this home's crews run, its daemon having started at `since`. A crew on the host itself uses
/// the host's own programs, which are its clients.
fn running(reads: &dyn LifecycleReads, host: Option<&str>, since: DateTime<Utc>) -> Result<Running, String> {
    let itself = host.map(host_direct_environment_name);
    let mut running = Running::default();
    for launch in crew_sessions::live_launches(reads)?.into_iter().filter(|launch| launch.is_agent()) {
        let Some(started) = launch.started_at() else { continue };
        let earlier = if itself.as_deref() == Some(launch.environment()) {
            &mut running.earlier_on_the_host
        } else {
            running.vessels.entry(launch.environment().to_owned()).or_default()
        };
        *earlier |= started < since;
    }
    Ok(running)
}

/// A side of `side`'s kind that nothing was heard from, on each of `interfaces`: it needs every name there.
fn unheard(interfaces: &[Interface], side: &str, name: String, host: Option<&str>, why: &str) -> Vec<Known> {
    let side =
        OldNameSide { side: side.into(), name, host: host.map(str::to_owned), speaks: None, heard_at: None, why: Some(why.to_owned()) };
    interfaces.iter().map(|interface| Known { interface: *interface, speaks: None, side: side.clone() }).collect()
}

/// The hosts of the fleet, as far as this one has heard of them.
struct Fleet {
    /// Every other home heard of: by its host's record, in the fleet's list, or by being followed.
    homes: BTreeSet<String>,
    /// The homes whose host's record is here.
    recorded: BTreeSet<String>,
    /// This host, and each whose record is here, with the versions that states.
    hosts: Vec<Known>,
}

impl RemoteCommandRouter {
    /// What this daemon reads by an old name.
    async fn old_names_read(&self) -> Result<Vec<OldName>, String> {
        let served = self.served_old_names().ok_or("this daemon serves no verbs or tables yet")?;
        let served = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || served())).await;
        let mut names = in_commands();
        names.extend(served.map_err(|error| error.to_string())??);
        Ok(names)
    }

    async fn fleet(&self) -> Result<Fleet, String> {
        let daemon = self.daemon();
        let host = |name: String, speaks: Option<VersionRange>| Known {
            interface: Interface::Hosts,
            speaks,
            side: OldNameSide {
                side: "host".into(),
                name,
                host: None,
                speaks: speaks.map(|range| range.to_string()),
                heard_at: None,
                why: speaks.is_none().then(|| "its record states no version".to_owned()),
            },
        };
        let mut hosts = vec![host(daemon.host_name().to_string(), Some(daemon.versions().range(Interface::Hosts)))];
        let mut recorded = BTreeSet::new();
        let namespace = daemon.provisioning_namespace().await;
        let records = daemon.resource_reads().listed::<Host>().sources(&namespace).await.map_err(|error| error.to_string())?;
        for record in records.into_iter().filter(|record| record.object.spec.connection.is_daemon()) {
            let ResourceProvenance::Replica { origin_root, .. } = &record.provenance else { continue };
            recorded.insert(origin_root.to_string());
            let stated = record.object.status.as_ref().and_then(|status| status.interface_versions.as_deref());
            hosts.push(host(record.object.spec.display_name.clone(), stated.and_then(|stated| Interface::Hosts.stated_in(stated))));
        }
        let mut homes = recorded.clone();
        homes.extend(daemon.fleet_homes().borrow().iter().flatten().cloned());
        homes.extend(daemon.followed_homes().iter().map(ToString::to_string));
        homes.remove(daemon.node_id().as_str());
        Ok(Fleet { homes, recorded, hosts })
    }

    /// Why this host may not have heard of every home of its fleet, if it may not.
    async fn homes_unknown(&self) -> Option<&'static str> {
        let daemon = self.daemon();
        let designation = FleetMembers::new(Arc::clone(daemon)).designation().await;
        let listed = designation.ok().and_then(Result::ok).map_or_else(Vec::new, |designation| designation.homes);
        let own = daemon.own_instance();
        if !listed.is_empty() && listed.iter().all(|home| Some(home) == own.as_ref()) {
            return None;
        }
        // The homes are told after the list changes, so fewer than it has are those of an earlier one.
        match &*daemon.fleet_homes().borrow() {
            Some(homes) if homes.len() >= listed.len() => None,
            None if listed.is_empty() => Some("this host holds no list of its fleet's homes"),
            _ => Some("this host has not yet heard from every home its fleet lists"),
        }
    }

    /// The old names this daemon reads, with who needs them here, and every host of the fleet that does.
    async fn old_names_here(&self, hosts: &[Known], more: Vec<Known>) -> Result<OldNamesResponse, String> {
        let daemon = self.daemon();
        let (heard, host) = (daemon.sides_heard(), daemon.local_host_id());
        let running = running(daemon.lifecycle_reads().as_ref(), host.as_ref().map(|host| host.as_str()), heard.since)?;
        let (here, outside) = of_this_host(daemon.host_name().as_str(), &running, &heard.all());
        let names = self.old_names_read().await?;
        let rows = names.iter().map(|name| row(name, hosts.iter().chain(&here).chain(&more)));
        Ok(OldNamesResponse { names: rows.collect(), outside })
    }

    /// This home's own part, for another home's listing: no other home is asked.
    pub(super) async fn own_old_names(&self) -> CommandValue {
        let own = async {
            let fleet = self.fleet().await?;
            self.old_names_here(&fleet.hosts, Vec::new()).await
        };
        own.await.map_or_else(|message| CommandValue::Error { message }, |own| CommandValue::OldNames(Box::new(own)))
    }

    /// The fleet's old names. Each other home is asked about its own vessels and clients, all at once
    /// and within one limit. What was not heard from counts as needing every name: the vessels and
    /// clients of a home that gives no answer, its host too while its record is not here, and the
    /// hosts of the fleet while this one does not know them all.
    pub(super) async fn old_names(&self) -> Result<OldNamesResponse, String> {
        // Asked before the homes are read: one that becomes known between the two is then read.
        let unknown = self.homes_unknown().await;
        let Fleet { homes, recorded, mut hosts } = self.fleet().await?;
        let read = |value| match value {
            CommandValue::OldNames(names) => Ok(*names),
            value => Err(value),
        };
        let (mut answers, mut silent) = (Vec::new(), Vec::new());
        for (home, answer) in self.ask_homes(homes, &CommandAction::QueryOldNames {}, read).await {
            match answer {
                Ok(answer) => answers.push(answer),
                Err((host, why)) => {
                    if !recorded.contains(&home) {
                        hosts.extend(unheard(&[Interface::Hosts], "host", host.clone(), None, &format!("it {why}")));
                    }
                    let theirs = [Interface::Vessel, Interface::ClientSocket];
                    silent.extend(unheard(
                        &theirs,
                        "vessels and clients",
                        format!("those of {host}"),
                        Some(&host),
                        &format!("its host {why}"),
                    ));
                }
            }
        }
        if let Some(why) = unknown {
            hosts.extend(unheard(
                &[Interface::Hosts, Interface::Vessel, Interface::ClientSocket],
                "hosts",
                "of the fleet".into(),
                None,
                why,
            ));
        }
        let mut all = self.old_names_here(&hosts, silent).await?;
        answers.into_iter().for_each(|answer| all.with(answer));
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use rigging_old_names::Kind;

    use super::*;
    use crate::server::tests::{empty_daemon, empty_remote_command_router};

    // Behaviour (#6004): a name is held up by each running vessel and each of the fleet's own clients
    // that speaks a version from before its new name, or has not said, or runs a crew from before the
    // daemon started, whatever a newer program beside it said; not by a vessel that is gone,
    // by one that is up to date, or by a client no fleet update reaches, which is told apart.
    #[test]
    fn a_name_is_held_up_by_the_vessels_and_clients_that_know_no_other() {
        let at = chrono::DateTime::from_timestamp(0, 0).expect("a time");
        let speaks = |current| Heard { speaks: Some(VersionRange::new(1, current)), at };
        let vessel = |name: &str| Side::Vessel(name.to_owned());
        let heard = BTreeMap::from([
            (vessel("old"), speaks(4)),
            (vessel("current"), speaks(5)),
            (vessel("mixed"), speaks(5)),
            (vessel("gone"), speaks(4)),
            (Side::Client("build old".into()), speaks(8)),
            (Side::Client("build current".into()), speaks(9)),
            (Side::Outside("a browser".into()), Heard { speaks: None, at }),
        ]);
        let vessels = [("old", false), ("current", false), ("mixed", true), ("silent", false)];
        let running = Running { vessels: vessels.map(|(name, earlier)| (name.to_owned(), earlier)).into(), earlier_on_the_host: true };
        let (known, outside) = of_this_host("here", &running, &heard);
        let name = |since| OldName { kind: Kind::Verb, of: String::new(), name: "was", now: Some("is".into()), since };
        let needed_by = |since| row(&name(since), &known).needed_by.into_iter().map(|side| side.name).collect::<Vec<_>>();
        assert_eq!(needed_by(&[("vessel", 5), ("client", 9)]), ["mixed", "old", "silent", "crews on the host itself", "build old"]);
        assert_eq!(needed_by(&[("client", 9)]), ["crews on the host itself", "build old"]);
        assert!(needed_by(&[("hosts", 9)]).is_empty());
        assert_eq!(outside.into_iter().map(|side| side.name).collect::<Vec<_>>(), ["a browser"]);
    }

    // Behaviour (#6004): a host that has not heard who all the fleet's homes are, or holds no record
    // of one yet, says so of every name. Only homes that are known and heard from leave a name free.
    #[tokio::test]
    async fn a_home_nothing_is_known_of_holds_every_name_up() {
        let (_directory, daemon) = empty_daemon().await;
        let router = empty_remote_command_router(&daemon);
        router.serves(Arc::new(|| Ok(Vec::new())));
        let needed_by = async || {
            let names = router.old_names().await.expect("the old names").names;
            let row = names.into_iter().find(|row| row.name == "convoy_promise_verdict").expect("the name");
            row.needed_by.into_iter().map(|side| format!("{} {}", side.side, side.name)).collect::<Vec<_>>()
        };
        let here = daemon.node_id().to_string();
        assert_eq!(needed_by().await, ["hosts of the fleet"]);
        daemon.set_fleet_homes(Some([here.clone(), "there".to_owned()].into()));
        assert_eq!(needed_by().await, ["host there", "vessels and clients those of there"]);
        daemon.set_fleet_homes(Some([here].into()));
        assert!(needed_by().await.is_empty());
    }
}
