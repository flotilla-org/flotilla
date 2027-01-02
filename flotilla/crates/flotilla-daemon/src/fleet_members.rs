//! The fleet's members, as this host's FleetDesignation lists them (#4981): its homes, the fleet
//! daemons that are host callers of each other's front doors, and its people, each with the Tender
//! instances that act for them. Everything this host publishes for its fleet through Tender (its
//! front door, its Cleat daemons and its vessels' Fearnought servers) is published to them alone,
//! as [`FleetMembers::audience`] gives them, and the main socket admits a Tender caller only as one
//! of them.
//!
//! The people are the designation's own until it names a Muster roster, and from then on whoever that
//! roster has, as this host holds it (#5370).
//!
//! While the designation lists no home, or this host holds none, the fleet has no members this
//! host knows: nothing is published, every Tender caller is refused, and only the
//! callers on this machine are served (#5372).

use std::{collections::BTreeSet, fmt, sync::Arc};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_muster::{
    muster::{FleetId, PersonId},
    Caller, Charter, People,
};
use flotilla_protocol::By;
use flotilla_resources::{
    definition_provenance::MANIFEST_SOURCE_ANNOTATION, engine_records::Change, FleetDesignation, FleetDesignationSpec, ResourceError,
    ResourceObject, FLEET_DESIGNATION_NAME,
};
use futures::{stream::BoxStream, StreamExt};
use tender_types::{hub::HubAddress, Fingerprint};

/// This host's reading of its fleet's members, at each call.
#[derive(Clone)]
pub struct FleetMembers {
    daemon: Arc<InProcessDaemon>,
}

/// Why this host knows no home of its fleet, naming the charter that lists none, and what to do.
/// Shown to the caller it refuses and among this host's degraded conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoHomes(String);

impl fmt::Display for NoHomes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}: it serves only callers on its own machine. List each home's Tender instance fingerprint \
             (`tender identity`) under `spec.homes` of the charter's FleetDesignation; a fleet's first host can take it \
             on that machine with `flotilla manifest apply --file`",
            self.0
        )
    }
}

/// Who a Tender instance is to the fleet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member {
    /// A home of the fleet: another fleet daemon.
    Home,
    Person(MemberPerson),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberPerson {
    /// What records say of them: their Muster id, or before the move their name in the charter.
    pub id: String,
    /// What to call them.
    pub name: String,
}

/// Why this host's `FleetHomes` condition holds: what the designation leaves out, what that stops,
/// and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unlisted {
    /// It lists no home at all.
    Homes(NoHomes),
    /// It lists others, and not the instance this host publishes through.
    ThisHost { instance: Fingerprint, designation: String },
    /// It names a roster this host doesn't hold or can't read, so nobody is known.
    Roster(String),
}

impl Unlisted {
    /// The condition's reason.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Homes(_) => "NoHomesListed",
            Self::ThisHost { .. } => "ThisHostNotListed",
            Self::Roster(_) => "RosterNotHeld",
        }
    }
}

impl fmt::Display for Unlisted {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Homes(none) => none.fmt(formatter),
            Self::ThisHost { instance, designation } => write!(
                formatter,
                "{designation} does not list this host's own Tender instance `{}`: this host's terminals and \
                 conversations are not reachable on it through Tender, `flotilla attach` included. List the \
                 fingerprint under `spec.homes` of the charter's FleetDesignation",
                instance.0
            ),
            Self::Roster(reason) => formatter.write_str(reason),
        }
    }
}

impl FleetMembers {
    pub fn new(daemon: Arc<InProcessDaemon>) -> Self {
        Self { daemon }
    }

    /// The designation as it lists the fleet's members now, or why it lists no home. An error is a
    /// designation that could not be read, which says nothing of who the members are.
    pub async fn designation(&self) -> Result<Result<FleetDesignationSpec, NoHomes>, String> {
        Ok(match self.held().await? {
            Some(held) if !held.spec.homes.is_empty() => Ok(held.spec),
            held => Err(self.no_homes(held.as_ref())),
        })
    }

    /// Whom everything this host publishes through Tender is published to now: every instance the
    /// designation lists, its homes' and its people's, or nobody and why. An error says nothing of
    /// who they are, so what is published stays as it is and nothing new is.
    pub async fn audience(&self) -> Result<Result<BTreeSet<Fingerprint>, NoHomes>, String> {
        Ok(self.designation().await?.map(|designation| self.instances(&designation)))
    }

    /// Every instance `designation` admits: its homes', and those of the people it lists or whose
    /// roster it names.
    fn instances(&self, designation: &FleetDesignationSpec) -> BTreeSet<Fingerprint> {
        let listed = designation.instances().map(str::to_owned);
        let people = designation.roster.iter().flat_map(|_| self.muster().instances());
        listed.chain(people).map(Fingerprint).collect()
    }

    /// The fleet's place on its hub for `own`, this host's instance: none for a fleet that has no
    /// hub, or a host that isn't one of its homes. An error says neither.
    pub async fn hub(&self, own: &Fingerprint) -> Result<Option<HubAddress>, String> {
        let designation = self.designation().await?.map_err(|none| none.to_string())?;
        let hub = designation.hub.filter(|_| designation.homes.contains(&own.0));
        hub.map(|hub| hub.parse().map_err(|error| format!("the FleetDesignation's `hub`: {error}"))).transpose()
    }

    fn muster(&self) -> &People {
        self.daemon.fleet_people()
    }

    /// Who `instance` is to the fleet, or why it is let in as nobody.
    pub async fn member(&self, instance: &str) -> Result<Member, String> {
        let designation = self.designation().await?.map_err(|none| none.to_string())?;
        if designation.homes.iter().any(|home| home == instance) {
            return Ok(Member::Home);
        }
        if designation.roster.is_none() {
            let person = designation.person_of(instance).map(|name| MemberPerson { id: name.to_owned(), name: name.to_owned() });
            return person
                .map(Member::Person)
                .ok_or_else(|| format!("instance {instance} is neither a home nor a person's instance of this fleet"));
        }
        if let Some(unknown) = self.no_roster() {
            return Err(unknown);
        }
        match self.muster().caller(instance)? {
            Caller::Person(id) => {
                let id = id.to_string();
                Ok(Member::Person(MemberPerson { name: self.muster().shown(&id), id }))
            }
            Caller::NotKnown => Err(format!("instance {instance} is neither a home nor a device of anyone in this fleet")),
            Caller::Contested => {
                Err(format!("two people of this fleet say instance {instance} is theirs, so it is taken for neither until one removes it"))
            }
        }
    }

    /// Why this host can't say who is in the roster its designation names, if it can't.
    fn no_roster(&self) -> Option<String> {
        let lost = self.muster().lost()?;
        let mends = match self.muster().read(|_| ()) {
            Ok(()) => "Another home gives it back when they connect, and so does `flotilla people sync` on a person's machine".to_owned(),
            Err(unread) => {
                format!("{unread}. Restart flotillad once that is put right, or move the file away for the people to be given back")
            }
        };
        Some(format!("this host does not hold the fleet's roster `{lost}`, so it knows none of its people. {mends}"))
    }

    /// Whether anyone this host's Tender trusts may give back the roster it has lost.
    pub async fn takes_back(&self) -> Result<bool, String> {
        let designation = self.designation().await?;
        Ok(designation.is_ok() && self.muster().lost().is_some() && self.muster().read(|_| ()).is_ok())
    }

    /// What the designation leaves out that this host needs: any home, or `own`, the instance this
    /// host publishes through, where it is known. None while it lists `own`, as a home's or a
    /// person's: both are published to.
    pub async fn unlisted(&self, own: Option<&Fingerprint>) -> Result<Option<Unlisted>, String> {
        let held = self.held().await?;
        let Some(designation) = held.as_ref().filter(|held| !held.spec.homes.is_empty()) else {
            return Ok(Some(Unlisted::Homes(self.no_homes(held.as_ref()))));
        };
        if let Some(unknown) = self.no_roster() {
            return Ok(Some(Unlisted::Roster(unknown)));
        }
        let missing = own.filter(|own| !self.instances(&designation.spec).contains(own));
        Ok(missing.map(|own| Unlisted::ThisHost { instance: own.clone(), designation: self.named(Some(designation)) }))
    }

    /// Tells this host the homes its designation lists, by the name each has in the store: `None`
    /// while it does not say, or the home of an instance it lists is not known.
    pub fn tell_homes(&self, homes: Option<BTreeSet<String>>) {
        self.daemon.set_fleet_homes(homes);
    }

    /// Tells this host the instance it publishes through, which is the account's it runs as.
    pub fn tell_instance(&self, own: Option<&Fingerprint>) {
        self.daemon.set_own_instance(own.map(|own| own.0.clone()));
    }

    /// Who acts from the account this host runs as: the person its designation lists that account's
    /// instance for, else someone not known.
    pub async fn account_by(&self) -> By {
        match self.daemon.own_instance() {
            Some(own) => self.instance_by(&own).await,
            None => By::NotKnown,
        }
    }

    /// Who acts from Tender instance `instance`: the person its designation lists it for, else
    /// someone not known.
    pub async fn instance_by(&self, instance: &str) -> By {
        let held = self.held().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "who acts from an instance is not known");
            None
        });
        let Some(held) = held else { return By::NotKnown };
        if held.spec.roster.is_none() {
            return held.spec.person_of(instance).map_or(By::NotKnown, By::person);
        }
        match self.muster().caller(instance) {
            Ok(Caller::Person(id)) => By::person(&id.to_string()),
            Ok(Caller::NotKnown | Caller::Contested) | Err(_) => By::NotKnown,
        }
    }

    /// What records say of the person someone calls `name`: their Muster id, or before the move that
    /// name itself. An error says why it finds nobody.
    pub async fn person_named(&self, name: &str) -> Result<String, String> {
        let Some(held) = self.held().await? else {
            return Err("this host holds no fleet designation, so no person is listed; leave `--for` out".into());
        };
        let (found, listed): (_, Vec<String>) = match held.spec.roster {
            Some(_) => {
                let people = self.muster().people();
                (self.muster().typed(name), people.into_iter().map(|person| person.name.to_string()).collect())
            }
            None => {
                let listed = held.spec.people.iter().any(|person| person.name == name);
                let found = listed.then(|| name.to_owned()).ok_or_else(|| format!("the fleet's designation lists no person `{name}`"));
                (found, held.spec.people.into_iter().map(|person| person.name).collect())
            }
        };
        let listed = if listed.is_empty() { "nobody".to_owned() } else { listed.join(", ") };
        found.map_err(|reason| format!("{reason}; it lists {listed}"))
    }

    /// Has this host's Muster records go by the designation as it is now.
    pub async fn take_charter(&self) -> Result<(), String> {
        self.held().await.map(|_| ())
    }

    async fn held(&self) -> Result<Option<ResourceObject<FleetDesignation>>, String> {
        let namespace = self.daemon.provisioning_namespace().await;
        match self.daemon.resource_reads().keyed::<FleetDesignation>().get(&namespace, FLEET_DESIGNATION_NAME).await {
            Ok(designation) => {
                self.muster().chartered(charter(&designation.spec));
                Ok(Some(designation))
            }
            Err(ResourceError::NotFound { .. }) => {
                self.muster().chartered(Charter { fleet: self.daemon.fleet_name().map(str::to_owned), ..Charter::default() });
                Ok(None)
            }
            Err(error) => Err(format!("this host's FleetDesignation is unreadable: {error}")),
        }
    }

    /// `held`, this host's designation if any, lists no home.
    fn no_homes(&self, held: Option<&ResourceObject<FleetDesignation>>) -> NoHomes {
        let named = self.named(held);
        NoHomes(match held {
            Some(_) => format!("{named} lists no homes"),
            None => format!("this host holds no {named}, so it knows no homes"),
        })
    }

    /// The designation, `held` if this host holds it, by its fleet and charter: the charter that
    /// applied it, else the one `daemon.toml` binds.
    fn named(&self, held: Option<&ResourceObject<FleetDesignation>>) -> String {
        let fleet = self.daemon.fleet_name().map(|fleet| format!("fleet `{fleet}`")).unwrap_or_else(|| "this host's fleet".to_owned());
        let applied = held.and_then(|held| held.metadata.annotations.get(MANIFEST_SOURCE_ANNOTATION).cloned());
        let charter = applied.or_else(|| Some(self.daemon.config_store().load_daemon_config().ok()?.manifests?.source));
        let charter = charter.map(|charter| format!(" (charter `{charter}`)")).unwrap_or_default();
        format!("{}FleetDesignation of {fleet}{charter}", if held.is_some() { "this host's " } else { "" })
    }

    /// A tick at each change that may have moved the fleet's members, from now: to the designation, or
    /// to the people in the roster it names.
    pub async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        let namespace = self.daemon.provisioning_namespace().await;
        let changes = self
            .daemon
            .resource_reads()
            .queried::<FleetDesignation>()
            .record_changes(&namespace)
            .await
            .map_err(|error| format!("following this host's FleetDesignation failed: {error}"))?;
        // A gap in the changes may have hidden one: it ticks too.
        let moved = |change: &Result<Change, ResourceError>| change.as_ref().map_or(true, |change| change.name == FLEET_DESIGNATION_NAME);
        let designated = changes.filter_map(move |change| std::future::ready(moved(&change).then_some(())));
        let people = futures::stream::unfold(self.muster().changes(), |mut changes| async move {
            changes.changed().await.ok()?;
            Some(((), changes))
        });
        // The designation's end is the end: the people alone don't say who the homes are.
        let ended = futures::stream::once(std::future::ready(None));
        let both = futures::stream::select(designated.map(Some).chain(ended), people.map(Some));
        Ok(both.take_while(|tick| std::future::ready(tick.is_some())).map(|_| ()).boxed())
    }
}

/// What `designation` says of the fleet's people.
fn charter(designation: &FleetDesignationSpec) -> Charter {
    let id = |id: &String| id.parse().ok();
    Charter {
        fleet: designation.fleet.clone(),
        homes: designation.homes.iter().cloned().collect(),
        roster: designation.roster.as_ref().and_then(id).map(FleetId),
        names_before: designation.names_before.iter().filter_map(|(name, person)| Some((name.clone(), PersonId(id(person)?)))).collect(),
        listed: designation.people.iter().map(|person| (person.name.clone(), person.instances.clone())).collect(),
    }
}
