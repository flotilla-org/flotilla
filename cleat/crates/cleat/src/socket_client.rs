//! Connect-only access to a forwarded or remote daemon's Unix socket.
//! No runtime layout is discovered, and no daemon is started or recovered.
use std::path::Path;

use cleat_protocol::{
    packet::{ChannelRole, DirectorySnapshot, PacketClient},
    protocol::AttachmentIdentity,
};

use crate::{
    platform::ipc::SessionStream,
    session::{AttachError, ForegroundAttach, PacketAttachOptions},
};

pub fn connect_packets(socket: &Path) -> Result<(PacketClient<SessionStream>, DirectorySnapshot), String> {
    let (stream, directory) = connect(socket).map_err(|err| err.to_string())?;
    Ok((PacketClient::new(stream), directory))
}

pub fn attach(
    socket: &Path,
    id: &str,
    identity: AttachmentIdentity,
    role: ChannelRole,
    strict: bool,
    take: bool,
) -> Result<ForegroundAttach, AttachError> {
    crate::session_name::validate_session_name(id)?;
    let socket = socket.to_owned();
    crate::session::attach_packet_stream(
        Box::new(move || connect(&socket)),
        id,
        PacketAttachOptions {
            identity,
            role,
            strict,
            take,
            connect_only: true,
            verb: crate::session::attach_verb(role),
            limit: crate::deadline::limit(),
        },
    )
}

pub(crate) fn ensure_supported() -> Result<(), String> {
    if !cfg!(unix) {
        return Err("--socket: Unix socket endpoints are unsupported on this platform".into());
    }
    Ok(())
}

fn connect(socket: &Path) -> Result<(SessionStream, DirectorySnapshot), AttachError> {
    ensure_supported()?;
    crate::daemon_connection::connect_packet_endpoint(socket)
}
