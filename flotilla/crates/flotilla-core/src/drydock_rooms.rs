//! Whether a drydock has room for a vessel (#6076): asked by the home admitting a convoy, through
//! the host that drives the drydock, which alone can reach its drydockd.

use std::{sync::Weak, time::Duration};

use async_trait::async_trait;
use flotilla_admission::rooms::DrydockRooms;
use flotilla_protocol::{
    call::CommandCall,
    provider::{Room, RoomAsk},
    qualified_path::HostId,
    Command, CommandAction, CommandValue,
};

use crate::{in_process::InProcessDaemon, owner_calls::Called};

/// How long a drydockd, and the way to it, has to answer. Its vendor may be read for the answer, and
/// a start waits for it.
const ANSWERED_WITHIN: Duration = Duration::from_secs(10);

/// The way to the drydocks each host of the fleet drives.
pub(crate) struct HostDrydocks(pub(crate) Weak<InProcessDaemon>);

#[async_trait]
impl DrydockRooms for HostDrydocks {
    async fn room(&self, host: &str, provider: &str, ask: RoomAsk) -> Room {
        let Some(daemon) = self.0.upgrade() else { return unknown("this daemon is stopping") };
        match tokio::time::timeout(ANSWERED_WITHIN, asked(&daemon, host, provider, ask)).await {
            Ok(Ok(room)) => room,
            Ok(Err(reason)) => unknown(reason),
            Err(_) => unknown(format!("no answer within {}s", ANSWERED_WITHIN.as_secs())),
        }
    }
}

fn unknown(reason: impl Into<String>) -> Room {
    Room::Unknown { reason: reason.into() }
}

async fn asked(daemon: &InProcessDaemon, host: &str, provider: &str, ask: RoomAsk) -> Result<Room, String> {
    let home = daemon.home_of_host(&HostId::new(host)).await?.ok_or_else(|| format!("no record of host {host} is held here"))?;
    if home == *daemon.node_id() {
        return daemon.drydock_room(provider, &ask).await;
    }
    let command = Command::builder().action(CommandAction::QueryDrydockRoom { provider: provider.to_owned(), ask }).build();
    let call = CommandCall { command, on_behalf_of: None };
    match daemon.owner_calls()?.call(home.as_str(), call, &mut |_| {}).await {
        Called::Answered(answer, _) => match *answer {
            CommandValue::DrydockRoom { room } => Ok(room),
            CommandValue::Error { message } => Err(message),
            other => Err(format!("unexpected answer: {other:?}")),
        },
        // A home older than the question is among these.
        Called::Unreachable(reason)
        | Called::Unheard(reason)
        | Called::Incompatible(reason)
        | Called::Refused(reason)
        | Called::Lost(reason) => Err(reason),
    }
}
