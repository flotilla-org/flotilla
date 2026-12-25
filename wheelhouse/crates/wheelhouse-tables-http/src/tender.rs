//! This machine's Tender, for a host that shows who it is: a fleet's owner
//! needs its identity to let the machine in.

use std::path::Path;
use std::time::Duration;

use binnacle_described_http::{Endpoint, Options};
use tender_types::api::{Instance, EVENTS, IDENTITY};

use crate::route::control;
use crate::watcher::Watcher;
use crate::Wake;
use wheelhouse_tables::{Ask, Came, Slot};

const FEED: Slot = 0;
const WHO: Slot = 1;

/// Follows Tender's change feed, and reads its identity each time the feed
/// opens: another Tender may answer after one is installed.
pub struct Tender {
    watcher: Watcher,
    answering: bool,
    identity: Option<Instance>,
}

impl Tender {
    /// The Tender whose runtime directory is `runtime`; `wake` is called
    /// from another thread whenever something comes.
    pub fn follow(runtime: &Path, wake: Wake) -> std::io::Result<Tender> {
        let control: Endpoint = control(runtime);
        let watcher = Watcher::start(Options::new(control.clone()), Some(control), wake)?;
        watcher.ask(FEED, Ask::Follow(EVENTS.to_owned()));
        Ok(Tender { watcher, answering: false, identity: None })
    }

    /// Takes what came since the last look.
    pub fn poll(&mut self) {
        for (slot, came) in self.watcher.take() {
            match (slot, came) {
                (FEED, Came::Line(_)) if !self.answering => {
                    self.answering = true;
                    self.watcher.ask(WHO, Ask::Read(IDENTITY.to_owned(), Duration::ZERO));
                }
                (FEED, Came::Lost(_)) => self.answering = false,
                (WHO, Came::Read(body)) => match serde_json::from_slice(&body) {
                    Ok(instance) => self.identity = Some(instance),
                    Err(error) => eprintln!("Tender's identity can't be read ({error})"),
                },
                _ => {}
            }
        }
    }

    /// Whether Tender's feed is open.
    pub fn answering(&self) -> bool {
        self.answering
    }

    /// Who this machine is to other Tenders, once Tender has said.
    pub fn identity(&self) -> Option<&Instance> {
        self.identity.as_ref()
    }
}
