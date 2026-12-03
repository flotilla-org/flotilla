use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{CommandValue, HostIdentity, NodeId, RepoIdentity, Step, StepOutcome, StepStatus};

/// Opaque cursor issued through peer-only query dispatch before HTTP continuation.
/// Keep this handoff in the fingerprinted protocol source so older peers cannot mix it.
pub const CHANGE_STREAM_SESSION_HEADER: &str = "x-flotilla-change-stream-session";

/// Unified peer-to-peer wire payload used inside `Message::Peer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
// Windows type layouts have triggered this lint for the legacy peer payload. Keep its
// representation intact while the peer layer is bugfix-only (#2520).
#[cfg_attr(windows, allow(clippy::large_enum_variant))]
#[serde(tag = "peer_type")]
pub enum PeerWireMessage {
    HostIdentity(HostIdentity),
    /// Ephemeral reachability learned from the live peer overlay.
    RouteAdvertisement {
        origin_node_id: NodeId,
        origin_display_name: String,
        remaining_hops: u8,
        visited: Vec<NodeId>,
    },
    Routed(RoutedPeerMessage),
    Goodbye {
        reason: GoodbyeReason,
    },
    Ping {
        timestamp: u64,
    },
    Pong {
        timestamp: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoodbyeReason {
    Superseded,
    Shutdown,
}

/// Targeted peer control messages that are routed hop-by-hop rather than flooded.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "routed_type")]
pub enum RoutedPeerMessage {
    CommandRequest {
        /// Transient W3C traceparent/tracestate carrier, never stored.
        #[serde(default)]
        trace_context: std::collections::BTreeMap<String, String>,
        request_id: u64,
        requester_node_id: NodeId,
        target_node_id: NodeId,
        remaining_hops: u8,
        command: Box<crate::Command>,
        /// Caller attributed by the originating socket connection.
        #[serde(default)]
        caller: Option<Box<crate::CommandCaller>>,
        /// Session ID of the originating client, for cursor ownership on the target.
        #[serde(default)]
        session_id: Option<uuid::Uuid>,
    },
    CommandCancelRequest {
        #[serde(default)]
        trace_context: std::collections::BTreeMap<String, String>,
        cancel_id: u64,
        requester_node_id: NodeId,
        target_node_id: NodeId,
        remaining_hops: u8,
        command_request_id: u64,
    },
    CommandEvent {
        request_id: u64,
        requester_node_id: NodeId,
        responder_node_id: NodeId,
        remaining_hops: u8,
        event: Box<CommandPeerEvent>,
    },
    CommandResponse {
        request_id: u64,
        requester_node_id: NodeId,
        responder_node_id: NodeId,
        remaining_hops: u8,
        result: Box<crate::CommandValue>,
    },
    CommandCancelResponse {
        cancel_id: u64,
        requester_node_id: NodeId,
        responder_node_id: NodeId,
        remaining_hops: u8,
        error: Option<String>,
    },
    RemoteStepRequest {
        #[serde(default)]
        trace_context: std::collections::BTreeMap<String, String>,
        request_id: u64,
        requester_node_id: NodeId,
        target_node_id: NodeId,
        remaining_hops: u8,
        repo_identity: RepoIdentity,
        /// Global step index of the first step in this batch on the requester.
        ///
        /// The responder emits batch-relative progress indices only. The
        /// requester uses this offset when remapping them back onto the global
        /// command step sequence.
        step_offset: usize,
        /// Every step in the batch is expected to target `target_node_id`.
        /// The receiver should reject mismatched steps instead of trying to route them.
        steps: Vec<Step>,
    },
    RemoteStepEvent {
        request_id: u64,
        requester_node_id: NodeId,
        responder_node_id: NodeId,
        remaining_hops: u8,
        batch_step_index: usize,
        batch_step_count: usize,
        description: String,
        status: StepStatus,
    },
    RemoteStepResponse {
        request_id: u64,
        requester_node_id: NodeId,
        responder_node_id: NodeId,
        remaining_hops: u8,
        outcomes: Vec<StepOutcome>,
    },
    RemoteStepCancelRequest {
        #[serde(default)]
        trace_context: std::collections::BTreeMap<String, String>,
        cancel_id: u64,
        requester_node_id: NodeId,
        target_node_id: NodeId,
        remaining_hops: u8,
        remote_step_request_id: u64,
    },
    RemoteStepCancelResponse {
        cancel_id: u64,
        requester_node_id: NodeId,
        responder_node_id: NodeId,
        remaining_hops: u8,
        error: Option<String>,
    },
}

impl PeerWireMessage {
    /// Drop non-W3C baggage and oversized values before relaying a request.
    /// The frame limits allocation at decode; this limits retained/forwarded data.
    pub fn sanitize_trace_context(&mut self) {
        let context = match self {
            Self::Routed(
                RoutedPeerMessage::CommandRequest { trace_context, .. }
                | RoutedPeerMessage::RemoteStepRequest { trace_context, .. }
                | RoutedPeerMessage::CommandCancelRequest { trace_context, .. }
                | RoutedPeerMessage::RemoteStepCancelRequest { trace_context, .. },
            ) => trace_context,
            _ => return,
        };
        context.retain(|key, value| matches!(key.as_str(), "traceparent" | "tracestate") && value.len() <= 512 && value.is_ascii());
    }

    pub fn trace_context(&self) -> Option<&std::collections::BTreeMap<String, String>> {
        match self {
            Self::Routed(
                RoutedPeerMessage::CommandRequest { trace_context, .. }
                | RoutedPeerMessage::RemoteStepRequest { trace_context, .. }
                | RoutedPeerMessage::CommandCancelRequest { trace_context, .. }
                | RoutedPeerMessage::RemoteStepCancelRequest { trace_context, .. },
            ) => Some(trace_context),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
#[serde(tag = "event_type", rename_all = "snake_case")]
pub enum CommandPeerEvent {
    Started {
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
        description: String,
    },
    StepUpdate {
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
        step_index: usize,
        step_count: usize,
        description: String,
        status: StepStatus,
    },
    Finished {
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
        result: CommandValue,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Command, CommandAction, CommandValue, HostEnvironment, HostProviderStatus, HostSummary, NodeId, RepoSelector, StepAction,
        StepExecutionContext, SystemInfo, ToolInventory,
    };

    fn sample_host_summary() -> HostSummary {
        HostSummary {
            environment_id: crate::EnvironmentId::host(crate::qualified_path::HostId::new("desktop-host")),
            host_name: Some(crate::HostName::new("desktop")),
            node: crate::NodeInfo::new(NodeId::new("desktop"), "Desktop"),
            system: SystemInfo {
                home_dir: Some(PathBuf::from("/home/dev")),
                os: Some("linux".into()),
                arch: Some("aarch64".into()),
                cpu_count: Some(8),
                memory_total_mb: None,
                environment: HostEnvironment::Container,
            },
            inventory: ToolInventory::default(),
            providers: vec![HostProviderStatus {
                category: "vcs".into(),
                name: "Git".into(),
                implementation: "git".into(),
                healthy: true,
                disabled_reason: None,
            }],
            environments: vec![],
        }
    }

    #[test]
    fn ping_pong_roundtrip() {
        let ping = PeerWireMessage::Ping { timestamp: 1234567890 };
        let json = serde_json::to_string(&ping).expect("serialize ping");
        let decoded: PeerWireMessage = serde_json::from_str(&json).expect("deserialize ping");
        match decoded {
            PeerWireMessage::Ping { timestamp } => assert_eq!(timestamp, 1234567890),
            other => panic!("expected Ping, got {:?}", other),
        }

        let pong = PeerWireMessage::Pong { timestamp: 1234567890 };
        let json = serde_json::to_string(&pong).expect("serialize pong");
        let decoded: PeerWireMessage = serde_json::from_str(&json).expect("deserialize pong");
        match decoded {
            PeerWireMessage::Pong { timestamp } => assert_eq!(timestamp, 1234567890),
            other => panic!("expected Pong, got {:?}", other),
        }
    }

    #[test]
    fn peer_wire_message_host_identity_roundtrip() {
        let msg = PeerWireMessage::HostIdentity(sample_host_summary().into());
        let json = serde_json::to_string(&msg).expect("serialize");
        let decoded: PeerWireMessage = serde_json::from_str(&json).expect("deserialize");
        assert!(matches!(decoded, PeerWireMessage::HostIdentity(_)));
        // #1496: only identity crosses this wire; descriptions replicate as Host status.
        let value: serde_json::Value = serde_json::from_str(&json).expect("wire object");
        assert_eq!(value["peer_type"], "HostIdentity");
        let summary = &value;
        assert_eq!(summary.as_object().expect("identity object").len(), 4);
        for descriptive in ["system", "inventory", "providers", "environments"] {
            assert!(summary.get(descriptive).is_none(), "peer wire must not carry {descriptive}");
        }
    }

    #[test]
    fn routed_command_request_roundtrip() {
        let msg = RoutedPeerMessage::CommandRequest {
            trace_context: std::collections::BTreeMap::from([
                ("traceparent".into(), "00-11111111111111111111111111111111-2222222222222222-01".into()),
                ("tracestate".into(), "vendor=value".into()),
            ]),
            request_id: 42,
            requester_node_id: NodeId::new("workstation"),
            target_node_id: NodeId::new("feta"),
            remaining_hops: 7,
            command: Box::new(
                Command::builder()
                    .action(CommandAction::Refresh { repo: Some(RepoSelector::Query("flotilla".into())) })
                    .node_id(NodeId::new("feta"))
                    .build(),
            ),
            caller: Some(Box::new(crate::CommandCaller {
                principal_ref: crate::PrincipalRef { namespace: "flotilla".into(), name: "governor agent".into() },
                process: None,
                crew: None,
                host: None,
            })),
            session_id: None,
        };
        let json_value = serde_json::to_value(&msg).expect("serialize");
        assert_eq!(json_value["requester_node_id"], "workstation");
        assert_eq!(json_value["target_node_id"], "feta");
        let json = serde_json::to_string(&msg).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&json).expect("wire JSON");
        assert_eq!(value["trace_context"]["tracestate"], "vendor=value");
        assert!(value["trace_context"]["traceparent"].as_str().expect("traceparent").starts_with("00-"));
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::CommandRequest { request_id, requester_node_id, target_node_id, remaining_hops, caller, .. } => {
                assert_eq!(request_id, 42);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(target_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 7);
                assert_eq!(caller.expect("caller").principal_ref.name, "governor agent");
            }
            other => panic!("expected CommandRequest, got {:?}", other),
        }
    }

    #[test]
    fn routed_command_response_roundtrip() {
        let msg = RoutedPeerMessage::CommandResponse {
            request_id: 42,
            requester_node_id: NodeId::new("workstation"),
            responder_node_id: NodeId::new("feta"),
            remaining_hops: 7,
            result: Box::new(CommandValue::RepoTracked { path: PathBuf::from("/srv/repo"), resolved_from: None, identity_change: None }),
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::CommandResponse { request_id, requester_node_id, responder_node_id, remaining_hops, result } => {
                assert_eq!(request_id, 42);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(responder_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 7);
                assert!(matches!(*result, CommandValue::RepoTracked { .. }));
            }
            other => panic!("expected CommandResponse, got {:?}", other),
        }
    }

    #[test]
    fn routed_command_cancel_request_roundtrip() {
        let msg = RoutedPeerMessage::CommandCancelRequest {
            trace_context: Default::default(),
            cancel_id: 7,
            requester_node_id: NodeId::new("workstation"),
            target_node_id: NodeId::new("feta"),
            remaining_hops: 4,
            command_request_id: 42,
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::CommandCancelRequest {
                trace_context: _,
                cancel_id,
                requester_node_id,
                target_node_id,
                remaining_hops,
                command_request_id,
            } => {
                assert_eq!(cancel_id, 7);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(target_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 4);
                assert_eq!(command_request_id, 42);
            }
            other => panic!("expected CommandCancelRequest, got {:?}", other),
        }
    }

    #[test]
    fn routed_command_event_roundtrip() {
        let msg = RoutedPeerMessage::CommandEvent {
            request_id: 9,
            requester_node_id: NodeId::new("workstation"),
            responder_node_id: NodeId::new("feta"),
            remaining_hops: 5,
            event: Box::new(CommandPeerEvent::StepUpdate {
                repo_identity: RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() },
                repo: Some(PathBuf::from("/repo")),
                step_index: 1,
                step_count: 3,
                description: "Creating worktree".into(),
                status: StepStatus::Started,
            }),
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::CommandEvent { request_id, requester_node_id, responder_node_id, remaining_hops, event } => {
                assert_eq!(request_id, 9);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(responder_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 5);
                assert_eq!(
                    *event,
                    CommandPeerEvent::StepUpdate {
                        repo_identity: RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() },
                        repo: Some(PathBuf::from("/repo")),
                        step_index: 1,
                        step_count: 3,
                        description: "Creating worktree".into(),
                        status: StepStatus::Started,
                    }
                );
            }
            other => panic!("expected CommandEvent, got {:?}", other),
        }
    }

    #[test]
    fn routed_command_cancel_response_roundtrip() {
        let msg = RoutedPeerMessage::CommandCancelResponse {
            cancel_id: 7,
            requester_node_id: NodeId::new("workstation"),
            responder_node_id: NodeId::new("feta"),
            remaining_hops: 4,
            error: Some("command not found".into()),
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::CommandCancelResponse { cancel_id, requester_node_id, responder_node_id, remaining_hops, error } => {
                assert_eq!(cancel_id, 7);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(responder_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 4);
                assert_eq!(error.as_deref(), Some("command not found"));
            }
            other => panic!("expected CommandCancelResponse, got {:?}", other),
        }
    }

    #[test]
    fn routed_remote_step_request_roundtrip() {
        let msg = RoutedPeerMessage::RemoteStepRequest {
            trace_context: Default::default(),
            request_id: 43,
            requester_node_id: NodeId::new("workstation"),
            target_node_id: NodeId::new("feta"),
            remaining_hops: 6,
            repo_identity: RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() },
            step_offset: 2,
            steps: vec![Step {
                description: "Remove checkout".into(),
                host: StepExecutionContext::Host(NodeId::new("feta")),
                action: StepAction::RemoveCheckout { branch: "feature".into() },
            }],
        };
        let json_value = serde_json::to_value(&msg).expect("serialize");
        assert_eq!(json_value["requester_node_id"], "workstation");
        assert_eq!(json_value["target_node_id"], "feta");
        let json = serde_json::to_string(&msg).expect("serialize");
        assert!(!json.contains("\"repo_path\""), "remote step request should not serialize repo root path: {json}");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::RemoteStepRequest {
                trace_context: _,
                request_id,
                requester_node_id,
                target_node_id,
                remaining_hops,
                repo_identity,
                step_offset,
                steps,
            } => {
                assert_eq!(request_id, 43);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(target_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 6);
                assert_eq!(repo_identity, RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() });
                assert_eq!(step_offset, 2);
                assert_eq!(steps.len(), 1);
            }
            other => panic!("expected RemoteStepRequest, got {:?}", other),
        }
    }

    #[test]
    fn routed_remote_step_event_roundtrip() {
        let msg = RoutedPeerMessage::RemoteStepEvent {
            request_id: 43,
            requester_node_id: NodeId::new("workstation"),
            responder_node_id: NodeId::new("feta"),
            remaining_hops: 6,
            batch_step_index: 0,
            batch_step_count: 1,
            description: "Prepare terminal".into(),
            status: StepStatus::Started,
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::RemoteStepEvent {
                request_id,
                requester_node_id,
                responder_node_id,
                remaining_hops,
                batch_step_index,
                batch_step_count,
                description,
                status,
            } => {
                assert_eq!(request_id, 43);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(responder_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 6);
                assert_eq!(batch_step_index, 0);
                assert_eq!(batch_step_count, 1);
                assert_eq!(description, "Prepare terminal");
                assert_eq!(status, StepStatus::Started);
            }
            other => panic!("expected RemoteStepEvent, got {:?}", other),
        }
    }

    #[test]
    fn routed_remote_step_response_roundtrip() {
        let msg = RoutedPeerMessage::RemoteStepResponse {
            request_id: 43,
            requester_node_id: NodeId::new("workstation"),
            responder_node_id: NodeId::new("feta"),
            remaining_hops: 6,
            outcomes: vec![StepOutcome::Completed, StepOutcome::Produced(CommandValue::Ok)],
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::RemoteStepResponse { request_id, requester_node_id, responder_node_id, remaining_hops, outcomes } => {
                assert_eq!(request_id, 43);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(responder_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 6);
                assert_eq!(outcomes, vec![StepOutcome::Completed, StepOutcome::Produced(CommandValue::Ok)]);
            }
            other => panic!("expected RemoteStepResponse, got {:?}", other),
        }
    }

    #[test]
    fn routed_remote_step_cancel_request_roundtrip() {
        let msg = RoutedPeerMessage::RemoteStepCancelRequest {
            trace_context: Default::default(),
            cancel_id: 7,
            requester_node_id: NodeId::new("workstation"),
            target_node_id: NodeId::new("feta"),
            remaining_hops: 6,
            remote_step_request_id: 43,
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::RemoteStepCancelRequest {
                trace_context: _,
                cancel_id,
                requester_node_id,
                target_node_id,
                remaining_hops,
                remote_step_request_id,
            } => {
                assert_eq!(cancel_id, 7);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(target_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 6);
                assert_eq!(remote_step_request_id, 43);
            }
            other => panic!("expected RemoteStepCancelRequest, got {:?}", other),
        }
    }

    #[test]
    fn routed_remote_step_cancel_response_roundtrip() {
        let msg = RoutedPeerMessage::RemoteStepCancelResponse {
            cancel_id: 7,
            requester_node_id: NodeId::new("workstation"),
            responder_node_id: NodeId::new("feta"),
            remaining_hops: 6,
            error: Some("remote step not found".into()),
        };
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: RoutedPeerMessage = serde_json::from_str(&json).expect("deserialize");
        match back {
            RoutedPeerMessage::RemoteStepCancelResponse { cancel_id, requester_node_id, responder_node_id, remaining_hops, error } => {
                assert_eq!(cancel_id, 7);
                assert_eq!(requester_node_id, NodeId::new("workstation"));
                assert_eq!(responder_node_id, NodeId::new("feta"));
                assert_eq!(remaining_hops, 6);
                assert_eq!(error.as_deref(), Some("remote step not found"));
            }
            other => panic!("expected RemoteStepCancelResponse, got {:?}", other),
        }
    }
    // Peer ingress keeps only bounded W3C context before forwarding; generated
    // sizes cross the empty/512-byte boundary, including arbitrary extra keys.
    #[hegel::test]
    fn routed_trace_context_is_bounded_at_ingress(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let size = tc.draw(gs::integers::<usize>().min_value(0).max_value(514));
        let unicode = tc.draw(gs::booleans());
        for size in [0, 1, 511, 512, 513, 514, size] {
            let value = if unicode { "é".repeat(size) } else { "a".repeat(size) };
            let context = std::collections::BTreeMap::from([
                ("traceparent".into(), value.clone()),
                ("tracestate".into(), value.clone()),
                ("baggage".into(), "x".repeat(1024)),
                ("unknown".into(), "opaque".into()),
            ]);
            for cancel in [false, true] {
                let mut message = PeerWireMessage::Routed(if cancel {
                    RoutedPeerMessage::CommandCancelRequest {
                        trace_context: context.clone(),
                        cancel_id: 1,
                        requester_node_id: NodeId::new("a"),
                        target_node_id: NodeId::new("b"),
                        remaining_hops: 2,
                        command_request_id: 1,
                    }
                } else {
                    RoutedPeerMessage::RemoteStepCancelRequest {
                        trace_context: context.clone(),
                        cancel_id: 1,
                        requester_node_id: NodeId::new("a"),
                        target_node_id: NodeId::new("b"),
                        remaining_hops: 2,
                        remote_step_request_id: 1,
                    }
                });
                message.sanitize_trace_context();
                let retained = message.trace_context().expect("request context").clone();
                assert!(!retained.contains_key("baggage") && !retained.contains_key("unknown"));
                assert_eq!(retained.contains_key("traceparent"), value.len() <= 512 && value.is_ascii());
                assert_eq!(retained.contains_key("tracestate"), value.len() <= 512 && value.is_ascii());
                message.sanitize_trace_context();
                assert_eq!(message.trace_context().expect("idempotent"), &retained);
            }
        }
    }
}
