//! A message box for a crew member, wherever their conversation is shown:
//! what their row in the crew table offers, and the messages on their way.
use std::collections::BTreeMap;

use binnacle_described::{Event, Scope, Verbs};

use crate::acts::Acting;
use crate::addressee::Addressee;
use crate::feed::VerbPort;
use crate::port::{Ask, Came, Reads, Slot};
use crate::Random;

/// What no answer means: a repeat would be a second message.
const LOST: &str = "No answer came, so it may have been sent. Check the conversation before you send it again.";

/// The box for one inbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// What the text box asks for, and its button; `None` while they take no
    /// message.
    pub offers: Option<(String, String)>,
    pub sending: Sending,
}

/// How the last message sent stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sending {
    Idle,
    Pending,
    Failed(String),
}

struct Held {
    addressee: Addressee,
    /// Their row's watch.
    watch: Slot,
    /// No answer came to the last message.
    lost: bool,
}

impl Held {
    fn sending(&mut self) -> Sending {
        match self.addressee.sending() {
            Acting::Idle => Sending::Idle,
            Acting::Pending => Sending::Pending,
            Acting::Failed(_) if self.lost => Sending::Failed(LOST.to_owned()),
            Acting::Failed(why) => Sending::Failed(why.to_owned()),
        }
    }
}

pub struct Replies {
    namespace: String,
    random: Random,
    served: VerbPort,
    boxes: BTreeMap<String, Held>,
}

impl Replies {
    pub fn new(namespace: &str, random: Random) -> Replies {
        Replies {
            namespace: namespace.to_owned(),
            random,
            served: VerbPort::new(Verbs::new(Scope::new(namespace))),
            boxes: BTreeMap::new(),
        }
    }

    /// Follows what the crew member with `inbox` takes. Others are let go,
    /// but for one whose message has no answer, or failed.
    pub fn open(&mut self, inbox: &str) {
        let port = &mut self.served.port;
        self.boxes.retain(|address, held| {
            let keep = address == inbox || held.sending() != Sending::Idle;
            if !keep {
                port.close(held.watch);
            }
            keep
        });
        if !self.boxes.contains_key(inbox) {
            let addressee = Addressee::open(inbox.to_owned(), &self.namespace, self.served.server.verbs.clone(), self.random);
            let watch = self.served.slot();
            self.boxes.insert(inbox.to_owned(), Held { addressee, watch, lost: false });
        }
        self.serve();
    }

    pub fn reply(&mut self, inbox: &str) -> Option<Reply> {
        let held = self.boxes.get_mut(inbox)?;
        held.addressee.read(&self.served.server.verbs, self.served.server.catalogue);
        let offers = held.addressee.offers().and_then(|acts| Some((acts.text.clone()?, acts.buttons.last()?.label.clone())));
        Some(Reply { offers, sending: held.sending() })
    }

    /// Sends `text` to `inbox`: refused while the last one has no answer.
    pub fn send(&mut self, inbox: &str, text: &str) -> Result<(), String> {
        let held = self.boxes.get_mut(inbox).ok_or("no such inbox")?;
        held.addressee.read(&self.served.server.verbs, self.served.server.catalogue);
        let last = held.addressee.offers().map_or(0, |acts| acts.buttons.len().saturating_sub(1));
        held.addressee.send(last, text, &self.served.server.verbs, self.served.server.catalogue)?;
        held.lost = false;
        self.serve();
        Ok(())
    }

    /// Takes in what came; whether anything did.
    pub fn pump(&mut self) -> bool {
        let any = self.served.port.has_come();
        while let Some((slot, event)) = self.served.take() {
            if let Some(held) = self.boxes.values_mut().find(|held| held.watch == slot) {
                held.addressee.receive(event);
                continue;
            }
            for held in self.boxes.values_mut() {
                let pending = held.sending() == Sending::Pending;
                held.addressee.answered(&event);
                held.lost |= pending && matches!(event, Event::Lost { .. }) && held.sending() != Sending::Pending;
            }
        }
        if any {
            self.serve();
        }
        any
    }

    fn serve(&mut self) {
        for held in self.boxes.values_mut() {
            while let Some(request) = held.addressee.poll_request() {
                self.served.ask(held.watch, request);
            }
        }
        self.served.serve();
    }
}

impl Reads for Replies {
    fn poll_ask(&mut self) -> Option<(Slot, Ask)> {
        self.served.port.poll_ask()
    }

    fn receive(&mut self, slot: Slot, came: Came) {
        self.served.port.receive(slot, came);
    }
}
