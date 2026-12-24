use flotilla_provisioning_testkit::object;
use flotilla_resources::{
    CredentialConsumer, CredentialGrantSpec, CredentialLifecycle, CredentialSpecSpec, ProjectRepositorySpec, ProjectSpec, RepositorySpec,
};

use super::*;

fn repository(slug: &str) -> RepositorySpec {
    RepositorySpec::remote(format!("https://github.com/{slug}")).expect("a GitHub repository")
}

fn grant(name: &str, credential: &str, selector: CredentialGrantSelector) -> ResourceObject<CredentialGrant> {
    let spec = CredentialGrantSpec::builder().selector(selector).credentials(BTreeSet::from([credential.to_owned()])).build();
    object::<CredentialGrant>(name, spec, ())
}

fn projects(names: &[&str]) -> CredentialGrantSelector {
    CredentialGrantSelector::builder().projects(names.iter().map(|name| (*name).to_owned()).collect()).build()
}

/// `relayed`, minted by flotilla.work, and `held`, minted from this host's App key.
fn credentials() -> Vec<ResourceObject<CredentialSpec>> {
    let key = CredentialSource::GithubApp { app_id_path: "/app-id".to_owned().into(), private_key_path: "/key".to_owned().into() };
    [("relayed", CredentialSource::FlotillaWork), ("held", key)]
        .map(|(name, source)| {
            let consumer = CredentialConsumer::GithubApp {
                actor_login: None,
                installation_id: Some(1),
                installation_repository: None,
                permissions: None,
            };
            let spec = CredentialSpecSpec::builder().consumer(consumer).source(source).lifecycle(CredentialLifecycle::Refreshable).build();
            object::<CredentialSpec>(name, spec, ())
        })
        .into()
}

/// The credential and repositories project `app`, of `members` and the issue sources `sources`,
/// reads `subject` with.
fn read(grants: &[ResourceObject<CredentialGrant>], members: &[&str], sources: &[&str], subject: &str) -> Option<(String, Vec<String>)> {
    let repositories = members.iter().map(|slug| repository(slug)).collect::<Vec<_>>();
    let inventory = repositories
        .iter()
        .map(|spec| (spec.key().to_string(), Ok(object::<Repository>(&spec.key().to_string(), spec.clone(), Default::default()))))
        .collect();
    let source = |scope: &&str| IssueSource { service: GITHUB.into(), scope: (*scope).to_owned() }.into();
    let spec = ProjectSpec::builder()
        .display_name("App".into())
        .default_workflow_ref("work".into())
        .repositories(repositories.iter().map(|spec| ProjectRepositorySpec::builder().repo(spec.key()).build()).collect())
        .issue_source_bindings(sources.iter().map(source).collect())
        .build();
    let project = object::<Project>("app", spec, Default::default());
    let credentials = credentials();
    let read = ReadingGrants::of(grants, &credentials).of_project(&project, &inventory, subject)?;
    Some((read.credential, read.repositories.into_iter().collect()))
}

fn with(credential: &str, repositories: &[&str]) -> Option<(String, Vec<String>)> {
    Some((credential.to_owned(), repositories.iter().map(|repository| (*repository).to_owned()).collect()))
}

// Behaviour: only a `flotilla-work` grant to the project changes who reads.
#[test]
fn a_project_with_no_flotilla_work_grant_reads_as_the_host() {
    let members = ["acme/app"];
    assert_eq!(read(&[], &members, &[], "acme/app"), None);
    assert_eq!(read(&[grant("a", "held", projects(&["app"]))], &members, &[], "acme/app"), None);
    assert_eq!(read(&[grant("a", "relayed", projects(&["another"]))], &members, &[], "acme/app"), None);
    assert_eq!(read(&[grant("a", "relayed", projects(&["app"]))], &members, &[], "acme/unrelated"), None);
    let mixed = [grant("a", "held", projects(&["app"])), grant("b", "relayed", projects(&["app"]))];
    assert_eq!(read(&mixed, &members, &[], "ACME/App"), with("relayed", &["acme/app"]), "slugs ignore case");
}

// A grant naming a credential that is not declared could have been one of flotilla.work's, so its
// project's reads are its to refuse: never the host login's.
#[test]
fn a_grant_of_an_undeclared_credential_still_names_the_reader() {
    assert_eq!(read(&[grant("a", "gone", projects(&["app"]))], &["acme/app"], &[], "acme/app"), with("gone", &["acme/app"]));
}

// Behaviour: a token covers the project's granted repositories of the subject's owner, and no more.
#[test]
fn a_token_covers_only_what_the_grant_covers() {
    let members = ["acme/app", "acme/lib", "acme/secret", "other/site"];
    let keys = ["acme/app", "acme/lib", "other/site"].map(|slug| repository(slug).key());
    let selector = CredentialGrantSelector::builder().repositories(keys.into()).roles(BTreeSet::from(["coder".into()])).build();
    let grants = [grant("a", "relayed", selector)];
    assert_eq!(read(&grants, &members, &[], "acme/app"), with("relayed", &["acme/app", "acme/lib"]));
    assert_eq!(read(&grants, &members, &[], "other/site"), with("relayed", &["other/site"]));
    assert_eq!(read(&grants, &members, &[], "acme/secret"), None);
}

// Behaviour: a tracker outside the project's repositories is read with the project's credential,
// under a token of its own.
#[test]
fn a_projects_separate_tracker_is_read_alone() {
    let grants = [grant("a", "relayed", projects(&["app"]))];
    assert_eq!(read(&grants, &["acme/app"], &["acme/tracker"], "acme/tracker"), with("relayed", &["acme/tracker"]));
}
