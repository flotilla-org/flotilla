use drydock_protocol::*;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn fixture<T: Serialize + DeserializeOwned>(value: Value) {
    let decoded: T = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), value);
}

// Literal fixtures independently pin every variant of the externally tagged wire families.
// Empty strings/lists, omitted options and nested reasons exercise their boundary shapes.
#[test]
fn tagged_wire_fixtures() {
    for value in [
        json!({"state":"running"}),
        json!({"state":"stopped","cause":"paused_by_provider"}),
        json!({"state":"gone","cause":{"kind":"missing_on_list"}}),
        json!({"state":"unknown","reason":"provider_api_error"}),
        json!({"state":"unknown","reason":"provider_state_unknown"}),
    ] {
        fixture::<Observation>(value);
    }
    for value in [
        json!({"kind":"ssh","endpoint":"h:22","user":"u","host_key":"k","reverse_forwards":true}),
        json!({"kind":"ssh","endpoint":"h:22","user":"u","host_key":"k","reverse_forwards":false}),
        json!({"kind":"dial","url":"wss://h","token":"secret","expires_at":"2026-10-19T00:00:00Z"}),
        json!({"kind":"dial","url":"wss://h","token":"secret"}),
        json!({"kind":"dial","url":"https://h","token":"secret","headers":{"x-edge-token":"edge"},"expires_at":"2026-10-19T00:00:00Z"}),
        json!({"kind":"relay","path":"/relay"}),
    ] {
        fixture::<Reach>(value);
    }
    // An expiry the vendor does not state is left off the wire, not sent as null.
    let unstated = Reach::Dial { url: "wss://h".into(), token: Secret::new("secret"), headers: Default::default(), expires_at: None };
    assert!(serde_json::to_value(&unstated).unwrap().get("expires_at").is_none());
    // So is a size the vendor does not state on a running event.
    assert_eq!(serde_json::to_value(EventKind::Running { granted_size: None }).unwrap(), json!({"kind":"running"}));
    // A host that says nothing about reverse forwards does not accept them.
    let reach: Reach = serde_json::from_value(json!({"kind":"ssh","endpoint":"h:22","user":"u","host_key":"k"})).unwrap();
    assert!(matches!(reach, Reach::Ssh { reverse_forwards: false, .. }));
    for value in [
        json!({"mode":"open"}),
        json!({"mode":"deny_all","direct":[]}),
        json!({"mode":"deny_all","direct":[{"kind":"host_port","host":"h","port":65535},{"kind":"cidr","cidr":"::/0"}]}),
    ] {
        fixture::<EgressRequest>(value);
    }
    fixture::<Configuration>(json!({"providers":{
        "a":{"module":"m","settings":{"nested":{"n":1}},"credential":{"env":"TOKEN"}},
        "b":{"module":"m","settings":{},"credential":{"file":"~/token","json_field":"token"}},
        "host":{"module":"m","settings":{}}
    }}));
    fixture::<ObserveRecord>(json!({"type":"snapshot","cursor":"","environments":[]}));
    // Partial snapshots explicitly mark unavailable providers; legacy complete snapshots omit the map.
    fixture::<ObserveRecord>(json!({"type":"snapshot","cursor":"c","environments":[],
        "unavailable_providers":{"a":{"kind":"unavailable","reason":"not ready"}}}));
    for event in [
        json!({"kind":"created"}),
        json!({"kind":"running","granted_size":{"cpus":1.0,"memory_bytes":0}}),
        json!({"kind":"running"}),
        json!({"kind":"size_changed","granted_size":{"cpus":2.0,"memory_bytes":0}}),
        json!({"kind":"stopped","cause":"guest_halted"}),
        json!({"kind":"paused","cause":"paused_by_provider"}),
        json!({"kind":"resumed"}),
        json!({"kind":"gone","cause":{"kind":"destroyed_by_request"}}),
    ] {
        fixture::<ObserveRecord>(json!({"type":"event","event":{"cursor":"c","id":"usage","provider":"p",
            "timestamp":"2026-10-19T00:00:00Z","timestamp_source":"provider","event":event}}));
    }
    // Exposures: the agreed request and response layouts (drydock#132), with
    // nothing that names SSH, keys, tokens or how the bytes travel.
    for event in [
        json!({"kind":"exposure","direction":"inward","name":"cleat","ready":false,
            "error":{"code":"vessel_unreachable","reason":"r"}}),
        json!({"kind":"exposure","direction":"outward","name":"lab","ready":false,"removed":true}),
        json!({"kind":"exposure","direction":"inward","name":"cleat","ready":true}),
    ] {
        fixture::<ObserveRecord>(json!({"type":"event","event":{"cursor":"c","id":"e","provider":"p","label":"l",
            "timestamp":"2026-10-19T00:00:00Z","timestamp_source":"adaptor","event":event}}));
    }
    fixture::<InwardRequest>(json!({"target":{"unix":"/run/cleat/cleat.sock"}}));
    fixture::<InwardRequest>(json!({"target":{"tcp":"127.0.0.1:8080"}}));
    fixture::<Inward>(json!({"name":"cleat","target":{"unix":"/run/cleat/cleat.sock"},
        "local":{"unix":"/run/drydock/exposures/e/cleat.sock"},"ready":true}));
    fixture::<OutwardRequest>(json!({"guest":{"unix":"/run/flotilla/crew.sock"},"destination":{"unix":"/srv/crew.sock"}}));
    fixture::<OutwardRequest>(json!({"guest":{"name":"forgejo.lab.flotilla.work","port":443},
        "destination":{"tcp":"forgejo.lab.flotilla.work:443"}}));
    fixture::<Outward>(json!({"name":"lab","guest":{"name":"forgejo.lab.flotilla.work","port":443},
        "destination":{"tcp":"forgejo.lab.flotilla.work:443"},"address":"127.77.0.1:443","resolved":"10.0.0.5:443",
        "ready":false,"error":{"code":"not_running","reason":"r"}}));
    for code in ["not_running", "vessel_unreachable", "refused", "unresolved"] {
        fixture::<ExposureError>(json!({"code":code,"reason":""}));
    }
}

// Secret Debug must redact through enclosing types; JSON must retain the transport value.
#[test]
fn secret_debug_redacts_without_changing_wire() {
    let value = "sensitive-token";
    let secret = Secret::new(value);
    let refresh = CredentialRefresh { value: secret.clone() };
    let headers = [("x-edge-token".to_owned(), secret.clone())].into();
    let reach =
        Reach::Dial { url: "tcp://h".into(), token: secret.clone(), headers, expires_at: Some("2026-10-19T00:00:00Z".parse().unwrap()) };
    let pull = RegistryCredential { username: "u".into(), secret: secret.clone() };
    let resume = ResumeToken { token: secret };
    for debug in [format!("{refresh:?}"), format!("{reach:?}"), format!("{resume:?}"), format!("{pull:?}")] {
        assert!(!debug.contains(value));
        assert!(debug.contains("[REDACTED]"));
    }
    assert_eq!(serde_json::to_value(refresh).unwrap(), json!({"value":value}));
}

// Additive unknown fields are accepted, but unknown enum variants fail closed at version skew.
#[test]
fn compatibility_policy() {
    let value: Readiness = serde_json::from_value(json!({"status":"ready","future":true})).unwrap();
    assert_eq!(value, Readiness::Ready);
    assert!(serde_json::from_value::<Readiness>(json!({"status":"future"})).is_err());
    assert!(serde_json::from_value::<GoneCause>(json!({"kind":"future"})).is_err());
    assert_eq!(serde_json::from_value::<ResumeToken>(json!({"token":"a","future":true})).unwrap().token.expose(), "a");
}

// Version negotiation must reject every mismatch, including empty and deceptively similar versions.
#[test]
fn hello_requires_exact_protocol_version() {
    // Version 1 assumes every snapshot is complete and must reject version 2 semantics.
    let old = Hello {
        protocol_version: "1".into(),
        host_version: "test".into(),
        loadable_modules: vec![],
        publication: None,
        tells_declarations: false,
    };
    assert!(!old.is_compatible());
    for version in [PROTOCOL_VERSION, "", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9.0.0", "9 "] {
        let hello = Hello {
            protocol_version: version.into(),
            host_version: "test".into(),
            loadable_modules: vec![],
            publication: None,
            tells_declarations: false,
        };
        assert_eq!(hello.is_compatible(), version == PROTOCOL_VERSION);
    }
}

// Approved protocol 4 uses explicit progress phases, UCUM units and exact
// decimal money. Resource additions are gated by the exact protocol version.
#[test]
fn progress_and_neutral_resource_wire() {
    for phase in ["preparing", "starting", "stopping", "reconfiguring", "destroying"] {
        fixture::<Observation>(json!({"state":"transitioning","phase":phase}));
    }
    fixture::<UsageMeasurements>(
        json!({"scope":{"kind":"organization","id":"opaque/eu"},"resources":{"cpu":{"amount":123.0,"unit":"{vCPU}.s"}},"cost":{"amount":"9007199254740993.000001","currency":"USD"}}),
    );
    fixture::<ResourceQuota>(json!({"key":{"region":"eu","class":"container","resource":"memory"},"unit":"By","in_use":0.0}));
    for amount in [json!(0.12), json!("NaN"), json!("-1"), json!("1e"), json!("e3"), json!(""), json!("1."), json!("1e+-3")] {
        assert!(serde_json::from_value::<Cost>(json!({"amount":amount,"currency":"USD"})).is_err());
    }
    // A vendor's number text passes through as given, exponent included.
    for amount in ["1e3", "1.5E-7", "0.25e+2"] {
        let cost: Cost = serde_json::from_value(json!({"amount":amount,"currency":"USD"})).unwrap();
        assert_eq!(cost.amount, amount);
    }
    assert!(serde_json::from_value::<ResourceKind>(json!("vendor_magic")).is_err());
}

// Exact decimal strings roundtrip without arithmetic. The generator spans all
// u64 whole parts, including values beyond 2^53, plus nine fractional digits.
#[hegel::test]
fn exact_cost_roundtrips(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let whole = tc.draw(gs::integers::<u64>());
    let cost = Cost { amount: format!("{whole}.123456789"), currency: "EUR".into() };
    let encoded = serde_json::to_string(&cost).unwrap();
    assert_eq!(serde_json::from_str::<Cost>(&encoded).unwrap(), cost);
    assert!(!ResourceKind::Cpu.accepts_unit("By"));
    assert!(ResourceKind::Memory.accepts_unit("By.s"));
}

// Every image route and refusal variant has one pinned wire shape; a request
// may name a route and carry pull access, and omits both by default.
#[test]
fn image_route_wire_shapes() {
    for value in [
        json!({"route":"provider_push","protocol":"oci_distribution","credential_lifetime_seconds":3600,"tools_layer":"host"}),
        json!({"route":"provider_push","protocol":"oci_distribution","tools_layer":"host"}),
        json!({"route":"registry_pull","auth":"basic","registration":"provider_api","digest_references":true,"tools_layer":"provider"}),
        json!({"route":"registry_pull","auth":"anonymous","registration":"not_required","digest_references":false,"tools_layer":"provider"}),
        json!({"route":"registry_pull","auth":"basic","registration":"per_request","digest_references":true,"tools_layer":"host"}),
        json!({"route":"remote_build","input":"dockerfile","multi_stage":false,"tools_layer":"provider"}),
        json!({"route":"registry_pull","auth":"basic","registration":"provider_api","digest_references":true,"tools_layer":"upload"}),
    ] {
        fixture::<ImageRoute>(value);
    }
    for value in [
        json!({"kind":"image_refused","reason":"r","refusal":{"cause":"unsupported_platform","platform":{"os":"linux","architecture":"arm64"}}}),
        json!({"kind":"image_refused","reason":"r","refusal":{"cause":"too_large","bytes":2,"limit_bytes":1}}),
        json!({"kind":"image_refused","reason":"r","refusal":{"cause":"push_credential_expired"}}),
    ] {
        fixture::<ProtocolError>(value);
    }
    let size = json!({"cpus": 1.0, "memory_bytes": 1024});
    fixture::<PrepareRequest>(json!({"size": size, "route": "registry_pull", "image_pull": {"username": "u", "secret": "s"},
        "image_digest": "image", "tools_digest": "tools"}));
    for route in [ImageRouteKind::ProviderPush, ImageRouteKind::RegistryPull, ImageRouteKind::RemoteBuild] {
        assert_eq!(route.to_string().parse::<ImageRouteKind>().unwrap(), route);
        assert_eq!(serde_json::to_value(route).unwrap(), json!(route.to_string()));
    }
    assert!("push".parse::<ImageRouteKind>().is_err());
}

// The platform is recorded at prepare: prepared forms require it, requests and
// environments may omit it, and capabilities without platforms decode as none.
#[test]
fn platform_wire_shapes() {
    let amd64 = json!({"os": "linux", "architecture": "amd64"});
    let size = json!({"cpus": 1.0, "memory_bytes": 1024});
    fixture::<Prepared>(json!({"provider": "p", "id": "i", "platform": amd64, "image_digest": "image", "tools_digest": "tools"}));
    assert!(
        serde_json::from_value::<Prepared>(json!({"provider": "p", "id": "i", "image_digest": "image", "tools_digest": "tools"})).is_err()
    );
    fixture::<PrepareRequest>(json!({"size": size, "platform": amd64, "image_digest": "image", "tools_digest": "tools"}));
    fixture::<PrepareRequest>(json!({"size": size, "image_digest": "image", "tools_digest": "tools"}));
    let environment = json!({"id": "e", "provider": "p", "state": {"state": "running"}, "egress": "advisory"});
    fixture::<Environment>(environment.clone());
    let mut recorded = environment;
    recorded["platform"] = amd64;
    fixture::<Environment>(recorded);
}

// Platform names become agent build file and variable names, so decoding
// accepts only plain lowercase OCI names; parsing takes os/architecture.
#[test]
fn platform_names_are_plain_oci_names() {
    let platform = |os: &str, architecture: &str| serde_json::from_value::<Platform>(json!({"os": os, "architecture": architecture}));
    assert_eq!(platform("linux", "arm64").unwrap(), Platform::new("linux", "arm64"));
    for (os, architecture) in [("", "amd64"), ("Linux", "amd64"), ("linux", "../x"), ("linux", "amd 64"), ("linux", &"a".repeat(33))] {
        assert!(platform(os, architecture).is_err(), "{os}/{architecture}");
    }
    assert_eq!("linux/amd64".parse::<Platform>().unwrap(), Platform::new("linux", "amd64"));
    assert_eq!(Platform::new("linux", "amd64").to_string(), "linux/amd64");
    for text in ["linux", "linux/", "/amd64", "Linux/amd64", "linux/amd64/v8"] {
        assert!(text.parse::<Platform>().is_err(), "{text}");
    }
}

// Absent optional fields are omitted on output, never written as `null`.
#[test]
fn absent_optional_fields_are_omitted() {
    let environment: Environment =
        serde_json::from_value(json!({"id": "e", "provider": "p", "state": {"state": "running"}, "egress": "advisory"})).unwrap();
    let written = serde_json::to_value(&environment).unwrap();
    for field in ["label", "granted_size", "platform", "timestamp", "egress_policy"] {
        assert!(written.get(field).is_none(), "{field} was written");
    }
    assert_eq!(serde_json::to_value(serde_json::from_value::<Quota>(json!({})).unwrap()).unwrap(), json!({}));
}

// Readers accept an omitted optional field and an explicit `null` alike.
#[test]
fn readers_accept_omitted_and_null_optional_fields() {
    let omitted = json!({"id": "e", "provider": "p", "state": {"state": "running"}, "egress": "advisory"});
    let nulled = json!({"id": "e", "label": null, "provider": "p", "state": {"state": "running"}, "granted_size": null, "platform": null,
        "timestamp": null, "egress_policy": null, "egress": "advisory"});
    let from_omitted: Environment = serde_json::from_value(omitted).unwrap();
    assert_eq!(from_omitted, serde_json::from_value(nulled).unwrap());
    assert_eq!(from_omitted.label, None);
    let quota: Quota = serde_json::from_value(json!({"credits_remaining": null, "credit_unit": null})).unwrap();
    assert_eq!(quota, serde_json::from_value(json!({})).unwrap());
}

// A module's declared egress model is data on the wire: every shape, site and
// side effect survives a round trip. The generator draws any subset of shapes
// in any order (including none and duplicates), every enforcement site, zero to
// three side effects over every destination kind, both mutability answers, and
// empty or present sources, which are omitted from the wire when empty.
#[hegel::test]
fn egress_model_roundtrips(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let shapes =
        [EgressShape::Open, EgressShape::DenyAll, EgressShape::AllowAddresses, EgressShape::AllowDomains, EgressShape::ExplicitProxy];
    let shape = |tc: &hegel::TestCase| shapes[tc.draw(gs::integers::<usize>().max_value(shapes.len() - 1))];
    let destinations = [
        json!({"kind":"cidr","cidr":"8.8.8.8/32"}),
        json!({"kind":"host","host":"dns.google"}),
        json!({"kind":"host_port","host":"8.8.4.4","port":53}),
    ];
    let side_effects = (0..tc.draw(gs::integers::<usize>().max_value(3)))
        .map(|_| EgressSideEffect {
            shapes: (0..tc.draw(gs::integers::<usize>().max_value(3))).map(|_| shape(&tc)).collect(),
            opens: (0..tc.draw(gs::integers::<usize>().max_value(3)))
                .map(|_| serde_json::from_value(destinations[tc.draw(gs::integers::<usize>().max_value(2))].clone()).unwrap())
                .collect(),
            note: tc.draw(gs::sampled_from(vec![String::new(), "allowing a domain also opens 8.8.8.8".into()])),
        })
        .collect();
    let model = EgressModel {
        shapes: (0..tc.draw(gs::integers::<usize>().max_value(6))).map(|_| shape(&tc)).collect(),
        enforced: [EnforcementSite::None, EnforcementSite::OutsideGuest, EnforcementSite::InsideGuest]
            [tc.draw(gs::integers::<usize>().max_value(2))],
        side_effects,
        mutable_while_running: tc.draw(gs::booleans()),
        sources: (0..tc.draw(gs::integers::<usize>().max_value(2))).map(|i| format!("https://vendor.example/docs/{i}")).collect(),
    };
    let capability = EgressCapability { routes: vec![EgressRoute::Open], model };
    let encoded = serde_json::to_value(&capability).unwrap();
    assert_eq!(encoded["model"].get("side_effects").is_none(), capability.model.side_effects.is_empty());
    assert_eq!(encoded["model"].get("sources").is_none(), capability.model.sources.is_empty());
    for (effect, wire) in capability.model.side_effects.iter().zip(encoded["model"]["side_effects"].as_array().into_iter().flatten()) {
        assert_eq!(wire.get("opens").is_none(), effect.opens.is_empty());
    }
    assert_eq!(serde_json::from_value::<EgressCapability>(encoded).unwrap(), capability);
}

// Every egress shape and enforcement site has one pinned wire name, and the
// retired `enforcement` claim is no longer a capability: a reader refuses a
// capability that carries it in place of a model.
#[test]
fn egress_model_wire_shapes() {
    fixture::<EgressCapability>(json!({"routes":["none","explicit_proxy"],"model":{
        "shapes":["open","deny_all","allow_addresses","allow_domains","explicit_proxy"],
        "enforced":"outside_guest",
        "side_effects":[{"shapes":["allow_domains"],"opens":[{"kind":"cidr","cidr":"8.8.8.8/32"}],"note":"DNS"},{"shapes":["deny_all","allow_domains"],"note":"unnamed"}],
        "mutable_while_running":true,
        "sources":["https://vendor.example/docs"]}}));
    for site in ["none", "outside_guest", "inside_guest"] {
        fixture::<EgressModel>(json!({"shapes":[],"enforced":site,"mutable_while_running":false}));
    }
    assert!(serde_json::from_value::<EgressModel>(json!({"shapes":["future"],"enforced":"none","mutable_while_running":false})).is_err());
    assert!(serde_json::from_value::<EgressCapability>(json!({"routes":[],"enforcement":"advisory"})).is_err());
    // A side effect's destinations are validated like any other destination.
    assert!(
        serde_json::from_value::<EgressSideEffect>(json!({"shapes":[],"opens":[{"kind":"cidr","cidr":"8.8.8.8/33"}],"note":""})).is_err()
    );
}

// A guest file is an absolute, normal path naming a file, without NUL, and
// read, write and execute bits only; anything else is refused at decoding.
#[test]
fn guest_file_paths_and_modes() {
    let file = |path: &str, mode: u32| serde_json::from_value::<GuestFile>(json!({"path": path, "mode": mode}));
    assert_eq!(file("/opt/drydock/drydock-agent", 0o755).unwrap(), GuestFile { path: "/opt/drydock/drydock-agent".into(), mode: 0o755 });
    assert!(file("/x", 0o777).is_ok());
    for (path, mode) in [
        ("opt/drydock/agent", 0o755),
        ("/opt/drydock/", 0o755),
        ("/", 0o755),
        ("/a\0b", 0o755),
        ("", 0o755),
        ("/x", 0o1000),
        ("/a//b", 0o755),
        ("/a/./b", 0o755),
        ("/a/../etc/x", 0o755),
    ] {
        assert!(file(path, mode).is_err(), "{path:?} {mode:o}");
    }
}

// A user is two decimal numbers around one colon; anything else, names
// included, is refused at decoding and never reaches a module.
#[test]
fn users_are_uid_and_gid_in_numbers() {
    let exec = |user: &str| serde_json::from_value::<ExecRequest>(json!({"command": ["id"], "user": user}));
    assert_eq!(exec("1000:100").unwrap().user, Some(User { uid: 1000, gid: 100 }));
    fixture::<ExecRequest>(json!({"command": ["id"], "user": "0:0"}));
    for user in ["root", "1000", "1000:", ":100", "1000:100:1", "-1:0", "+1:0", " 1:0", "1:0 ", "4294967296:0", "1;rm:0"] {
        assert!(exec(user).is_err(), "{user:?}");
    }
}

// #5975: a limit names an operation by one of the names builds have sent
// since limits were stated; any other is refused, not given the default time.
#[test]
fn a_time_limit_names_a_known_operation() {
    for operation in ["prepare", "provision", "reach", "suspend", "pause", "resume", "export", "files", "destroy"] {
        fixture::<TimeLimit>(json!({"operation": operation, "seconds": 5}));
    }
    assert!(serde_json::from_value::<TimeLimit>(json!({"operation": "provison", "seconds": 5})).is_err());
}

// #5975: an instance sets one value, or a default and what a request may ask
// for instead; `overcommit = true` means what it did before it could be bounded.
#[test]
fn an_instance_chooses_a_value_or_what_a_request_may_choose() {
    let choice = |set: Value| serde_json::from_value::<OvercommitSetting>(set).unwrap().choice();
    let (only, open) = (choice(json!(1.5)), choice(json!({"default": false, "most": 1.5})));
    assert_eq!((only.default.of(100), open.default.of(100), choice(json!(true)).default.of(100)), (150, 100, u64::MAX));
    for choice in [only, open] {
        assert!(choice.allows(Overcommit::No) && choice.allows(Overcommit::Times(1.5)));
        assert!(!choice.allows(Overcommit::Times(1.6)) && !choice.allows(Overcommit::Unbounded));
    }
    assert!(serde_json::from_value::<OvercommitSetting>(json!(0.5)).is_err());

    let choice = |set: Value| serde_json::from_value::<HoldSetting>(set).unwrap().choice();
    assert!(choice(json!("count")).allows(Hold::Count) && !choice(json!("count")).allows(Hold::Limit));
    assert!(choice(json!({"default": "limit", "allow": ["count"]})).allows(Hold::Count));
}
