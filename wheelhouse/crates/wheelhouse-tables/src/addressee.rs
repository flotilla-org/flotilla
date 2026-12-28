//! Whom the messages in an inbox go to, and what sends them one, whatever is
//! selected in it (docs/core/sidebar-design/inbox.md). The served row says
//! which verb that is; none is named here.
use binnacle_core::{Availability, AxisConfig, Grid, Key};
use binnacle_described::{DescribedSource, Event, HostRequest, Scope, Unserved, Verbs};
use binnacle_format::Value;
use rigging_verbs::for_person;

use crate::acts::{act, acting, buttons, confirm, idle, Acting, Acts};
use crate::described::row_at;
use crate::feed::invocation_of;
use crate::{Kind, Random, Table};

/// The table with a row for each agent messages can go to.
const TABLE: &str = "crew";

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
    fn read(&mut self, verbs: &Verbs, catalogue: u64) {
        let of = self.source.row_keys().first().map(|&row| (row, self.revision, catalogue));
        if self.of != of {
            self.of = of;
            self.acts = of.and_then(|(row, ..)| self.sends(row, verbs)).unwrap_or_default();
        }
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
            let act = act(catalogue, verb, &Availability::Available, confirm(verb, &target, &fields), |param| {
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
        addressee.read(&d.feed.verbs, d.feed.catalogue);
        (!addressee.acts.buttons.is_empty()).then_some((addressee.address.as_str(), &addressee.acts))
    }

    /// Runs button `button` of [`Table::message`] with `text`: refused while
    /// the last message sent has no answer.
    pub fn send(&mut self, button: usize, text: &str) -> Result<(), String> {
        const GONE: &str = "messages can't be sent to them now";
        let (act, given) = self.message().ok_or(GONE)?.1.pressed(button, text)?;
        let Kind::Described(d) = &mut self.kind else { return Err(GONE.to_owned()) };
        let addressee = d.feed.addressee.as_mut().ok_or(GONE)?;
        let (row, ..) = addressee.of.ok_or(GONE)?;
        if let Some(sent) = addressee.sent {
            idle(acting(&mut addressee.marks, sent))?;
        }
        let act = &addressee.acts.acts[act];
        let values = act.values(&given)?;
        if !addressee.source.invoke(&mut addressee.marks, &act.verb, &[row], &values) {
            return Err(GONE.to_owned());
        }
        addressee.sent = Some(row);
        d.serve();
        Ok(())
    }

    /// How the last message sent stands, though its box is no longer offered.
    pub fn sending(&mut self) -> Acting<'_> {
        let Kind::Described(d) = &mut self.kind else { return Acting::Idle };
        let addressee = d.feed.addressee.as_mut().and_then(|addressee| Some((addressee.sent?, addressee)));
        addressee.map_or(Acting::Idle, |(row, addressee)| acting(&mut addressee.marks, row))
    }
}
