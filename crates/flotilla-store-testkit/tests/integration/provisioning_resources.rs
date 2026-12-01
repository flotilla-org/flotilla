use flotilla_resources::{
    Host, HostDirectEnvironmentSpec, Selector, TerminalBrief, TerminalCrewContext, TerminalSessionSource, TerminalSessionSpec,
};

#[test]
fn host_direct_environment_spec_is_constructible() {
    let _ = Host;
    let _ = HostDirectEnvironmentSpec { host_ref: "01HXYZ".to_string(), repo_default_dir: "/Users/alice/dev/flotilla-repos".to_string() };
}

#[test]
fn agent_terminal_session_preserves_structured_launch_and_canonical_brief() {
    let spec = TerminalSessionSpec {
        env_ref: "host-direct-dinghy".into(),
        role: "coder".into(),
        source: TerminalSessionSource::Agent {
            selector: Selector::for_capability("coding"),
            brief: TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".into(),
                content: "You are coder in convoy demo.\n\nImplement the change.".into(),
                copies: Vec::new(),
            },
            context: Box::new(TerminalCrewContext {
                namespace: "flotilla".into(),
                convoy: "demo".into(),
                vessel_ref: "demo-implement".into(),
            }),
        },
        cwd: "/workspace".into(),
        env: [("DECLARED_VALUE".into(), "hello declared crew".into())].into_iter().collect(),
        pool: "cleat".into(),
    };

    let created: TerminalSessionSpec = serde_json::from_value(serde_json::to_value(&spec).expect("encode")).expect("decode");
    assert_eq!(created.source, spec.source);
    // #2706: the declared session environment persists independently of host facts.
    assert_eq!(created.env, spec.env);
}

// #2706 / ADR 0047: previous-generation terminal specs without an environment
// remain decodable. New writes carry the declaration explicitly.
#[test]
fn previous_terminal_spec_defaults_to_an_empty_declared_environment() {
    let spec: TerminalSessionSpec = serde_json::from_value(serde_json::json!({
        "env_ref": "host-direct-test", "role": "shell", "source": {"kind": "tool", "command": "sh"}, "cwd": "/repo", "pool": "cleat"
    }))
    .expect("previous generation terminal spec");
    assert!(spec.env.is_empty());
    assert_eq!(serde_json::to_value(&spec).expect("new terminal spec")["env"], serde_json::json!({}));
}
