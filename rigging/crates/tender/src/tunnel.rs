//! A way to another instance whose carrier, such as a hub, must not read what
//! it carries: the two instances encrypt it themselves.

use std::{io, sync::Arc};

use async_trait::async_trait;
use tender_tunnel::{Caller, NotOpened, Sleep};
use tokio::time::sleep;

use crate::{ByteStream, Dial, Fingerprint, protection::Carried, ssh::Identity};

pub(crate) fn clock() -> Sleep {
    Arc::new(|time| Box::pin(sleep(time)))
}

/// Dials one instance through `over`, which sees only encrypted bytes. Every
/// stream shares one connection, made again by the next dial once it is lost.
/// The far end takes it with [`crate::ssh::Server::serve_tunnel`]; there is no
/// other way for it to be taken, and nothing unencrypted is tried.
pub struct Tunnel {
    caller: Caller<()>,
    peer: Fingerprint,
    over: Arc<dyn Dial>,
    carried: Carried,
}

impl Tunnel {
    /// To `peer`, whose key must answer. `carried` is how `over` carries it.
    pub fn new(identity: &Identity, peer: Fingerprint, over: Arc<dyn Dial>, carried: Carried) -> Self {
        let caller = Caller::new(identity.key().clone(), peer.clone(), clock());
        Self { caller, peer, over, carried: Carried { end_to_end: true, ..carried } }
    }
}

#[async_trait]
impl Dial for Tunnel {
    async fn dial(&self, instance: &Fingerprint) -> io::Result<ByteStream> {
        if instance != &self.peer {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "this way leads to another instance"));
        }
        let dial = || async { Ok((self.over.dial(instance).await?, ())) };
        self.caller.open(dial).await.map(|(stream, ())| stream).map_err(|error| match error {
            NotOpened::Dial(error) | NotOpened::Ended(error) => error,
            NotOpened::WrongKey(error) => io::Error::new(io::ErrorKind::PermissionDenied, error),
        })
    }

    fn carried(&self) -> Option<Carried> {
        Some(self.carried.clone())
    }
}
