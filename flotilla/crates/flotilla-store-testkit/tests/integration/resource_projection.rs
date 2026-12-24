use flotilla_resources::{
    Checkout, CheckoutSpec, CheckoutWorktreeSpec, Forge, Host, HostSpec, HostStatus, InputMeta, K8sResourceObject, LifecycleAuthority,
    ObservedCheckoutSpec, ResourceError, ResourceObject, AUTHORITY_LABEL,
};
use flotilla_store_testkit::fixtures::{object_meta, timestamp};

/// Host `alpha` as it is held at version 7, whose heartbeat was at the epoch's first second.
fn host() -> ResourceObject<Host> {
    let status = HostStatus { heartbeat_at: Some(timestamp(1)), ready: true, ..HostStatus::default() };
    ResourceObject { metadata: object_meta("alpha", "flotilla", "7"), spec: HostSpec::default(), status: Some(status) }
}

#[test]
fn resource_object_projects_to_k8s_object_shape() {
    let json = serde_json::to_value(host().to_k8s_object()).expect("projection should serialize");

    assert_eq!(json["apiVersion"], "flotilla.work/v1");
    assert_eq!(json["kind"], "Host");
    assert_eq!(json["metadata"]["name"], "alpha");
    assert_eq!(json["metadata"]["namespace"], "flotilla");
    assert_eq!(json["metadata"]["resourceVersion"], "7");
    assert_eq!(json["metadata"]["creationTimestamp"], "1970-01-01T00:00:01Z");
    assert_eq!(json["spec"], serde_json::to_value(HostSpec::default()).expect("spec"));
    assert_eq!(json["status"]["ready"], true);
}

#[test]
fn k8s_object_projection_roundtrips_to_typed_resource_object() {
    let object = host();
    let roundtripped = ResourceObject::<Host>::from_k8s_object(object.to_k8s_object()).expect("projection should roundtrip");
    assert_eq!((&roundtripped.metadata, &roundtripped.spec, &roundtripped.status), (&object.metadata, &object.spec, &object.status));
}

#[test]
fn convoy_ensure_crd_parses_with_expected_shape() {
    let ensure: serde_json::Value = serde_yml::from_str(include_str!("../../../flotilla-resources/src/crds/convoy_ensure.crd.yaml"))
        .expect("ConvoyEnsure CRD should parse");

    assert_eq!(ensure["metadata"]["name"], "convoyensures.flotilla.work");
    assert_eq!(ensure["spec"]["names"]["kind"], "ConvoyEnsure");
    let required = ensure["spec"]["versions"][0]["schema"]["openAPIV3Schema"]["properties"]["spec"]["required"]
        .as_array()
        .expect("required ensure fields");
    assert!(required.iter().any(|field| field == "project_ref"));
    assert!(required.iter().any(|field| field == "workflow_ref"));
    assert!(required.iter().any(|field| field == "repositories"));
    assert_eq!(
        ensure["spec"]["versions"][0]["schema"]["openAPIV3Schema"]["properties"]["status"]["properties"]["conditions"]["items"]
            ["properties"]["value"]["enum"],
        serde_json::json!(["true", "false", "unknown"])
    );
}

#[test]
fn k8s_object_projection_rejects_wrong_resource_identity() {
    let mut projected = host().to_k8s_object();
    projected.kind = "WorkflowTemplate".to_string();

    let err = ResourceObject::<Host>::from_k8s_object(projected).expect_err("wrong kind should fail");

    match err {
        ResourceError::Other { message } => assert!(message.contains("unexpected kind")),
        other => panic!("expected decode error, got {other}"),
    }
}

#[test]
fn k8s_object_projection_deserializes_kubernetes_casing() {
    let json = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Forge",
        "metadata": {
            "name": "alpha",
            "namespace": "flotilla",
            "resourceVersion": "9",
            "labels": { "app": "flotilla" },
            "annotations": { "note": "test" },
            "creationTimestamp": "2026-04-13T12:00:00Z"
        },
        "spec": {
            "forge_id": "github", "kind": "github", "hosts": ["github.com"],
            "https_url": "https://github.com", "git_ssh_host": "github.com"
        }
    });

    let projected: K8sResourceObject<Forge> = serde_json::from_value(json).expect("k8s object should deserialize");
    let object = ResourceObject::<Forge>::from_k8s_object(projected).expect("k8s object should map to typed object");

    assert_eq!(object.metadata.resource_version, "9");
    assert_eq!(object.metadata.labels["app"], "flotilla");
    assert_eq!(object.metadata.annotations["note"], "test");
}

#[test]
fn lifecycle_authority_is_stored_as_reserved_label_on_input_metadata() {
    let mut meta = InputMeta::builder().name("alpha".to_string()).build();

    meta.set_lifecycle_authority(LifecycleAuthority::Observed);

    assert_eq!(meta.labels.get(AUTHORITY_LABEL).map(String::as_str), Some("observed"));
    assert_eq!(meta.lifecycle_authority().expect("authority label should parse"), Some(LifecycleAuthority::Observed));
}

#[test]
fn lifecycle_authority_roundtrips_through_k8s_projection_labels() {
    let mut object = host();
    object.metadata.set_lifecycle_authority(LifecycleAuthority::Managed);

    let roundtripped = ResourceObject::<Host>::from_k8s_object(object.to_k8s_object()).expect("projection should roundtrip");

    assert_eq!(roundtripped.metadata.labels.get(AUTHORITY_LABEL).map(String::as_str), Some("managed"));
    assert_eq!(roundtripped.metadata.lifecycle_authority().expect("authority label should parse"), Some(LifecycleAuthority::Managed));
}

#[test]
fn checkout_spec_worktree_variant_roundtrips_through_k8s_projection() {
    let object = ResourceObject::<Checkout> {
        metadata: object_meta("checkout-a", "flotilla", "3"),
        spec: CheckoutSpec::Worktree(CheckoutWorktreeSpec {
            repo_ref: flotilla_resources::RepositoryKey("project-flotilla".to_string()),
            env_ref: "env-a".to_string(),
            r#ref: "feature-a".to_string(),
            base_ref: None,
            target_path: "/worktrees/feature-a".to_string(),
            clone_ref: "clone-a".to_string(),
        }),
        status: None,
    };

    let json = serde_json::to_value(object.to_k8s_object()).expect("checkout projection should serialize");
    assert_eq!(json["spec"]["kind"], "worktree");
    assert_eq!(json["spec"]["env_ref"], "env-a");
    assert_eq!(json["spec"]["target_path"], "/worktrees/feature-a");
    assert_eq!(json["spec"]["clone_ref"], "clone-a");

    let roundtripped = ResourceObject::<Checkout>::from_k8s_object(serde_json::from_value(json).expect("deserialize checkout"))
        .expect("checkout projection should roundtrip");
    assert_eq!(roundtripped.spec, object.spec);
}

#[test]
fn checkout_spec_observed_variant_carries_only_observed_facts() {
    let object = ResourceObject::<Checkout> {
        metadata: object_meta("checkout-a", "flotilla", "3"),
        spec: CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: "main".to_string(),
            path: "/Users/dev/flotilla".to_string(),
            repo_ref: flotilla_resources::RepositoryKey("project-flotilla".to_string()),
            host_ref: "host-01".to_string(),
            is_main: true,
        }),
        status: None,
    };

    let json = serde_json::to_value(object.to_k8s_object()).expect("checkout projection should serialize");
    assert_eq!(json["spec"]["kind"], "observed");
    assert_eq!(json["spec"]["ref"], "main");
    assert_eq!(json["spec"]["path"], "/Users/dev/flotilla");
    assert_eq!(json["spec"]["repo_ref"], "project-flotilla");
    assert_eq!(json["spec"]["is_main"], true);
    assert!(json["spec"].get("env_ref").is_none(), "observed checkout should not carry env_ref");
    assert!(json["spec"].get("target_path").is_none(), "observed checkout should not carry target_path");

    let roundtripped = ResourceObject::<Checkout>::from_k8s_object(serde_json::from_value(json).expect("deserialize checkout"))
        .expect("checkout projection should roundtrip");
    assert_eq!(roundtripped.spec, object.spec);
}
