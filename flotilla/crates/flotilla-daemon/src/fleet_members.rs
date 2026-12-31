//! The fleet's members, as this host's FleetDesignation lists them (#4981): its homes, the fleet
//! daemons that are host callers of each other's front doors, and its people, each with the Tender
//! instances that act for them. Everything this host publishes for its fleet through Tender (its
//! front door, its Cleat daemons and its vessels' Fearnought servers) is published to them alone,
//! as [`FleetMembers::audience`] gives them, and the main socket admits a Tender caller only as one
//! of them.
//!
//! While the designation lists no home, or this host holds none, the fleet has no members this
//! host knows: nothing is published, every Tender caller is refused, and only the
//! callers on this machine are served (#5372).

use std::{collections::BTreeSet, fmt, sync::Arc};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::By;
use flotilla_resources::{
    definition_provenance::MANIFEST_SOURCE_ANNOTATION, engine_records::Change, FleetDesignation, FleetDesignationSpec, FleetPerson,
    ResourceError, ResourceObject, FLEET_DESIGNATION_NAME,
};
use futures::{stream::BoxStream, StreamExt};
use tender_types::Fingerprint;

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

/// Why this host's `FleetHomes` condition holds: what the designation leaves out, what that stops,
/// and what to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unlisted {
    /// It lists no home at all.
    Homes(NoHomes),
    /// It lists others, and not the instance this host publishes through.
    ThisHost { instance: Fingerprint, designation: String },
}

impl Unlisted {
    /// The condition's reason.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Homes(_) => "NoHomesListed",
            Self::ThisHost { .. } => "ThisHostNotListed",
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
        let listed = |designation: FleetDesignationSpec| designation.instances().map(|instance| Fingerprint(instance.to_owned())).collect();
        Ok(self.designation().await?.map(listed))
    }

    /// What the designation leaves out that this host needs: any home, or `own`, the instance this
    /// host publishes through, where it is known. None while it lists `own`, as a home's or a
    /// person's: both are published to.
    pub async fn unlisted(&self, own: Option<&Fingerprint>) -> Result<Option<Unlisted>, String> {
        let held = self.held().await?;
        let Some(designation) = held.as_ref().filter(|held| !held.spec.homes.is_empty()) else {
            return Ok(Some(Unlisted::Homes(self.no_homes(held.as_ref()))));
        };
        let missing = own.filter(|own| designation.spec.instances().all(|listed| listed != own.0));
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
        held.and_then(|held| held.spec.person_of(instance).map(By::person)).unwrap_or(By::NotKnown)
    }

    /// The people it lists, or `None` where this host holds no designation.
    pub async fn people(&self) -> Result<Option<Vec<FleetPerson>>, String> {
        Ok(self.held().await?.map(|held| held.spec.people))
    }

    async fn held(&self) -> Result<Option<ResourceObject<FleetDesignation>>, String> {
        let namespace = self.daemon.provisioning_namespace().await;
        match self.daemon.resource_reads().keyed::<FleetDesignation>().get(&namespace, FLEET_DESIGNATION_NAME).await {
            Ok(designation) => Ok(Some(designation)),
            Err(ResourceError::NotFound { .. }) => Ok(None),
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

    /// A tick at each change that may have moved the designation, from now.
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
        Ok(changes.filter_map(move |change| std::future::ready(moved(&change).then_some(()))).boxed())
    }
}
