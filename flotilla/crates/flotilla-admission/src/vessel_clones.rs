//! Whether a vessel that clones inside itself can clone its repositories. A host clones
//! with its own sign-in; such a vessel has only what its crews are granted.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use flotilla_discovery::anonymous_reads::{AnonymousRead, AnonymousReads};
use flotilla_protocol::LifecycleReading;
use flotilla_provider_runtime::CommandRunner;
use flotilla_resources::{
    clone_records, lifecycle_reads::LifecycleReads, CheckoutSpec, CloneCredentials, ConvoyRepositorySpec, CredentialConsumer,
    CredentialSpec, Forge, RepositoryKey, WorkflowTemplateSpec,
};
use flotilla_store::{
    kind_ports::{KindListed, KindQueried},
    StoreQuery,
};

/// One repository a vessel would clone, and the grants it would clone it with.
struct NeededClone {
    repository: RepositoryKey,
    url: String,
    /// The server it is on, as credentials name one: a host, with its port where it is not HTTPS's own.
    forge: String,
    grants: CloneCredentials,
    /// One of `grants` signs in to `forge` and may read code there.
    signs_in: bool,
    /// When the newest of `grants` was declared.
    declared: Option<DateTime<Utc>>,
    /// What its server answers a reader with no credential, where that matters; none when not known.
    anonymous: Option<AnonymousRead>,
    /// Git's error in the last such clone with the same grants, by the kind of its vessel.
    refused: BTreeMap<String, String>,
}

/// A granted credential, as it is declared.
struct Declared {
    /// The server it signs Git in to. One for anything else (a registry, a harness's account) has none.
    server: Option<String>,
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
                    declared: None,
                    grants,
                    anonymous: None,
                    refused: BTreeMap::new(),
                });
            }
        }
        let credentials = declared_credentials(&reads, &needed).await?;
        for clone in &mut needed {
            clone.signs_in = clone.grants.refs.iter().any(|name| {
                credentials.get(name).is_some_and(|credential| credential.server.as_ref() == Some(&clone.forge))
                    // A GitHub App's token reads code only with this permission. One that lists none has all its App has.
                    && clone.grants.permissions.get(name).is_none_or(|permissions| permissions.contains_key("contents"))
            });
            clone.declared = clone.grants.refs.iter().filter_map(|name| credentials.get(name)).map(|credential| credential.at).max();
        }
        let lifecycle = Arc::clone(reads.lifecycle);
        let mut needed = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            for clone in &mut needed {
                clone.refused = standing_refusals(lifecycle.as_ref(), clone)?;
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

    /// Why a vessel of `kind` could not make one of these clones; none when nothing known says so.
    /// One not known to clone inside itself (`clones_itself`) is refused only for having done so and failed.
    pub fn refusal(&self, kind: &str, clones_itself: bool) -> Option<String> {
        self.0.iter().filter(|clone| clone.anonymous != Some(AnonymousRead::Served)).find_map(|clone| {
            let NeededClone { url, forge, .. } = clone;
            if clones_itself && !clone.signs_in && clone.anonymous == Some(AnonymousRead::Refused) {
                return Some(format!(
                    "its vessel clones {url} itself, {forge} serves that only to a sign-in, and the crew would be granted {}",
                    clone.granted()
                ));
            }
            let cause = clone.refused.get(kind)?;
            let again = match clone.grants.refs.iter().map(|name| format!("`{name}`")).collect::<Vec<_>>().as_slice() {
                [] => format!("one granted a credential for {forge} may have it"),
                names => format!("one granted another credential may have it, as may these once {} is declared anew", names.join(" or ")),
            };
            Some(format!("its vessel clones {url} itself, and the last clone there with the same grants was refused: {cause}; {again}"))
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

/// The credentials `needed` is granted, by name, as they are declared.
async fn declared_credentials(reads: &CloneReads<'_>, needed: &[NeededClone]) -> Result<BTreeMap<String, Declared>, String> {
    let names = needed.iter().flat_map(|clone| clone.grants.refs.iter().cloned()).collect::<BTreeSet<_>>();
    if names.is_empty() {
        return Ok(BTreeMap::new());
    }
    let specs = reads.credentials.query(reads.namespace, &StoreQuery::names(names, true)).await;
    let mut declared = BTreeMap::new();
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
        let metadata = credential.object.metadata;
        declared.insert(metadata.name, Declared { server, at: metadata.creation_timestamp });
    }
    Ok(declared)
}

/// By fulfilment kind, Git's error in the last clone one of its vessels made inside itself of
/// `needed`'s repository with `needed`'s grants, where that was refused.
fn standing_refusals(reads: &dyn LifecycleReads, needed: &NeededClone) -> Result<BTreeMap<String, String>, String> {
    let mut launches = reads.checkouts()?.of_repository(&needed.repository)?.found;
    // Only a vessel's own clone is made from no clone of its host.
    launches.retain(|launch| matches!(&launch.spec, CheckoutSpec::FreshClone(clone) if clone.source_clone_ref.is_none()));
    let refused = |reading: &LifecycleReading| match reading {
        LifecycleReading::GaveUp { cause, .. } if clone_records::access_refused(cause) => Some(cause.clone()),
        _ => None,
    };
    launches.retain(|launch| {
        // An inspection is written of a checkout that was made.
        launch.reading.is_ready() || launch.integration.is_some() || refused(&launch.reading).is_some()
    });
    if !launches.iter().any(|launch| refused(&launch.reading).is_some()) {
        return Ok(BTreeMap::new());
    }
    let mut ended = Vec::new();
    for launch in launches {
        let CheckoutSpec::FreshClone(clone) = &launch.spec else { continue };
        let Some(environment) = reads.environments()?.get(&clone.env_ref, Some(&launch.home))? else { continue };
        let Some(vessel) = environment.vessel else { continue };
        let Some(vessel) = reads.vessels()?.find(&vessel)? else { continue };
        // What a clone carried is its vessel's frozen requirement; one no longer held says nothing.
        let Some(convoy) = reads.convoys()?.get(&vessel.convoy, Some(&vessel.convoy_home))? else { continue };
        let Some(requirement) = convoy.workflow().vessels.iter().find(|requirement| requirement.name == vessel.work()) else { continue };
        let Some(kind) = convoy.placement_of_work(vessel.work()).map(|decision| decision.kind.clone()) else { continue };
        let grants = CloneCredentials::for_repository(
            &needed.repository,
            &requirement.credential_refs,
            &requirement.credential_scopes,
            &requirement.credential_permissions,
        );
        if same_grants(&grants, &needed.grants) {
            ended.push((kind, launch.requested_at, refused(&launch.reading)));
        }
    }
    Ok(last_refused(ended, needed.declared))
}

/// Of clones by kind, each with when it was requested and how it was refused if it was: how the
/// last of each kind was refused, for those whose last was. One made before the newest of their
/// credentials was `declared` says nothing of those as they are now.
fn last_refused(mut clones: Vec<(String, DateTime<Utc>, Option<String>)>, declared: Option<DateTime<Utc>>) -> BTreeMap<String, String> {
    clones.retain(|(_, requested_at, _)| declared.is_none_or(|declared| *requested_at >= declared));
    clones.sort_by_key(|(_, requested_at, _)| *requested_at);
    let last = clones.into_iter().map(|(kind, _, refused)| (kind, refused)).collect::<BTreeMap<_, _>>();
    last.into_iter().filter_map(|(kind, refused)| Some((kind, refused?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: starts that went together may end apart, and what stands of a kind is its last
    // clone. Declaring a credential anew lifts a refusal made with it as it was.
    #[test]
    fn a_later_clone_or_a_credential_declared_anew_lifts_a_refusal() {
        let at = |second| DateTime::from_timestamp(second, 0).expect("a time");
        let clone = |kind: &str, second, refused: Option<&str>| (kind.to_owned(), at(second), refused.map(str::to_owned));
        let clones = || {
            vec![
                clone("mended", 2, None),
                clone("mended", 1, Some("refused")),
                clone("broken", 1, None),
                clone("broken", 2, Some("refused")),
            ]
        };
        let broken = BTreeMap::from([("broken".to_owned(), "refused".to_owned())]);
        for (declared, standing) in [(None, &broken), (Some(at(2)), &broken), (Some(at(3)), &BTreeMap::new())] {
            assert_eq!(&last_refused(clones(), declared), standing, "declared at {declared:?}");
        }
    }
}
