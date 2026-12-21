//! The crew kinds' stored shape (#3629 Track B layer 5): Vessel, declared by the engine,
//! TerminalSession and Process, through the schema codec. Their DDL, view and statement plans are
//! `stored_schemas`'.

use std::collections::BTreeMap;


use flotilla_provisioning::stored::{
    environment::Environment,
    process::{Process, ProcessKindTag, ProcessRequest},
    terminal_session::{Launch, TerminalSessionKind, TerminalSessionRequest},
    Holder,
};
use flotilla_resources::TerminalBrief;
use flotilla_schema::{Decoder, Encoder, Frozen, Kind, Ref, State, Text, Timestamp};
use flotilla_state_machines::{
    machines::lifecycle::{Ending, Lifecycle, LifecycleState},
    Resource, Version,
};

// Behaviour (ADR 0064 D5): a session survives the schema codec in every lifecycle label, as a tool
// and as an agent with a frozen brief and launch values.
#[test]
fn a_terminal_session_survives_the_codec() {
    let brief =
        TerminalBrief { path: "/w/.flotilla/brief.md".into(), content: "# brief".into(), artifact_digest: None, copies: vec!["/x".into()] };
    let agent = Launch::Agent {
        capability: "coding".into(),
        adapter: Some("claude-code".into()),
        model: None,
        brief: Frozen::new(brief).expect("freeze"),
    };
    for (source, holder) in [(Launch::Tool { command: "bash".into() }, None), (agent, Some(Holder::vessel("convoy-work")))] {
        for state in [
            LifecycleState::requested(),
            LifecycleState::Realised { identity: "cleat-1".into() },
            LifecycleState::Gone { ending: flotilla_state_machines::machines::lifecycle::Ending::Released },
            LifecycleState::Gone { ending: flotilla_state_machines::machines::lifecycle::Ending::Lost },
            LifecycleState::Gone { ending: flotilla_state_machines::machines::lifecycle::Ending::Failed { reason: "failed".into() } },
        ] {
            let spec = TerminalSessionRequest {
                launch_of: "s".into(),
                launch: 4,
                environment: Ref::<Resource<Environment>>::new("env", "feta"),
                holder: holder.clone(),
                role: "coder".into(),
                pool: "cleat".into(),
                cwd: "/workspace".into(),
                env: BTreeMap::from([("A".into(), "1".into())]),
                source: source.clone(),
                agent_session: None,
            };
            let resource =
                Resource::<Lifecycle<TerminalSessionKind>>::stored("s", spec, State::new(state, Timestamp::from_micros(1)), Version(2));
            let decoded: Resource<Lifecycle<TerminalSessionKind>> =
                Decoder::decode(Encoder::encode(&resource).expect("encodes")).expect("decodes");
            assert_eq!(decoded.with_identity("s", 2), resource);
        }
    }
}

// Behaviour (ADR 0064 D5): a feeder process survives the schema codec in every lifecycle label,
// with its model and effort named and absent.
#[test]
fn a_feeder_process_survives_the_codec() {
    for effort in [None, Some("high".to_owned())] {
        for state in [
            LifecycleState::requested(),
            LifecycleState::Realised { identity: "feeder-1".into() },
            LifecycleState::Gone { ending: Ending::Released },
            LifecycleState::Gone { ending: Ending::Lost },
            LifecycleState::Gone { ending: Ending::Failed { reason: "exited 1".into() } },
        ] {
            let spec = ProcessRequest {
                launch_of: "feeder-work-coder".into(),
                launch: 4,
                kind: ProcessKindTag::Feeder,
                environment: Ref::<Resource<Environment>>::new("env", "feta"),
                holder: Holder::vessel("convoy-work"),
                cwd: "/workspace".into(),
                agent_session: Some(Ref::new("feeder-work-coder#4", "feta")),
                harness: "claude-code".into(),
                model: effort.as_ref().map(|_| "opus".into()),
                shape: "sdk".into(),
                effort: effort.as_deref().map(Text::from),
                brief: Frozen::new(TerminalBrief {
                    path: "CLAUDE.md".into(),
                    content: "the brief".into(),
                    artifact_digest: None,
                    copies: Vec::new(),
                })
                .expect("freeze"),
            };
            let resource = Resource::<Process>::stored("p", spec, State::new(state, Timestamp::from_micros(1)), Version(2));
            let decoded: Resource<Process> = Decoder::decode(Encoder::encode(&resource).expect("encodes")).expect("decodes");
            assert_eq!(decoded.with_identity("p", 2), resource);
        }
    }
}
