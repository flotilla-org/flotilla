//! Connect-only access to a forwarded or remote daemon's Unix socket.
//! No runtime layout is discovered, and no daemon is started or recovered.
use std::path::Path;

use cleat_protocol::{
    packet::{ChannelRole, DirectorySnapshot, PacketClient},
    protocol::AttachmentIdentity,
};

use crate::{
    platform::ipc::SessionStream,
    session::{ForegroundAttach, PacketAttachOptions},
};

pub fn connect_packets(socket: &Path) -> Result<(PacketClient<SessionStream>, DirectorySnapshot), String> {
    let (stream, directory) = connect(socket)?;
    Ok((PacketClient::new(stream), directory))
}

pub fn attach(
    socket: &Path,
    id: &str,
    identity: AttachmentIdentity,
    role: ChannelRole,
    strict: bool,
    take: bool,
) -> Result<ForegroundAttach, String> {
    crate::session_name::validate_session_name(id)?;
    let socket = socket.to_owned();
    crate::session::attach_packet_stream(
        Box::new(move || connect(&socket)),
        id,
        PacketAttachOptions { identity, role, strict, take, connect_only: true },
    )
}

pub(crate) fn ensure_supported() -> Result<(), String> {
    if !cfg!(unix) {
        return Err("--socket: Unix socket endpoints are unsupported on this platform".into());
    }
    Ok(())
}

fn connect(socket: &Path) -> Result<(SessionStream, DirectorySnapshot), String> {
    ensure_supported()?;
    crate::provider_daemon::connect_packet_endpoint(socket, &[], &crate::output_admission::remote_client_header()?)
}
