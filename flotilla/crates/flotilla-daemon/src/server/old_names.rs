//! Which old names this daemon still reads, and who needs each (`flotilla fleet old-names`). A name
//! is needed by every host, vessel and client installed with the fleet whose versions are from
//! before the name it has now, and by each of them that has not said what it speaks.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use chrono::{DateTime, Utc};
use flotilla_core::{
    in_process::sides_heard::{Heard, Side},
    owner_calls::Called,
};
use flotilla_projections::ports::LifecycleReads;
use flotilla_protocol::{
    call::CommandCall,
    old_names::{OldNameRow, OldNameSide, OldNamesResponse},
    versions::{Interface, VersionRange},
    Command, CommandAction, CommandValue,
};
use flotilla_resources::{crew_sessions, host_direct_environment_name, Host, ResourceProvenance};
use flotilla_schema::shape::Shaped;
use rigging_old_names::{needed_by, OldName, Since};

use super::remote_commands::RemoteCommandRouter;

/// How long the other homes have, together, to say who needs the old names there.
const WITHIN: Duration = Duration::from_secs(3);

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

fn row(name: &OldName, sides: &[Known]) -> OldNameRow {
    OldNameRow {
        kind: name.kind.to_string(),
        of: name.of.clone(),
        name: name.name.to_owned(),
        now: name.now.clone(),
        since: name.since.iter().map(|(interface, version)| ((*interface).to_owned(), *version)).collect(),
        uses: name.uses(),
        needed_by: sides.iter().filter(|side| side.needs(name.since)).map(|side| side.side.clone()).collect(),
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

/// The vessels and clients of a home that did not say who they are.
fn unanswered(host: &str, why: &str) -> Vec<Known> {
    let side = OldNameSide {
        side: "vessels and clients".into(),
        name: format!("those of {host}"),
        host: Some(host.to_owned()),
        speaks: None,
        heard_at: None,
        why: Some(why.to_owned()),
    };
    [Interface::Vessel, Interface::ClientSocket].map(|interface| Known { interface, speaks: None, side: side.clone() }).into()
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

    /// The other homes of the fleet, and every host with the versions its record states.
    async fn hosts(&self) -> Result<(Vec<String>, Vec<Known>), String> {
        let namespace = self.daemon().provisioning_namespace().await;
        let records = self.daemon().resource_reads().listed::<Host>().sources(&namespace).await.map_err(|error| error.to_string())?;
        let mut homes = Vec::new();
        let mut hosts = Vec::new();
        for record in records.into_iter().filter(|record| record.object.spec.connection.is_daemon()) {
            if let ResourceProvenance::Replica { origin_root, .. } = &record.provenance {
                homes.push(origin_root.to_string());
            }
            let stated = record.object.status.as_ref().and_then(|status| status.interface_versions.as_deref());
            let speaks = stated.and_then(|stated| Interface::Hosts.stated_in(stated));
            hosts.push(Known {
                interface: Interface::Hosts,
                speaks,
                side: OldNameSide {
                    side: "host".into(),
                    name: record.object.spec.display_name.clone(),
                    host: None,
                    speaks: speaks.map(|range| range.to_string()),
                    heard_at: None,
                    why: speaks.is_none().then(|| "its record states no version".to_owned()),
                },
            });
        }
        Ok((homes, hosts))
    }

    /// The old names this daemon reads, with who needs them here, and every host of the fleet that does.
    async fn old_names_here(&self, hosts: &[Known], more: Vec<Known>) -> Result<OldNamesResponse, String> {
        let daemon = self.daemon();
        let (heard, host) = (daemon.sides_heard(), daemon.local_host_id());
        let running = running(daemon.lifecycle_reads().as_ref(), host.as_ref().map(|host| host.as_str()), heard.since)?;
        let (here, outside) = of_this_host(daemon.host_name().as_str(), &running, &heard.all());
        let names = self.old_names_read().await?;
        let rows = names.iter().map(|name| {
            let mut row = row(name, hosts);
            for side in here.iter().chain(&more).filter(|side| side.needs(name.since)).map(|side| &side.side) {
                if !row.needed_by.contains(side) {
                    row.needed_by.push(side.clone());
                }
            }
            row
        });
        Ok(OldNamesResponse { names: rows.collect(), outside })
    }

    /// This home's own part, for another home's listing: no other home is asked.
    pub(super) async fn own_old_names(&self) -> CommandValue {
        let own = async {
            let (_, hosts) = self.hosts().await?;
            self.old_names_here(&hosts, Vec::new()).await
        };
        own.await.map_or_else(|message| CommandValue::Error { message }, |own| CommandValue::OldNames(Box::new(own)))
    }

    /// The fleet's old names. Each other home is asked about its own vessels and clients, all at once
    /// and within one limit; those of one that gives no answer count as needing every name.
    pub(super) async fn old_names(&self) -> Result<OldNamesResponse, String> {
        let (homes, hosts) = self.hosts().await?;
        let deadline = tokio::time::Instant::now() + WITHIN;
        let asked = homes.into_iter().map(|home| async move {
            let (answer, host) = tokio::join!(
                tokio::time::timeout_at(deadline, self.old_names_of(&home)),
                tokio::time::timeout_at(deadline, self.daemon().home_named(&home)),
            );
            let late = |_| Err(format!("its host gave no answer within {} seconds", WITHIN.as_secs()));
            answer.unwrap_or_else(late).map_err(|why| unanswered(&host.unwrap_or_else(|_| home.clone()), &why))
        });
        let (mut answers, mut silent) = (Vec::new(), Vec::new());
        for answer in futures::future::join_all(asked).await {
            match answer {
                Ok(answer) => answers.push(answer),
                Err(sides) => silent.extend(sides),
            }
        }
        let mut all = self.old_names_here(&hosts, silent).await?;
        answers.into_iter().for_each(|answer| all.with(answer));
        Ok(all)
    }

    async fn old_names_of(&self, home: &str) -> Result<OldNamesResponse, String> {
        let command = Command::builder().action(CommandAction::QueryOldNames {}).build();
        let calls = self.daemon().owner_calls().map_err(|error| format!("its host was not asked: {error}"))?;
        match calls.call(home, CommandCall { command, on_behalf_of: None }, &mut |_| {}).await {
            Called::Answered(value, _) => match *value {
                CommandValue::OldNames(names) => Ok(*names),
                CommandValue::Error { message } => Err(format!("its host could not say: {message}")),
                value => Err(format!("its host answered something else: {value:?}")),
            },
            Called::Refused(reason) => Err(format!("its host refused to say: {reason}")),
            Called::Incompatible(reason) | Called::Unreachable(reason) | Called::Unheard(reason) | Called::Lost(reason) => {
                Err(format!("its host did not say: {reason}"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rigging_old_names::Kind;

    use super::*;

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
}
