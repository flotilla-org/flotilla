use drydock_protocol::*;

// One published document derives from the same handlers used by host and server.
#[test]
fn checked_in_openapi_does_not_drift() {
    assert_eq!(drydock_client::api::openapi_json(), include_str!("../../../openapi.json"));
}

// Real Serde values cross the shared configuration, discovery and resource seam;
// counterexamples must fail without language-specific schema mirrors.
#[test]
fn serialized_values_match_the_document() {
    let document = drydock_client::api::openapi();
    let components = serde_json::to_value(document.components.unwrap()).unwrap();
    let config = Configuration {
        providers: [(
            "opaque /%".into(),
            ProviderConfiguration { module: "reference".into(), settings: Default::default(), credential: None, ..Default::default() },
        )]
        .into(),
    };
    let hello = Hello {
        protocol_version: PROTOCOL_VERSION.into(),
        host_version: "test".into(),
        loadable_modules: vec![],
        publication: None,
        tells_declarations: false,
    };
    let environment = Environment {
        resources: None,
        caller: None,
        id: "opaque /%".into(),
        label: None,
        provider: "opaque /%".into(),
        state: Observation::Running,
        granted_size: None,
        egress: Enforcement::Advisory,
        platform: None,
        egress_measured: true,
        egress_policy: Some("raw-policy".into()),
        timestamp: Some("2026-01-01T00:00:00Z".parse().unwrap()),
        vendor: None,
        mounts: None,
        image_user: None,
        devices: vec![],
        disk: None,
    };
    let size = Size { cpus: 1., memory_bytes: 1024, disk_bytes: None };
    let prepared = Prepared {
        provider: "a".into(),
        id: "opaque".into(),
        platform: Platform::new("linux", "amd64"),
        image_digest: "image".into(),
        tools_digest: "tools".into(),
        image_user: None,
    };
    let samples = [
        (
            "PrepareRequest",
            serde_json::to_value(PrepareRequest {
                image_digest: "image".into(),
                tools_digest: "tools".into(),
                size: size.clone(),
                platform: Some(prepared.platform.clone()),
                route: None,
                image_pull: None,
            })
            .unwrap(),
            serde_json::json!({"image_digest":"","tools_digest":"tools","size":{"cpus":1,"memory_bytes":0}}),
        ),
        (
            "ProvisionRequest",
            serde_json::to_value(ProvisionRequest {
                caller: None,
                label: "opaque".into(),
                prepared,
                size,
                egress: EgressRequest::default(),
                ssh_public_key: None,
                mounts: vec![],
                devices: vec![],
                overcommit: None,
            })
            .unwrap(),
            serde_json::json!({"label":""}),
        ),
        (
            "ExecRequest",
            serde_json::to_value(ExecRequest { command: vec!["cat".into(), "".into()], user: None }).unwrap(),
            serde_json::json!({"command":[""]}),
        ),
        ("Port", serde_json::json!(65535), serde_json::json!(0)),
        ("Port", serde_json::json!(1), serde_json::json!(65536)),
        ("Cidr", serde_json::to_value("2001:db8::/128".parse::<Cidr>().unwrap()).unwrap(), serde_json::json!("1.2.3.999/2")),
        ("Configuration", serde_json::to_value(config).unwrap(), serde_json::json!({"providers":{"p":{"module":false}}})),
        ("Hello", serde_json::to_value(hello).unwrap(), serde_json::json!({"protocol_version":false})),
        ("Environment", serde_json::to_value(environment).unwrap(), serde_json::json!({"id":5})),
        ("Reach", serde_json::to_value(Reach::Relay { path: "/opaque/path".into() }).unwrap(), serde_json::json!({"kind":"relay"})),
        ("ResumeToken", serde_json::to_value(ResumeToken { token: Secret::new("test-only") }).unwrap(), serde_json::json!({"token":5})),
    ];
    for (schema, valid, invalid) in samples {
        let root = serde_json::json!({"$ref":format!("#/components/schemas/{schema}"), "components":components});
        let validator = jsonschema::draft202012::new(&root).unwrap();
        assert!(validator.is_valid(&valid), "{schema}: {valid}");
        assert!(!validator.is_valid(&invalid), "{schema}: {invalid}");
    }
}

// A provision's failure answer, each error class with each thing it can
// leave, is what the document declares for its status and reads back the
// same; an answer that does not say what it left is refused by both.
#[test]
fn provision_failures_match_the_document() {
    let document = serde_json::to_value(drydock_client::api::openapi()).unwrap();
    let components = &document["components"];
    let errors = [
        ProtocolError::not_found("r"),
        ProtocolError::Refused { reason: "r".into() },
        ProtocolError::unavailable("r", Some(3)),
        ProtocolError::RateLimited { reason: "r".into(), retry_after: Some(2) },
        ProtocolError::QuotaExhausted { reason: "r".into(), refusals: vec![] },
        ProtocolError::CredentialRejected { reason: "r".into() },
        ProtocolError::CommandFailed { reason: "r".into(), exit_code: 7, output: Secret::new("output") },
        ProtocolError::Internal { reason: "r".into(), provider_error: "detail".into() },
    ];
    let lefts = [Left::Made { provider: "p".into(), id: "e".into() }, Left::None, Left::Unknown];
    for error in errors {
        let schema = &components["responses"][format!("ProvisionError{}", error.status())]["content"]["application/json"]["schema"];
        let validator = jsonschema::draft202012::new(&serde_json::json!({"allOf": [schema], "components": components})).unwrap();
        for left in &lefts {
            let failure = ProvisionFailure { error: error.clone(), left: left.clone() };
            let wire = serde_json::to_value(&failure).unwrap();
            assert!(validator.is_valid(&wire), "{wire}");
            assert_eq!(serde_json::from_value::<ProvisionFailure>(wire).unwrap(), failure);
        }
        let silent = serde_json::to_value(&error).unwrap();
        assert!(!validator.is_valid(&silent), "{silent}");
        assert!(serde_json::from_value::<ProvisionFailure>(silent).is_err());
    }
}
