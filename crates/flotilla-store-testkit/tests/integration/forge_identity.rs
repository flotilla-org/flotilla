use flotilla_store_memory::InMemoryBackend;
use std::collections::BTreeSet;

use flotilla_resources::{Forge, ForgeKind, ForgeSpec, InputMeta, RepositoryIdentity, RepositorySpec};
use flotilla_store::ResourceBackend;

fn lab() -> ForgeSpec {
    ForgeSpec::builder()
        .forge_id("flotilla-lab".to_string())
        .kind(ForgeKind::Forgejo)
        .hosts(BTreeSet::from([
            "forgejo.lab.flotilla.work".to_string(),
            "manchego.lab.flotilla.work".to_string(),
            "forgejo-manchego".to_string(),
        ]))
        .https_url("https://forgejo.lab.flotilla.work".to_string())
        .git_ssh_host("manchego.lab.flotilla.work".to_string())
        .build()
}

#[test]
fn equivalent_urls_have_one_forge_relative_repository_key() {
    let forge = lab();
    let forms = [
        "https://forgejo.lab.flotilla.work/robert/ghostty-ops",
        "https://forgejo.lab.flotilla.work/robert/ghostty-ops.git",
        "https://manchego.lab.flotilla.work/robert/ghostty-ops",
        "https://manchego.lab.flotilla.work/robert/ghostty-ops.git",
        "forgejo-manchego:robert/ghostty-ops",
        "forgejo-manchego:robert/ghostty-ops.git",
        "git@manchego.lab.flotilla.work:robert/ghostty-ops.git",
        "ssh://git@forgejo.lab.flotilla.work/robert/ghostty-ops.git",
    ];
    let keys = forms
        .iter()
        .map(|form| {
            let canonical = flotilla_resources::canonicalize_repo_url(form).expect("canonical remote");
            let spec = RepositorySpec::remote(canonical).expect("repository").on_forge(&forge).expect("forge identity");
            assert_eq!(
                spec.identity(),
                &RepositoryIdentity::Forge {
                    forge_ref: "flotilla-lab".to_string(),
                    owner: "robert".to_string(),
                    repo_name: "ghostty-ops".to_string(),
                }
            );
            spec.key()
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(keys.len(), 1);
    let clone_keys = forms
        .iter()
        .map(|form| {
            let canonical = flotilla_resources::canonicalize_repo_url(form).expect("canonical remote");
            RepositorySpec::remote(canonical)
                .expect("repository")
                .on_forge(&forge)
                .expect("forge identity")
                .clone_key("host-direct")
                .expect("clone identity")
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(clone_keys.len(), 1);
}

#[test]
fn path_prefixed_forges_claim_only_their_own_repositories() {
    let mut lab = lab();
    lab.forge_id = "lab".into();
    lab.https_url = "https://forgejo.lab.flotilla.work/lab".into();
    let mut stage = lab.clone();
    stage.forge_id = "stage".into();
    stage.https_url = "https://forgejo.lab.flotilla.work/stage".into();

    assert_eq!(
        lab.repository_path("https://forgejo.lab.flotilla.work/lab/team/repo").expect("lab path"),
        Some(("team".into(), "repo".into()))
    );
    assert_eq!(stage.repository_path("https://forgejo.lab.flotilla.work/lab/team/repo").expect("stage path"), None);
    let lab_repo =
        RepositorySpec::remote("https://forgejo.lab.flotilla.work/lab/team/repo").expect("lab repo").on_forge(&lab).expect("lab identity");
    let stage_repo = RepositorySpec::remote("https://forgejo.lab.flotilla.work/stage/team/repo")
        .expect("stage repo")
        .on_forge(&stage)
        .expect("stage identity");
    assert_ne!(lab_repo.key(), stage_repo.key());
}

#[tokio::test(start_paused = true)]
async fn path_prefixed_forge_declarations_share_a_host() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    for (id, prefix) in [("lab", "lab"), ("stage", "stage")] {
        let mut forge = lab();
        forge.forge_id = id.into();
        forge.https_url = format!("https://forgejo.lab.flotilla.work/{prefix}");
        backend.definitions::<Forge>("flotilla").create(&InputMeta::builder().name(id.into()).build(), &forge).await.expect("path forge");
    }
    assert_eq!(backend.definitions::<Forge>("flotilla").list().await.expect("forges").len(), 2);
}

#[tokio::test(start_paused = true)]
async fn forge_definition_is_visible_from_a_replica() {
    let source_root = flotilla_protocol::NodeId::new("source");
    let source = ResourceBackend::new(InMemoryBackend::default()).with_local_root(source_root.clone());
    let destination = ResourceBackend::new(InMemoryBackend::default()).with_local_root(flotilla_protocol::NodeId::new("destination"));
    source
        .definitions::<Forge>("flotilla")
        .create(&InputMeta::builder().name("flotilla-lab".to_string()).build(), &lab())
        .await
        .expect("forge");
    let snapshot = source.using::<Forge>("flotilla").list().await.expect("source forges");
    destination
        .replica_writer::<Forge>(source_root, "flotilla")
        .replace(&snapshot, flotilla_store_testkit::fixed_now())
        .await
        .expect("replicate forges");
    let replica = destination.definitions::<Forge>("flotilla").get("flotilla-lab").await.expect("replicated forge");
    assert_eq!(replica.spec, lab());
}

#[tokio::test(start_paused = true)]
async fn malformed_forge_definition_is_rejected_when_authored() {
    let backend = ResourceBackend::new(InMemoryBackend::default());
    let forges = backend.definitions::<Forge>("flotilla");
    let wrong_name = forges.create(&InputMeta::builder().name("other".to_string()).build(), &lab()).await;
    assert!(wrong_name.expect_err("forge_id must match resource name").to_string().contains("forge_id"));
    let mut no_hosts = lab();
    no_hosts.hosts.clear();
    let invalid_hosts = forges.create(&InputMeta::builder().name("flotilla-lab".to_string()).build(), &no_hosts).await;
    assert!(invalid_hosts.expect_err("empty aliases must be rejected").to_string().contains("hosts"));
    let mut insecure_front = lab();
    insecure_front.https_url = "http://forgejo.lab.flotilla.work".to_string();
    let invalid_front = forges.create(&InputMeta::builder().name("flotilla-lab".to_string()).build(), &insecure_front).await;
    assert!(invalid_front.expect_err("HTTPS front is required").to_string().contains("HTTPS"));
    let mut host_like_id = lab();
    host_like_id.forge_id = "lab.example".into();
    let invalid_id = forges.create(&InputMeta::builder().name("lab.example".into()).build(), &host_like_id).await;
    assert!(invalid_id.expect_err("forge ref cannot look like a host-derived service").to_string().contains("forge_id"));
}
