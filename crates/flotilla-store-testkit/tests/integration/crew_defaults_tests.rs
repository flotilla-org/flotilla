use std::collections::BTreeMap;

use flotilla_resources::*;

#[tokio::test(start_paused = true)]
async fn registered_defaults_apply_as_a_validated_definition() {
    // Intended: the manifest reconciler's dynamic application accepts the new
    // kind and rejects malformed refs before persisting desired state.
    let backend = flotilla_store::ResourceBackend::new(flotilla_store_testkit::memory_backend());
    let resolver = backend.definitions::<CrewDefaults>("flotilla");
    let meta = flotilla_resources::InputMeta::builder().name("fleet".to_string()).build();
    assert!(resolver
        .apply(
            &meta,
            &CrewDefaultsSpec {
                image: None,
                project_ref: None,
                default_workflow_ref: None,
                roles: BTreeMap::new(),
                skills: BTreeMap::from([("*".into(), vec!["a/b@testing".into()])])
            }
        )
        .await
        .is_ok());
    assert!(resolver
        .apply(
            &meta,
            &CrewDefaultsSpec {
                image: None,
                project_ref: None,
                default_workflow_ref: None,
                roles: BTreeMap::new(),
                skills: BTreeMap::from([("*".into(), vec!["../bad".into()])])
            }
        )
        .await
        .is_err());
    let document = serde_json::json!({"apiVersion":"flotilla.work/v1", "kind":"CrewDefaults", "metadata":{"name":"fleet"}, "spec":{"skills":{"*": ["a/b@testing"]}}});
    flotilla_store::apply_manifest_resource_document(&backend, "flotilla", document).await.expect("manifest reconciler applies new kind");
    assert_eq!(resolver.get("fleet").await.expect("stored definition").spec.skills["*"], ["a/b@testing"]);
}
