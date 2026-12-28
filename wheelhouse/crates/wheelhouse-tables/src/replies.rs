//! A message box for a crew member, wherever their conversation is shown:
//! what their row in the crew table offers, and the messages on their way.
use std::collections::BTreeMap;

use binnacle_described::{Event, HostRequest, Scope, Verbs};

use crate::acts::Acting;
use crate::addressee::Addressee;
use crate::feed::VERB_TABLES;
use crate::port::{Ask, Came, Port, Reads, Slot};
use crate::Random;

/// The first slot past the verbs tables'.
const FIRST: Slot = 16;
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
    slots: Vec<Slot>,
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
    verbs: Verbs,
    /// Counts what came for `verbs`.
    catalogue: u64,
    port: Port,
    next: Slot,
    boxes: BTreeMap<String, Held>,
}

impl Replies {
    pub fn new(namespace: &str, random: Random) -> Replies {
        Replies {
            namespace: namespace.to_owned(),
            random,
            verbs: Verbs::new(Scope::new(namespace)),
            catalogue: 0,
            port: Port::default(),
            next: FIRST,
            boxes: BTreeMap::new(),
        }
    }

    /// Follows what the crew member with `inbox` takes. Others are let go,
    /// but for one whose message has no answer, or failed.
    pub fn open(&mut self, inbox: &str) {
        let port = &mut self.port;
        self.boxes.retain(|address, held| {
            let keep = address == inbox || held.sending() != Sending::Idle;
            if !keep {
                held.slots.iter().for_each(|&slot| port.close(slot));
            }
            keep
        });
        if !self.boxes.contains_key(inbox) {
            let addressee = Addressee::open(inbox.to_owned(), &self.namespace, self.verbs.clone(), self.random);
            self.boxes.insert(inbox.to_owned(), Held { addressee, slots: Vec::new(), lost: false });
        }
        self.serve();
    }

    pub fn reply(&mut self, inbox: &str) -> Option<Reply> {
        let held = self.boxes.get_mut(inbox)?;
        held.addressee.read(&self.verbs, self.catalogue);
        let offers = held.addressee.offers().and_then(|acts| Some((acts.text.clone()?, acts.buttons.last()?.label.clone())));
        Some(Reply { offers, sending: held.sending() })
    }

    /// Sends `text` to `inbox`: refused while the last one has no answer.
    pub fn send(&mut self, inbox: &str, text: &str) -> Result<(), String> {
        let held = self.boxes.get_mut(inbox).ok_or("no such inbox")?;
        held.addressee.read(&self.verbs, self.catalogue);
        let last = held.addressee.offers().map_or(0, |acts| acts.buttons.len().saturating_sub(1));
        held.addressee.send(last, text, &self.verbs, self.catalogue)?;
        held.lost = false;
        self.serve();
        Ok(())
    }

    /// Takes in what came; whether anything did.
    pub fn pump(&mut self) -> bool {
        let mut any = false;
        while let Some((slot, came)) = self.port.take() {
            any = true;
            let Came::Event(event) = came else { continue };
            if let Some(&(_, table)) = VERB_TABLES.iter().find(|(of, _)| *of == slot) {
                match event {
                    Event::Message(message) => {
                        self.verbs.receive(table, message);
                        self.catalogue += 1;
                    }
                    Event::Ended => self.verbs.ended(table),
                    _ => {}
                }
                continue;
            }
            let Some(held) = self.boxes.values_mut().find(|held| held.slots.contains(&slot)) else { continue };
            if held.slots[0] == slot {
                held.addressee.receive(event);
            } else {
                held.lost |= matches!(event, Event::Lost { .. });
                held.addressee.answered(&event);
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
                // Its row's watch is asked for first, and again in its slot.
                let watch = matches!(request, HostRequest::OpenWatch(_));
                let slot = match held.slots.first() {
                    Some(&slot) if watch => slot,
                    _ => {
                        self.next += 1;
                        held.slots.push(self.next - 1);
                        self.next - 1
                    }
                };
                match watch {
                    true => self.port.watch(slot, request),
                    false => self.port.invoke(slot, request),
                }
            }
        }
        while let Some(request) = self.verbs.poll_request() {
            let HostRequest::OpenWatch(watch) = &request else { continue };
            if let Some(&(slot, _)) = VERB_TABLES.iter().find(|(_, table)| *table == watch.table) {
                self.port.watch(slot, request);
            }
        }
    }
}

impl Reads for Replies {
    fn poll_ask(&mut self) -> Option<(Slot, Ask)> {
        self.port.poll_ask()
    }

    fn receive(&mut self, slot: Slot, came: Came) {
        self.port.receive(slot, came);
    }
}
