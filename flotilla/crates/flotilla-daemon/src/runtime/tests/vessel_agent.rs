//! The environment crate's in-memory vessel agent, over the agent traits this crate links.
use flotilla_environment::environment::{
    agent::{client, AgentConnector},
    host_direct::HostVesselAgent,
    DirEntry, EntryKind, FileFollow, VesselAgent, VesselError,
};

#[allow(dead_code)]
#[path = "../../../../flotilla-environment/src/environment/agent/memory.rs"]
pub(super) mod memory;
