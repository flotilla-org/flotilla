//! A [`Dialer`] over another that must not read what it carries.

use std::sync::Arc;

use async_trait::async_trait;
use tender_protocol::Key;
use tender_tunnel::{Caller, NotOpened};
use tender_types::{
    Fingerprint,
    protection::{Carried, Readers},
    reason::NoAnswer,
};

use crate::{Dialed, Dialer, Platform, Unanswered};

pub(crate) struct Encrypted<D> {
    over: D,
    caller: Caller<Option<Carried>>,
}

impl<D: Dialer> Encrypted<D> {
    pub(crate) fn new(key: Key, machine: Fingerprint, over: D, platform: Arc<dyn Platform>) -> Self {
        let sleep = Arc::new(move |time| {
            let platform = platform.clone();
            Box::pin(async move { platform.sleep(time).await }) as _
        });
        Self { over, caller: Caller::new(key, machine, sleep) }
    }
}

#[async_trait]
impl<D: Dialer> Dialer for Encrypted<D> {
    async fn dial(&self) -> Result<Dialed, Unanswered> {
        let dial = || async { self.over.dial().await.map(|dialed| (dialed.stream, dialed.carried)) };
        match self.caller.open(dial).await {
            // Whatever the way said of its readers, none of them can read this.
            Ok((stream, carried)) => {
                Ok(Dialed { stream, carried, end_to_end: Some(true), readers: Readers { known: vec![], others: Some(false) } })
            }
            Err(NotOpened::Dial(unanswered)) => Err(unanswered),
            Err(NotOpened::WrongKey(key)) => Err(Unanswered::WrongMachine { answered: key.answered }),
            Err(NotOpened::Ended(error)) => Err(Unanswered::NoAnswer(NoAnswer::Ended { detail: error.to_string() })),
        }
    }
}
