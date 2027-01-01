//! Asking each drydock a convoy could be placed on whether it has room (#6076).

use async_trait::async_trait;
use flotilla_protocol::provider::{Room, RoomAsk};

/// The way to the drydockds the fleet's hosts drive.
#[async_trait]
pub trait DrydockRooms: Send + Sync {
    /// What the instance `provider` of a drydockd that `host` drives says of `ask`: in bounded time,
    /// with no answer a [`Room::Unknown`].
    async fn room(&self, host: &str, provider: &str, ask: RoomAsk) -> Room;
}

/// No drydockd can be asked.
pub struct NoRooms;

#[async_trait]
impl DrydockRooms for NoRooms {
    async fn room(&self, _host: &str, _provider: &str, _ask: RoomAsk) -> Room {
        Room::Unknown { reason: "this daemon cannot ask its drydockd".into() }
    }
}
