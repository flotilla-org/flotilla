//! Whether a vessel that clones inside itself can clone its repositories (#6172). A host clones
//! with its own sign-in; such a vessel has only what its crews are granted.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use flotilla_discovery::anonymous_reads::{AnonymousRead, AnonymousReads};
use flotilla_protocol::LifecycleReading;
use flotilla_provider_runtime::CommandRunner;
use flotilla_resources::{
    clone_records, lifecycle_reads::LifecycleReads, vessel_reads, CheckoutSpec, CloneCredentials, ConvoyRepositorySpec, CredentialConsumer,
    CredentialSpec, Forge, RepositoryKey, WorkflowTemplateSpec,
};
use flotilla_store::{
    kind_ports::{KindListed, KindQueried},
    StoreQuery,
};

/// How long a refused clone stands against starts with the same grants. Nothing tells admission
/// that a credential was mended under its own name, so one start in this time finds out.
const REFUSAL_STANDS: Duration = Duration::hours(24);

/// One repository a vessel would clone, and the grants it would clone it with.
struct NeededClone {
    repository: RepositoryKey,
    url: String,
    /// The server it is on, as credentials name one: a host, with its port where it is not HTTPS's own.
    forge: String,
    grants: CloneCredentials,
    /// One of `grants` signs in to `forge` and may read code there.
    signs_in: bool,
    /// What its server answers a reader with no credential, where that matters; none when not known.
    anonymous: Option<AnonymousRead>,
    /// How the last such clone with the same grants was refused, by the host whose vessel it was in.
    refused: BTreeMap<String, Refusal>,
}

#[derive(Clone)]
struct Refusal {
    cause: String,
    at: DateTime<Utc>,
}

/// What the vessels of one workflow would clone inside themselves.
#[derive(Default)]
pub(crate) struct VesselClones(Vec<NeededClone>);

/// What [`VesselClones::read`] reads from.
pub(crate) struct CloneReads<'a> {
    pub namespace: &'a str,
    pub credentials: &'a dyn KindQueried<CredentialSpec>,
    pub forges: &'a dyn KindListed<Forge>,
    pub lifecycle: &'a Arc<dyn LifecycleReads>,
    pub anonymous: &'a AnonymousReads,
    /// Asks a repository's server; none for a preview, which reads no forge and takes what is known.
    pub runner: Option<&'a dyn CommandRunner>,
    pub now: DateTime<Utc>,
}

impl VesselClones {
    /// The clones `workflow`'s vessels would make of `repositories`, its vessels' credentials resolved.
    pub async fn read(
        reads: CloneReads<'_>,
        repositories: &[ConvoyRepositorySpec],
        workflow: &WorkflowTemplateSpec,
    ) -> Result<Self, String> {
        let mut needed = Vec::<NeededClone>::new();
        for vessel in &workflow.vessels {
            for repository in repositories {
                if vessel.repository_refs.as_ref().is_some_and(|refs| !refs.contains(&repository.repo_ref)) {
                    continue;
                }
                let grants = CloneCredentials::for_repository(
                    &repository.repo_ref,
                    &vessel.credential_refs,
                    &vessel.credential_scopes,
                    &vessel.credential_permissions,
                );
                if needed.iter().any(|clone| clone.repository == repository.repo_ref && same_grants(&clone.grants, &grants)) {
                    continue;
                }
                needed.push(NeededClone {
                    repository: repository.repo_ref.clone(),
                    url: repository.url.clone(),
                    forge: server_of(&repository.url).unwrap_or_else(|| repository.url.clone()),
                    signs_in: false,
                    grants,
                    anonymous: None,
                    refused: BTreeMap::new(),
                });
            }
        }
        let servers = sign_in_servers(&reads, &needed).await?;
        for clone in &mut needed {
            clone.signs_in = clone.grants.refs.iter().any(|name| {
                servers.get(name) == Some(&clone.forge)
                    // A GitHub App's token reads code only with this permission. One that lists none has all its App has.
                    && clone.grants.permissions.get(name).is_none_or(|permissions| permissions.contains_key("contents"))
            });
        }
        let lifecycle = Arc::clone(reads.lifecycle);
        let now = reads.now;
        let mut needed = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            for clone in &mut needed {
                clone.refused = standing_refusals(lifecycle.as_ref(), clone, now)?;
            }
            Ok::<_, String>(needed)
        }))
        .await
        .map_err(|error| format!("read refused clones: {error}"))??;
        let asked = needed.iter().map(|clone| async {
            match reads.runner {
                _ if clone.signs_in && clone.refused.is_empty() => None,
                Some(runner) => reads.anonymous.ask(runner, &clone.url).await,
                None => reads.anonymous.known(&clone.url),
            }
        });
        let answers = futures::future::join_all(asked).await;
        for (clone, answer) in needed.iter_mut().zip(answers) {
            clone.anonymous = answer;
        }
        Ok(Self(needed))
    }

    /// Why a vessel `host` drives could not make one of these clones; none when nothing known says so.
    pub fn refusal(&self, host: &str) -> Option<String> {
        self.0.iter().filter(|clone| clone.anonymous != Some(AnonymousRead::Served)).find_map(|clone| {
            let NeededClone { url, forge, .. } = clone;
            if !clone.signs_in && clone.anonymous == Some(AnonymousRead::Refused) {
                return Some(format!(
                    "its vessel clones {url} itself, {forge} serves that only to a sign-in, and the crew would be granted {}",
                    clone.granted()
                ));
            }
            let Refusal { cause, at } = clone.refused.get(host)?;
            Some(format!(
                "its vessel clones {url} itself, and there a clone with the same grants was refused: {cause}; starts with these grants \
                 are offered this again from {}, and starts with other grants now",
                (*at + REFUSAL_STANDS).to_rfc3339_opts(SecondsFormat::Secs, true)
            ))
        })
    }

    /// The repositories it is not known whether the crew could clone.
    pub fn not_known(&self) -> Option<String> {
        let unknown = self.0.iter().filter(|clone| !clone.signs_in && clone.anonymous.is_none()).map(|clone| {
            format!("whether {} can be cloned without a sign-in is not known, and the crew would be granted {}", clone.url, clone.granted())
        });
        let unknown = unknown.collect::<BTreeSet<_>>();
        (!unknown.is_empty()).then(|| unknown.into_iter().collect::<Vec<_>>().join("; "))
    }
}

impl NeededClone {
    /// What a crew whose grants do not sign in would have.
    fn granted(&self) -> String {
        if self.grants.is_empty() {
            return format!("no credential for {}", self.forge);
        }
        let names = self.grants.refs.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ");
        format!("no credential for {}, only {names}", self.forge)
    }
}

/// Whether two clones of one repository carry the same credentials, each with the same permissions.
/// What else those credentials cover does not matter to it.
fn same_grants(left: &CloneCredentials, right: &CloneCredentials) -> bool {
    left.refs == right.refs && left.permissions == right.permissions
}

/// The server of `url`, a repository's or a forge's: its host, with its port where it is not HTTPS's own.
fn server_of(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let server = authority.rsplit_once('@').map_or(authority, |(_, server)| server);
    (!server.is_empty()).then(|| server.strip_suffix(":443").unwrap_or(server).to_ascii_lowercase())
}

/// The server each credential `needed` is granted signs Git in to, by credential. One for anything
/// else (a registry, a harness's account) has none.
async fn sign_in_servers(reads: &CloneReads<'_>, needed: &[NeededClone]) -> Result<BTreeMap<String, String>, String> {
    let names = needed.iter().flat_map(|clone| clone.grants.refs.iter().cloned()).collect::<BTreeSet<_>>();
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    let specs = reads.credentials.query(reads.namespace, &StoreQuery::names(names, true)).await;
    let mut servers = BTreeMap::new();
    for credential in specs.map_err(|error| format!("list credential specs: {error}"))? {
        let server = match &credential.object.spec.consumer {
            CredentialConsumer::Gh | CredentialConsumer::GithubApp { .. } => Some("github.com".to_owned()),
            CredentialConsumer::GitHttpToken { host, .. } => server_of(&format!("https://{host}")),
            CredentialConsumer::Forgejo { forge_ref, .. } => {
                // A credential whose Forge is not held cannot be delivered, so signs in to nothing.
                reads.forges.get(reads.namespace, forge_ref).await.ok().and_then(|forge| server_of(&forge.spec.https_url))
            }
            _ => None,
        };
        if let Some(server) = server {
            servers.insert(credential.object.metadata.name, server);
        }
    }
    Ok(servers)
}

/// By host, the refusal of the last clone a vessel there made inside itself of `needed`'s repository
/// with `needed`'s grants, where its remote refused it and no later one was made.
fn standing_refusals(reads: &dyn LifecycleReads, needed: &NeededClone, now: DateTime<Utc>) -> Result<BTreeMap<String, Refusal>, String> {
    let mut launches = reads.checkouts()?.of_repository(&needed.repository)?.found;
    // Only a vessel's own clone is made from no clone of its host.
    launches.retain(|launch| matches!(&launch.spec, CheckoutSpec::FreshClone(clone) if clone.source_clone_ref.is_none()));
    let refused = |reading: &LifecycleReading| match reading {
        LifecycleReading::GaveUp { cause } if clone_records::access_refused(cause) => Some(cause.clone()),
        _ => None,
    };
    launches.retain(|launch| {
        now - launch.requested_at < REFUSAL_STANDS
            // An inspection is written of a checkout that was made.
            && (launch.reading.is_ready() || launch.integration.is_some() || refused(&launch.reading).is_some())
    });
    if !launches.iter().any(|launch| refused(&launch.reading).is_some()) {
        return Ok(BTreeMap::new());
    }
    launches.sort_by_key(|launch| Reverse(launch.requested_at));
    let mut last = BTreeMap::<String, Option<Refusal>>::new();
    for launch in launches {
        let CheckoutSpec::FreshClone(clone) = &launch.spec else { continue };
        let Some(environment) = reads.environments()?.get(&clone.env_ref, Some(&launch.home))? else { continue };
        let Some(vessel) = environment.vessel else { continue };
        let Some(host) = reads.vessels()?.find(&vessel)?.map(|vessel| vessel.host) else { continue };
        // What a clone carried is its vessel's frozen requirement; one no longer held says nothing.
        let Ok(requirement) = vessel_reads::requirement(reads, &vessel) else { continue };
        let grants = CloneCredentials::for_repository(
            &needed.repository,
            &requirement.credential_refs,
            &requirement.credential_scopes,
            &requirement.credential_permissions,
        );
        if same_grants(&grants, &needed.grants) {
            last.entry(host).or_insert_with(|| refused(&launch.reading).map(|cause| Refusal { cause, at: launch.requested_at }));
        }
    }
    Ok(last.into_iter().filter_map(|(host, refusal)| Some((host, refusal?))).collect())
}
