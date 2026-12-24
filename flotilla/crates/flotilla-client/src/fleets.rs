//! The fleets this machine can use, and the one a command acts on when no daemon is named to it:
//! the front doors its Tender holds Bindings for, and its own flotillad's. Nothing here is
//! remembered but the default a person sets.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

use fleet_doors::{choose, doors, fleets, front_door_publication_name, to_ask, Door, Fleet, Unchosen};
use flotilla_config::ConfigStore;
use flotilla_paths::path_policy::daemon_socket_path;
use flotilla_resources::{FleetDesignationSpec, FLEET_DESIGNATION_NAME};
use rigging_process::EnvVars;
use rigging_stream::local;
use tender_client::TenderControl;
use tender_types::{
    paths::{control_socket, runtime_dir},
    Fingerprint, PublicationId, Scope,
};

use crate::{
    resource::{ResourceClient, ResourceGetRequest},
    DaemonEndpoint, SocketDaemon,
};

/// How long a home may take to say which homes its fleet lists. One that does not is not taken
/// to be of another's fleet.
const HOME_ANSWERS: Duration = Duration::from_secs(5);

/// What this machine's own flotillad is called while its `daemon.toml` names no fleet.
const UNNAMED: &str = "here";

/// The fleets this machine can use, and the default its person set.
pub struct Fleets {
    pub fleets: Vec<Fleet>,
    pub default: Option<String>,
}

/// The daemon a command acts on.
pub struct Found {
    pub endpoint: DaemonEndpoint,
    /// The fleet's label, when this machine can use more than one.
    pub among_several: Option<String>,
}

/// Whether the environment itself says which daemon to use: `FLOTILLA_DAEMON`, or the socket a
/// crew's launch or a vessel names.
pub fn environment_names_a_daemon(env: &dyn EnvVars) -> bool {
    ["FLOTILLA_DAEMON", "FLOTILLA_DAEMON_SOCKET", "FLOTILLA_CONTAINED_HOST_DAEMON"]
        .iter()
        .any(|name| env.get(name).is_some_and(|value| !value.is_empty()))
}

impl Fleets {
    /// Asks this machine's Tender for its front doors and, where names alone do not tell the fleets
    /// apart, their homes. The person's configuration is in `config_dir`.
    pub async fn ask(config_dir: &Path, env: &dyn EnvVars) -> Result<Self, String> {
        let config = ConfigStore::with_base(config_dir);
        let default = config.load_config().fleet;
        let (this, mut found) = match runtime_dir(env) {
            Ok(runtime) if local::connect(&control_socket(&runtime)).await.is_ok() => {
                let silent = |error: &dyn std::fmt::Display| {
                    format!("this machine's Tender did not say which fleets it reaches: {error}. Name a daemon with --daemon")
                };
                let control = TenderControl::open(&runtime).map_err(|error| silent(&error))?;
                let diagnostics = control.diagnostics().await.map_err(|error| silent(&error))?;
                let bindings = control.bindings().await.map_err(|error| silent(&error))?;
                let found = doors(&diagnostics, &bindings);
                (diagnostics.instance.fingerprint, found)
            }
            _ => (Fingerprint(UNNAMED.to_owned()), Vec::new()),
        };
        // This machine's own flotillad is one of them even while it publishes no door: a command
        // must not go to another fleet because the one here is down.
        let socket = daemon_socket_path(config_dir);
        let answers = local::connect(&socket).await.is_ok();
        for (_, door) in found.iter_mut().filter(|(_, door)| door.own) {
            door.reachable = answers;
        }
        let named = config.load_daemon_config().ok().and_then(|daemon| daemon.fleet);
        if (answers || named.is_some()) && !found.iter().any(|(_, door)| door.own) {
            let fleet = named.unwrap_or_else(|| UNNAMED.to_owned());
            let publication = PublicationId { scope: Scope::instance(&this), name: front_door_publication_name(&fleet, UNNAMED) };
            let own = Door { publication, instance: this, machine: UNNAMED.to_owned(), own: true, reachable: answers };
            found.push((fleet, own));
        }
        let mut homes = BTreeMap::new();
        let mut asked: Vec<_> = to_ask(&found).into_iter().cloned().collect();
        asked.sort_by_key(|door| !door.own);
        for door in asked {
            let grouped = fleets(found.clone(), &homes);
            let of = grouped.iter().find(|fleet| fleet.doors.contains(&door)).map(|fleet| &fleet.name);
            if grouped.iter().filter(|fleet| Some(&fleet.name) == of).count() == 1 {
                continue;
            }
            let answer = tokio::time::timeout(HOME_ANSWERS, listed_homes(endpoint(&door, config_dir, env)?)).await;
            match answer.unwrap_or_else(|_| Err("no answer in time".to_owned())) {
                Ok(listed) => {
                    homes.insert(door.instance, listed);
                }
                Err(error) => tracing::warn!(door = %door.publication, %error, "a home did not say which homes its fleet lists"),
            }
        }
        Ok(Self { fleets: fleets(found, &homes), default })
    }

    /// The fleet a command acts on: `asked`, else the default, else the only one. `None` when there
    /// is none to use.
    pub fn choose(&self, asked: Option<&str>) -> Result<Option<&Fleet>, String> {
        let wanted = asked.or(self.default.as_deref());
        let what = match (asked, wanted) {
            (Some(name), _) => format!("the fleet {name}"),
            (None, Some(name)) => format!("the default fleet {name} (`flotilla fleet use`)"),
            (None, None) => String::new(),
        };
        let how = "Name one with --fleet <name>, or set a default with `flotilla fleet use <name>`";
        match choose(&self.fleets, wanted) {
            Ok(fleet) => Ok(Some(fleet)),
            Err(Unchosen::NoFleet) => Ok(None),
            Err(Unchosen::Several) => {
                Err(format!("this machine can use several fleets, and none is chosen:\n{}\n{how}", self.lines(&self.fleets)))
            }
            Err(Unchosen::Unknown) if self.fleets.is_empty() => {
                Err(format!("{what} is not one this machine can use: its Tender holds no fleet's front door, and no flotillad runs here"))
            }
            Err(Unchosen::Unknown) => {
                Err(format!("{what} is not one this machine can use. It can use:\n{}\n{how}", self.lines(&self.fleets)))
            }
            Err(Unchosen::Ambiguous(labels)) => {
                let named: Vec<_> = self.fleets.iter().filter(|fleet| labels.contains(&fleet.label)).collect();
                Err(format!("{what} may be any of these:\n{}\n{how}", self.lines(named)))
            }
        }
    }

    /// One line for each of `fleets`: the default marked, its label and its homes.
    pub fn lines<'a>(&self, fleets: impl IntoIterator<Item = &'a Fleet>) -> String {
        let line = |fleet: &Fleet| {
            let mark = if self.is_default(fleet) { "*" } else { " " };
            let home = |door: &Door| if door.reachable { door.machine.clone() } else { format!("{} (not reachable)", door.machine) };
            format!("{mark} {}: {}", fleet.label, fleet.doors.iter().map(home).collect::<Vec<_>>().join(", "))
        };
        fleets.into_iter().map(line).collect::<Vec<_>>().join("\n")
    }

    /// Whether `fleet` is the one the person's default names.
    pub fn is_default(&self, fleet: &Fleet) -> bool {
        self.default.as_deref().is_some_and(|default| choose(&self.fleets, Some(default)) == Ok(fleet))
    }
}

/// The daemon of the fleet `asked`, or of the one [`Fleets::choose`] finds. With no fleet at all it
/// is this machine's own, which says what to do when there is none.
pub async fn find(asked: Option<&str>, config_dir: &Path, env: &dyn EnvVars) -> Result<Found, String> {
    let known = Fleets::ask(config_dir, env).await?;
    let Some(fleet) = known.choose(asked)? else {
        return Ok(Found { endpoint: DaemonEndpoint::Local(daemon_socket_path(config_dir)), among_several: None });
    };
    // With no home reachable, the first says why: this machine's own, or Tender for another.
    let door = fleet.door().or(fleet.doors.first()).ok_or_else(|| format!("the fleet {} has no home", fleet.label))?;
    let among_several = (known.fleets.len() > 1).then(|| fleet.label.clone());
    Ok(Found { endpoint: endpoint(door, config_dir, env)?, among_several })
}

/// This machine's own home is used at its socket, as it always was.
fn endpoint(door: &Door, config_dir: &Path, env: &dyn EnvVars) -> Result<DaemonEndpoint, String> {
    if door.own {
        return Ok(DaemonEndpoint::Local(daemon_socket_path(config_dir)));
    }
    DaemonEndpoint::parse(&door.publication.to_string(), env)
}

/// The Tender instances of the homes the fleet's designation lists at `home`.
async fn listed_homes(home: DaemonEndpoint) -> Result<BTreeSet<Fingerprint>, String> {
    let client = ResourceClient::new(SocketDaemon::connect_endpoint(&home).await?);
    let request = ResourceGetRequest::builder().kind("fleetdesignations".into()).name(FLEET_DESIGNATION_NAME.into()).build();
    let read = client.get(request).await?;
    let record = read.records.first().ok_or("its fleet has no designation")?;
    let spec = record.object.as_ref().and_then(|object| object.get("spec")).cloned().unwrap_or_default();
    let spec: FleetDesignationSpec = serde_json::from_value(spec).map_err(|error| error.to_string())?;
    Ok(spec.homes.into_iter().map(Fingerprint).collect())
}
