use std::collections::BTreeSet;

use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE};
use flotilla_resources::{Forge, ForgeKind, ForgeSpec, InputMeta};
use hegel::generators as gs;

fn declaration(id: &str, host: &str, path: &str) -> ForgeSpec {
    ForgeSpec::builder()
        .forge_id(id.into())
        .kind(ForgeKind::Forgejo)
        .hosts(BTreeSet::from([host.into()]))
        .https_url(format!("https://{host}{path}"))
        .git_ssh_host(host.into())
        .build()
}

// #2159: overlap means a shared issue-service URL, including canonical hosts,
// declared aliases and SSH aliases, with exact installation path boundaries.
#[hegel::test]
fn overlap_matches_shared_issue_services(tc: hegel::TestCase) {
    // Cross empty, trailing slash, sibling, textual-prefix and nested paths;
    // draw each host source separately and vary hostname case.
    let paths = ["", "/", "/forge", "/forge/", "/forgejo", "/forge/nested", "/other"];
    let left_path = paths[tc.draw(gs::integers::<usize>().min_value(0).max_value(paths.len() - 1))];
    let right_path = paths[tc.draw(gs::integers::<usize>().min_value(0).max_value(paths.len() - 1))];
    let shared = tc.draw(gs::booleans());
    let source = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
    let mut left = declaration("left", "left.example", left_path);
    let right = declaration("right", "RIGHT.example", right_path);
    if shared {
        match source {
            0 => left.https_url = format!("https://right.example{left_path}"),
            1 => {
                left.hosts.insert("right.example".into());
            }
            _ => left.git_ssh_host = "right.example".into(),
        }
    }
    let expected = shared && left_path.trim_end_matches('/') == right_path.trim_end_matches('/');
    assert_eq!(left.overlaps_issue_service(&right), expected);
    assert_eq!(right.overlaps_issue_service(&left), expected, "symmetric ownership");
}

fn meta(name: &str) -> InputMeta {
    InputMeta::builder().name(name.into()).build()
}

// Behaviour: a Forge declaration that would share an issue service with another visible one is
// refused on every write path, leaving the original usable; a declaration may update itself.
#[tokio::test]
async fn overlapping_declarations_are_refused_on_write() {
    let engine = EngineReads::open("home-a");
    let forges = engine.keyed::<Forge>();
    let first = declaration("first", "forge.example", "/forge");
    let created = forges.create(ENGINE_NAMESPACE, &meta("first"), first.clone()).await.expect("first installation");
    let mut duplicate = declaration("duplicate", "other.example", "/forge/");
    duplicate.hosts.insert("FORGE.example".into());
    assert!(forges
        .create(ENGINE_NAMESPACE, &meta("duplicate"), duplicate.clone())
        .await
        .expect_err("alias overlap refused")
        .to_string()
        .contains("first"));
    assert!(matches!(forges.get(ENGINE_NAMESPACE, "duplicate").await, Err(flotilla_resources::ResourceError::NotFound { .. })));
    forges.update(ENGINE_NAMESPACE, &meta("first"), &created.metadata.resource_version, first).await.expect("self reapply permitted");
    for (id, path) in [("sibling", "/other"), ("textual", "/forgejo"), ("nested", "/forge/nested")] {
        let spec = declaration(id, "forge.example", path);
        let object = forges.create(ENGINE_NAMESPACE, &meta(id), spec.clone()).await.expect("distinct installation");
        let mut colliding = spec;
        colliding.https_url = "https://forge.example/forge".into();
        assert!(
            forges.update(ENGINE_NAMESPACE, &meta(id), &object.metadata.resource_version, colliding).await.is_err(),
            "update cannot introduce overlap"
        );
        assert_eq!(forges.get(ENGINE_NAMESPACE, id).await.expect("unchanged object").spec.https_url, object.spec.https_url);
    }
    // A document applied by an operator or a manifest meets the same refusal.
    let document = serde_json::json!({"apiVersion":"flotilla.work/v1", "kind":"Forge", "metadata":{"name":"duplicate"}, "spec": duplicate});
    assert!(engine.apply(ENGINE_NAMESPACE, document).await.is_err());
}

// Behaviour: the built-in GitHub installation is a fallback: one explicit owner replaces it, and a
// second explicit owner is refused.
#[tokio::test]
async fn one_declaration_overrides_the_builtin_github() {
    let engine = EngineReads::open("home-a");
    let forges = engine.keyed::<Forge>();
    let mut github = declaration("public", "github.com", "");
    github.kind = ForgeKind::Github;
    forges.create(ENGINE_NAMESPACE, &meta("public"), github.clone()).await.expect("explicit builtin override");
    let mut second = github;
    second.forge_id = "second-public".into();
    assert!(forges.create(ENGINE_NAMESPACE, &meta("second-public"), second).await.is_err());
}

// Behaviour: admission weighs the declarations other homes hold, and a declaration deleted at its
// home releases its issue service.
#[tokio::test]
async fn admission_weighs_other_homes_declarations() {
    let engine = EngineReads::open("home-a");
    let forges = engine.keyed::<Forge>();
    let remote = engine.other_home("home-b");
    let remote_spec = declaration("remote", "replica.example", "/installation");
    remote.definition::<Forge>("remote", &remote_spec).await;
    let retiring = declaration("retiring", "retired.example", "/installation");
    remote.definition::<Forge>("retiring", &retiring).await;
    engine.receive(&remote);
    let mut collision = remote_spec;
    collision.forge_id = "local-collision".into();
    assert!(forges.create(ENGINE_NAMESPACE, &meta("local-collision"), collision).await.is_err());

    remote.delete_definition::<Forge>("retiring").await;
    engine.receive(&remote);
    let mut replacement = retiring;
    replacement.forge_id = "replacement".into();
    forges.create(ENGINE_NAMESPACE, &meta("replacement"), replacement).await.expect("deletion releases ownership");
}

// Behaviour: two concurrent local admissions cannot both acquire the same issue service.
#[tokio::test]
async fn concurrent_admissions_admit_one() {
    let engine = EngineReads::open("home-a");
    let forges = engine.keyed::<Forge>();
    let (meta_a, meta_b) = (meta("race-a"), meta("race-b"));
    let (a, b) = tokio::join!(
        forges.create(ENGINE_NAMESPACE, &meta_a, declaration("race-a", "race.example", "")),
        forges.create(ENGINE_NAMESPACE, &meta_b, declaration("race-b", "race.example", ""))
    );
    assert_ne!(a.is_ok(), b.is_ok(), "one atomic admission wins");
}
