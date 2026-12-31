//! Whom the messages in an inbox go to, and what sends them one, whatever is
//! selected in it (docs/core/sidebar-design/inbox.md). The served row says
//! which verb that is; none is named here.
use binnacle_core::{Availability, AxisConfig, Grid, Key};
use binnacle_described::{DescribedSource, Event, HostRequest, Scope, Unserved, Verbs};
use binnacle_format::Value;
use rigging_verbs::for_person;

use crate::acts::{act, acting, buttons, idle, Acting, Acts};
use crate::described::row_at;
use crate::feed::invocation_of;
use crate::{Kind, Random, Table};

/// The table with a row for each agent messages can go to.
const TABLE: &str = "crew";
const GONE: &str = "messages can't be sent to them now";

/// The one a message box is for: their row, and what it offers.
pub(crate) struct Addressee {
    address: String,
    source: DescribedSource,
    /// Holds how the last message sent stands, and nothing else.
    marks: Grid,
    /// The row it was sent from.
    sent: Option<Key>,
    /// Counts what came for `source`.
    revision: u64,
    /// What sends a message, for which row, data and catalogue.
    of: Option<(Key, u64, u64)>,
    acts: Acts,
}

impl Addressee {
    pub(crate) fn open(address: String, namespace: &str, verbs: Verbs, random: Random) -> Addressee {
        let scope = Scope::new(namespace).with_where(row_at(&address));
        Addressee {
            address,
            source: DescribedSource::new(TABLE, scope).verbs(verbs).random(random),
            marks: Grid::new(AxisConfig::new(0, 1.0), AxisConfig::new(0, 1.0)),
            sent: None,
            revision: 0,
            of: None,
            acts: Acts::default(),
        }
    }

    pub(crate) fn poll_request(&mut self) -> Option<HostRequest> {
        self.source.poll_request()
    }

    /// Takes in what came for their row.
    pub(crate) fn receive(&mut self, event: Event) {
        match event {
            Event::Message(message) => drop(self.source.receive(message)),
            Event::Ended => drop(self.source.ended()),
            Event::Failed { status, .. } if self.source.refused(status) => {}
            // Nothing says they take messages: a server without the table, say.
            _ => return,
        }
        self.revision += 1;
    }

    /// Takes in how a run went, where it was one of theirs.
    pub(crate) fn answered(&mut self, event: &Event) {
        match event {
            Event::Answered { invocation, status, body } => self.source.verb_answered(&mut self.marks, invocation, *status, body),
            Event::Lost { invocation, .. } => self.source.verb_lost(&mut self.marks, invocation),
            Event::Unserved(Unserved::Request(request)) => {
                if let Some(invocation) = invocation_of(request) {
                    self.source.verb_lost(&mut self.marks, invocation);
                }
            }
            _ => {}
        }
    }

    /// What sends them a message, read again only when their row or the
    /// catalogue changed; nothing while they take none.
    pub(crate) fn read(&mut self, verbs: &Verbs, catalogue: u64) {
        let of = self.source.row_keys().first().map(|&row| (row, self.revision, catalogue));
        if self.of != of {
            self.of = of;
            self.acts = of.and_then(|(row, ..)| self.sends(row, verbs)).unwrap_or_default();
        }
    }

    /// What sends them a message, as last read; nothing while they take none.
    pub(crate) fn offers(&self) -> Option<&Acts> {
        (!self.acts.buttons.is_empty()).then_some(&self.acts)
    }

    /// Runs button `button` of what it offers with `text`: refused while the
    /// last message sent has no answer.
    pub(crate) fn send(&mut self, button: usize, text: &str, verbs: &Verbs, catalogue: u64) -> Result<(), String> {
        self.read(verbs, catalogue);
        let (act, given) = self.offers().ok_or(GONE)?.pressed(button, text)?;
        let (row, ..) = self.of.ok_or(GONE)?;
        idle(self.sending())?;
        let act = &self.acts.acts[act];
        let values = act.values(&given)?;
        if !self.source.invoke(&mut self.marks, &act.verb, &[row], &values) {
            return Err(GONE.to_owned());
        }
        self.sent = Some(row);
        Ok(())
    }

    /// How the last message sent stands.
    pub(crate) fn sending(&mut self) -> Acting<'_> {
        self.sent.map_or(Acting::Idle, |row| acting(&mut self.marks, row))
    }

    fn sends(&self, row: Key, verbs: &Verbs) -> Option<Acts> {
        let text = |role: &str| {
            let column = self.source.columns().iter().find(|column| column.roles().iter().any(|held| held == role))?;
            match self.source.cell(row, column.key()) {
                Some(Value::Text(text)) => Some(text.to_string()),
                _ => None,
            }
        };
        let (name, whom) = (text("message")?, text("caption")?);
        let (target, fields) = (self.source.verb_target(row, &name)?, self.source.row_fields(row)?);
        verbs.catalogue(|catalogue| {
            let verb = catalogue.verb(&name).filter(|verb| for_person(verb, &fields))?;
            let act = act(catalogue, verb, &Availability::Available, target.question(verb, &fields).unwrap_or_default(), |param| {
                target.fills.iter().any(|(name, _)| *name == param.name)
            });
            if !act.unavailable.is_empty() {
                return None;
            }
            let buttons: Vec<_> = buttons(0, &act).into_iter().filter(|button| button.text.is_some()).collect();
            (!buttons.is_empty()).then(|| Acts { acts: vec![act], buttons, text: Some(format!("Message {whom}")), more: false })
        })?
    }
}

impl Table {
    /// The address of whom an inbox's messages go to, and what sends them one
    /// under a text box; `None` where it is one's own, or while they take
    /// none.
    pub fn message(&mut self) -> Option<(&str, &Acts)> {
        let Kind::Described(d) = &mut self.kind else { return None };
        let addressee = d.feed.addressee.as_mut()?;
        addressee.read(&d.feed.served.server.verbs, d.feed.served.server.catalogue);
        Some((addressee.address.as_str(), addressee.offers()?))
    }

    /// Runs button `button` of [`Table::message`] with `text`: refused while
    /// the last message sent has no answer.
    pub fn send(&mut self, button: usize, text: &str) -> Result<(), String> {
        let Kind::Described(d) = &mut self.kind else { return Err(GONE.to_owned()) };
        let addressee = d.feed.addressee.as_mut().ok_or(GONE)?;
        addressee.send(button, text, &d.feed.served.server.verbs, d.feed.served.server.catalogue)?;
        d.serve();
        Ok(())
    }

    /// How the last message sent stands, though its box is no longer offered.
    pub fn sending(&mut self) -> Acting<'_> {
        let Kind::Described(d) = &mut self.kind else { return Acting::Idle };
        d.feed.addressee.as_mut().map_or(Acting::Idle, Addressee::sending)
    }
}
