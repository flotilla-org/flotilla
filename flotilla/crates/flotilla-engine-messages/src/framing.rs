//! The records a message's framing names (#3108): its convoy, the crew session a receipt names or
//! that holds a convoy role, the repository a commit or ref is in and a project, each read through
//! the engine's port for its kind by its key or through an index.
//!
//! Spelling reads them as it asks ([`crate::MessagePrimitives::spell`]): a lookup that misses a
//! record not yet read asks for it, and the spelling runs again once it is read.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};

use flotilla_address::{Address, Kind as AddressKind, GITHUB_FORGE_ID};
use flotilla_resources::{
    address::{record_name as address_record_name, repository_address},
    crew_sessions::CrewLaunch,
    repository::forge_service_url_key,
    ForgeSpec, MessageReference as OldReference, ProjectSpec, RepositorySpec, WorkflowSnapshot,
};
use flotilla_state_machines::machines::consumer::Receiver;

use super::{keyed_reads::KeyedReads, view::ViewLookups};

/// The service URL the built-in GitHub forge's repositories are indexed under.
const GITHUB_SERVICE_URL: &str = "https://github.com";

/// A convoy launch as framing reads it: this home's record, else the first another home holds.
#[derive(Debug, Clone)]
pub struct FramedConvoy {
    /// The home whose record it is.
    pub home: String,
    pub project: String,
    /// The workflow it was admitted with; none for a launch whose record cannot be read.
    pub snapshot: Option<WorkflowSnapshot>,
}

/// A terminal session's newest launch as framing reads it, with the convoy its vessel serves.
#[derive(Debug, Clone)]
pub struct FramedSession {
    pub launch: CrewLaunch,
    pub convoy: Option<String>,
}

/// What spelling asked of the records: each by its key, a convoy role's sessions through its
/// vessel, and the repositories on a forge through the index of them.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Wanted {
    forges: BTreeSet<String>,
    forges_at: BTreeSet<String>,
    convoys: BTreeSet<String>,
    sessions: BTreeSet<String>,
    /// Service URLs whose repositories are read through the repositories' forge index.
    on_forge: BTreeSet<String>,
    projects: BTreeSet<String>,
    /// (convoy, role): the sessions holding a convoy role, read through its vessel.
    seats: BTreeSet<(String, String)>,
}

impl Wanted {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn absorb(&mut self, other: Wanted) {
        self.forges.extend(other.forges);
        self.forges_at.extend(other.forges_at);
        self.convoys.extend(other.convoys);
        self.sessions.extend(other.sessions);
        self.on_forge.extend(other.on_forge);
        self.projects.extend(other.projects);
        self.seats.extend(other.seats);
    }
}

/// The records a spelling has read, found or not, and what it asked for since.
pub struct FramingRecords {
    pub namespace: String,
    people: std::sync::Arc<dyn super::ports::PersonNames>,
    /// Forges by id, and by service URL.
    forges: BTreeMap<String, ForgeSpec>,
    forges_at: BTreeMap<String, ForgeSpec>,
    convoys: BTreeMap<String, FramedConvoy>,
    /// Sessions by name.
    sessions: BTreeMap<String, FramedSession>,
    /// The repositories on each forge read, by service URL, each with its record name.
    on_forge: BTreeMap<String, Vec<(String, RepositorySpec)>>,
    projects: BTreeMap<String, ProjectSpec>,
    /// What has been read, found or not: a lookup asks only for what is beyond it.
    read: Wanted,
    /// What lookups asked for since the last read.
    asked: Mutex<Wanted>,
}

impl FramingRecords {
    /// No records read yet: spelling reads what it asks for.
    pub fn empty(namespace: &str, people: std::sync::Arc<dyn super::ports::PersonNames>) -> Self {
        Self {
            namespace: namespace.to_owned(),
            people,
            forges: BTreeMap::new(),
            forges_at: BTreeMap::new(),
            convoys: BTreeMap::new(),
            sessions: BTreeMap::new(),
            on_forge: BTreeMap::new(),
            projects: BTreeMap::new(),
            read: Wanted::default(),
            asked: Mutex::default(),
        }
    }

    /// What lookups asked for since the last read, beyond what was read.
    pub(crate) fn take_asked(&self) -> Wanted {
        std::mem::take(&mut *self.asked.lock().expect("asked records"))
    }

    fn ask(&self, edit: impl FnOnce(&mut Wanted)) {
        edit(&mut self.asked.lock().expect("asked records"));
    }

    /// A record of `held`, asked for under `wanted` when it has not been read.
    fn held<'a, T>(
        &self,
        held: &'a BTreeMap<String, T>,
        name: &str,
        read: impl Fn(&Wanted) -> &BTreeSet<String>,
        wanted: impl FnOnce(&mut Wanted) -> &mut BTreeSet<String>,
    ) -> Option<&'a T> {
        let found = held.get(name);
        if found.is_none() && !read(&self.read).contains(name) {
            self.ask(|asked| {
                wanted(asked).insert(name.to_owned());
            });
        }
        found
    }

    fn forge(&self, id: &str) -> Option<&ForgeSpec> {
        self.held(&self.forges, id, |read| &read.forges, |asked| &mut asked.forges)
    }

    fn forge_at(&self, service_url: &str) -> Option<&ForgeSpec> {
        self.held(&self.forges_at, forge_service_url_key(service_url), |read| &read.forges_at, |asked| &mut asked.forges_at)
    }

    pub(crate) fn convoy(&self, name: &str) -> Option<&FramedConvoy> {
        self.held(&self.convoys, name, |read| &read.convoys, |asked| &mut asked.convoys)
    }

    fn session(&self, name: &str) -> Option<&FramedSession> {
        self.held(&self.sessions, name, |read| &read.sessions, |asked| &mut asked.sessions)
    }

    fn project(&self, name: &str) -> Option<&ProjectSpec> {
        self.held(&self.projects, name, |read| &read.projects, |asked| &mut asked.projects)
    }

    /// The repositories on the forge at `service_url`, through the index of them.
    fn on_forge(&self, service_url: &str) -> &[(String, RepositorySpec)] {
        let key = forge_service_url_key(service_url);
        if !self.read.on_forge.contains(key) {
            self.ask(|asked| {
                asked.on_forge.insert(key.to_owned());
            });
        }
        self.on_forge.get(key).map(Vec::as_slice).unwrap_or_default()
    }

    /// The roles `project`'s own charter declares a principal holds, with that principal.
    /// Declarations stay local: an inherited role shape names no holder in a child project.
    pub fn principal_backed(&self, project: &str) -> impl Iterator<Item = (&str, Cow<'_, str>)> {
        self.project(project).into_iter().flat_map(|project| {
            project.role_definitions.iter().filter_map(|(role, definition)| Some((role.as_str(), definition.holder()?)))
        })
    }

    /// The project a convoy belongs to; `None` when it is not held.
    pub fn convoy_project(&self, name: &str) -> Option<String> {
        self.convoy(name).map(|convoy| convoy.project.clone())
    }

    fn held_convoy_project(&self, name: &str) -> Result<String, String> {
        self.convoy_project(name).ok_or_else(|| format!("`convoy:{name}` names a convoy not in this host's replica (`{name}`)"))
    }

    /// A crew session's seat, the address its convoy role's messages are received at.
    fn seat(&self, session: &str) -> Result<Address, String> {
        let held = self.session(session).ok_or_else(|| format!("session `{session}` was not read"))?;
        if !held.launch.is_agent() {
            return Err(format!("session `{session}` is no crew session"));
        }
        let convoy = held.convoy.as_deref().ok_or_else(|| format!("session `{session}` is held for no convoy"))?;
        let project = self.held_convoy_project(convoy)?;
        // A standing launch's record name is its address, not a segment.
        Address::project(&project)
            .map_err(|error| error.to_string())
            .and_then(|project| flotilla_resources::convoy::engine::seat_address(&project, convoy, held.launch.role()))
            .map_err(|error| format!("session `{session}`'s seat: {error}"))
    }

    /// A repository's address: its first remote, read through the forge its identity names
    /// when one is declared for it.
    fn repository_address_of(&self, spec: &RepositorySpec) -> Result<Address, String> {
        let remote = spec.remotes().first().ok_or("the repository has no remote")?;
        let forge = spec.forge().and_then(|forge| self.forge_at(&forge.service_url)).cloned();
        repository_address(remote, forge.as_slice())
    }

    /// The repository at `address`, among those on its forge: read through the repositories'
    /// index of the service URLs their forge identities hold, its declared URL and its origin.
    fn repository_at(&self, address: &Address) -> Option<&str> {
        let forge = address.get(AddressKind::Forge)?;
        let urls = if forge == GITHUB_FORGE_ID {
            vec![GITHUB_SERVICE_URL.to_owned()]
        } else {
            let declared = forge_service_url_key(&self.forge(forge)?.https_url).to_owned();
            let origin = declared.split_once("://").and_then(|(scheme, rest)| Some(format!("{scheme}://{}", rest.split('/').next()?)));
            std::iter::once(declared).chain(origin).collect::<BTreeSet<_>>().into_iter().collect()
        };
        urls.iter()
            .flat_map(|url| self.on_forge(url))
            .find(|(_, spec)| self.repository_address_of(spec).as_ref() == Ok(address))
            .map(|(name, _)| name.as_str())
    }

    /// The session holding convoy role `seat`, among the sessions read; asked for through the
    /// vessel of each convoy record the seat may name when not read.
    fn seat_session(&self, seat: &Address) -> Option<&str> {
        let held = self.sessions.keys().find(|session| self.seat(session).as_ref() == Ok(seat)).map(String::as_str);
        if held.is_none() {
            let unread: Vec<_> = flotilla_resources::convoy::engine::convoy_records(seat)
                .into_iter()
                .map(|convoy| (convoy, seat.name().to_owned()))
                .filter(|key| !self.read.seats.contains(key))
                .collect();
            if !unread.is_empty() {
                self.ask(|asked| asked.seats.extend(unread));
            }
        }
        held
    }

    /// Reads what `asked` names, each record by its key or through an index.
    pub(crate) async fn read(&mut self, keyed: &KeyedReads, mut asked: Wanted) -> Result<(), String> {
        let ports = keyed.records()?.clone();
        // A seat is read through its convoy, so the convoy is read first.
        asked.convoys.extend(asked.seats.iter().map(|(convoy, _)| convoy.clone()).filter(|convoy| !self.read.convoys.contains(convoy)));
        for id in &asked.forges {
            if let Some(forge) = ports.forges.forge(id).await? {
                self.forges.insert(id.clone(), forge);
            }
        }
        for url in &asked.forges_at {
            if let Some(forge) = ports.forges.at_service_url(url).await? {
                self.forges_at.insert(url.clone(), forge);
            }
        }
        for name in &asked.convoys {
            if let Some(convoy) = keyed.framed_convoy(name).await? {
                self.convoys.insert(name.clone(), convoy);
            }
        }
        for name in &asked.sessions {
            if let Some(session) = keyed.framed_session(name).await? {
                self.sessions.insert(name.clone(), session);
            }
        }
        for url in &asked.on_forge {
            let mut on_forge: Vec<_> =
                ports.repositories.on_forge(url).await?.into_iter().map(|repository| (repository.name, repository.spec)).collect();
            // One copy of each, by name: the index lists every home's.
            on_forge.sort_by(|(a, _), (b, _)| a.cmp(b));
            on_forge.dedup_by(|(a, _), (b, _)| a == b);
            self.on_forge.insert(url.clone(), on_forge);
        }
        for name in &asked.projects {
            if let Some(project) = ports.projects.project(name).await? {
                self.projects.insert(name.clone(), project.spec);
            }
        }
        for (convoy, role) in &asked.seats {
            let Some(held) = self.convoys.get(convoy) else { continue };
            let Some(work) = held.snapshot.as_ref().and_then(|snapshot| snapshot_work(snapshot, role)) else { continue };
            for session in keyed.work_sessions(convoy, &held.home.clone(), &work, role).await? {
                if self.sessions.contains_key(&session) {
                    continue;
                }
                if let Some(framed) = keyed.framed_session(&session).await? {
                    self.sessions.insert(session, framed);
                }
            }
        }
        self.read.absorb(asked);
        Ok(())
    }
}

/// The work holding `role` in `snapshot`.
pub fn snapshot_work(snapshot: &WorkflowSnapshot, role: &str) -> Option<String> {
    snapshot.vessels.iter().find(|vessel| vessel.crew.iter().any(|crew| crew.role == role)).map(|vessel| vessel.name.clone())
}

impl ViewLookups for FramingRecords {
    fn person_shown(&self, person: &str) -> String {
        self.people.shown(person)
    }
    fn principal_of(&self, project: &str, role: &str) -> Option<String> {
        self.principal_backed(project).find(|(declared, _)| *declared == role).map(|(_, principal)| principal.into_owned())
    }
    /// From the convoy's snapshot, which every engine convoy freezes at admission.
    fn vessel(&self, convoy: &str, role: &str) -> Option<String> {
        self.convoy(convoy).and_then(|held| snapshot_work(held.snapshot.as_ref()?, role))
    }
    /// A receiver is the AgentSession a launch declares, read from its session's newest launch only
    /// while that is the launch.
    fn session(&self, receiver: &Receiver) -> Option<(String, String)> {
        let held = self.session(flotilla_resources::terminal_records::launched(&receiver.id))?;
        if held.launch.crew_id() != Some(receiver.id.as_str()) {
            return None;
        }
        held.launch.agent()?;
        Some((held.launch.name().to_owned(), held.launch.identity()?.to_owned()))
    }
    fn record(&self, address: &Address, revision: &str) -> Option<OldReference> {
        let reference =
            |kind: &str, name: &str, namespace: &str| flotilla_protocol::ResourceRef::new("flotilla.work/v1", kind, namespace, name);
        let namespace = self.namespace.as_str();
        match address.kind() {
            AddressKind::Convoy => Some(OldReference::ControlRecord {
                resource: reference("Convoy", address.name(), namespace),
                revision: revision.to_owned(),
            }),
            AddressKind::Project => Some(OldReference::ControlRecord {
                resource: reference("Project", address.name(), namespace),
                revision: revision.to_owned(),
            }),
            AddressKind::Artifact => {
                let name = address_record_name(address)?;
                Some(OldReference::Artifact { resource: reference("Artifact", &name, namespace), revision: revision.to_owned() })
            }
            AddressKind::Commit | AddressKind::Ref => {
                let repository = self.repository_at(&address.parent()?)?;
                let repository = reference("Repository", repository, namespace);
                Some(match address.kind() {
                    AddressKind::Commit => OldReference::Commit { repository, revision: revision.to_owned() },
                    _ => OldReference::Ref { repository, name: address.name().to_owned(), revision: revision.to_owned() },
                })
            }
            // A crew session's seat: the session holding it, the old spelling's subject.
            AddressKind::Role if address.get(AddressKind::Convoy).is_some() => {
                let session = self.seat_session(address)?;
                Some(OldReference::ControlRecord {
                    resource: reference("TerminalSession", session, namespace),
                    revision: revision.to_owned(),
                })
            }
            _ => None,
        }
    }
}
