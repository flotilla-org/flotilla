use std::collections::BTreeSet;

use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE};
use flotilla_resources::{Forge, ForgeKind, ForgeSpec, InputMeta, RepositoryIdentity, RepositorySpec};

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

// Two path-prefixed installations on one host are distinct declarations, both admitted.
#[tokio::test(start_paused = true)]
async fn path_prefixed_forge_declarations_share_a_host() {
    let engine = EngineReads::open("home-a");
    let forges = engine.keyed::<Forge>();
    for (id, prefix) in [("lab", "lab"), ("stage", "stage")] {
        let mut forge = lab();
        forge.forge_id = id.into();
        forge.https_url = format!("https://forgejo.lab.flotilla.work/{prefix}");
        forges.create(ENGINE_NAMESPACE, &InputMeta::builder().name(id.into()).build(), forge).await.expect("path forge");
    }
    let declared: BTreeSet<_> = engine
        .listed::<Forge>()
        .definitions(ENGINE_NAMESPACE)
        .await
        .expect("forges")
        .into_iter()
        .map(|forge| forge.metadata.name)
        .collect();
    assert!(declared.contains("lab") && declared.contains("stage"), "{declared:?}");
}

// A Forge declared at another home reads here once its log arrives.
#[tokio::test(start_paused = true)]
async fn forge_definition_is_visible_from_a_replica() {
    let engine = EngineReads::open("home-a");
    let source = engine.other_home("home-b");
    source.definition::<Forge>("flotilla-lab", &lab()).await;
    engine.receive(&source);
    let replica = engine.keyed::<Forge>().get(ENGINE_NAMESPACE, "flotilla-lab").await.expect("replicated forge");
    assert_eq!(replica.spec, lab());
}

#[tokio::test(start_paused = true)]
async fn malformed_forge_definition_is_rejected_when_authored() {
    let engine = EngineReads::open("home-a");
    let forges = engine.keyed::<Forge>();
    let create = |name: &str, spec: ForgeSpec| {
        let forges = forges.clone();
        let meta = InputMeta::builder().name(name.to_string()).build();
        async move { forges.create(ENGINE_NAMESPACE, &meta, spec).await }
    };
    let wrong_name = create("other", lab()).await;
    assert!(wrong_name.expect_err("forge_id must match resource name").to_string().contains("forge_id"));
    let mut no_hosts = lab();
    no_hosts.hosts.clear();
    assert!(create("flotilla-lab", no_hosts).await.expect_err("empty aliases must be rejected").to_string().contains("hosts"));
    let mut insecure_front = lab();
    insecure_front.https_url = "http://forgejo.lab.flotilla.work".to_string();
    assert!(create("flotilla-lab", insecure_front).await.expect_err("HTTPS front is required").to_string().contains("HTTPS"));
    let mut host_like_id = lab();
    host_like_id.forge_id = "lab.example".into();
    let invalid_id = create("lab.example", host_like_id).await;
    assert!(invalid_id.expect_err("forge ref cannot look like a host-derived service").to_string().contains("forge_id"));
}
