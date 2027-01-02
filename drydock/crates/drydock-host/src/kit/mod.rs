//! The kit every provider shares ([`drydock_kit`]), and what only a module compiled into this
//! host needs: an endpoint drydock dials itself ([`endpoint`]), destinations and addresses
//! ([`egress`]), what a machine's journal says of a killed unit ([`journal`]), credentials
//! exchanged for short-lived tokens ([`exchange`]), a file framed as a tar ([`tar`]), host-direct vessels ([`vessels`]), and
//! waits (here).
pub mod egress;
pub mod endpoint;
pub mod exchange;
pub mod journal;
pub mod tar;
pub mod vessels;

use crate::module::Result;
pub use drydock_kit::*;
use std::{future::Future, time::Duration};

/// `body` is called up to `attempts` times, `interval` apart, until it
/// returns a value; Ok(None) when it never did. An error ends the wait at
/// once: retrying failures is the caller's policy, not this loop's. Zero
/// attempts never call `body`.
pub async fn poll<T, F, Fut>(attempts: u32, interval: Duration, mut body: F) -> Result<Option<T>>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Option<T>>>,
{
    for attempt in 0..attempts {
        if attempt > 0 {
            tokio::time::sleep(interval).await;
        }
        if let Some(value) = body().await? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}
