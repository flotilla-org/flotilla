//! One message a page has open by its address: what it says, whether it still
//! waits, what can be done with it, and whose conversation it belongs to.
use std::time::Duration;

use binnacle_core::Grid;
use binnacle_described::decoded;
use binnacle_format::Timestamp;
use serde::Serialize;
use tsify::Tsify;
use wheelhouse_tables::{conversation_of, Acting, Link, Random, Table};

use crate::hub::Reader;
use crate::inbox::{draw, open, InboxAct};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Stands {
    Looking,
    Waiting,
    /// It waits no more, and can still be answered.
    SetAside,
    Over,
    /// Nothing knows it.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Tsify)]
pub struct MessageView {
    pub address: String,
    pub stands: Stands,
    pub says: String,
    pub title: String,
    /// Its place and its badges, but for the state that `says` tells.
    pub line: String,
    pub time: String,
    /// What it says, as HTML that is safe to show.
    pub text: String,
    /// The addresses it is about.
    pub about: Vec<String>,
    /// What can be done with it.
    pub acts: Vec<InboxAct>,
    /// What can be done with what it is about, none of which answers it.
    pub others: Vec<InboxAct>,
    /// The last act run on it hasn't been answered.
    pub pending: bool,
    /// Why the last act run on it failed; empty when none did.
    pub failed: String,
    /// Where the conversation it belongs to opens.
    pub conversation: Option<String>,
    /// Why there is no conversation to show; empty when there is one, or that
    /// isn't known.
    pub alone: String,
}

/// Whose conversation a message belongs to: its convoy or session, and the
/// role in it.
pub type Asker = (String, Option<String>);

pub struct Message {
    pub address: String,
    pub reader: Reader,
    /// Once flotillad has said who is reading.
    open: Option<(Table, Grid)>,
    /// The table's revision when the view was read; none once it may read
    /// otherwise for another reason.
    read: Option<u64>,
    view: Option<MessageView>,
    /// The page has said why its last act failed.
    told: bool,
}

impl Message {
    pub fn new(address: &str, reader: Reader) -> Message {
        Message { address: address.to_owned(), reader, open: None, read: None, view: None, told: false }
    }

    pub fn open(&mut self, link: &Link, utc_offset: i32, random: Random) {
        let (mut table, grid) = open(link, utc_offset, random);
        table.select(&self.address);
        table.omit_badge("state");
        self.open = Some((table, grid));
        self.touch();
    }

    pub fn table(&mut self) -> Option<&mut Table> {
        self.open.as_mut().map(|(table, _)| table)
    }

    pub fn touch(&mut self) {
        self.read = None;
    }

    /// The page shows it afresh.
    pub fn forget(&mut self) {
        self.view = None;
        self.touch();
    }

    /// An act on it has no answer yet, or failed and the page hasn't said so:
    /// it is kept though the page has left it.
    pub fn busy(&mut self) -> bool {
        self.open.as_mut().is_some_and(|(table, grid)| match table.acting(grid) {
            Acting::Idle => false,
            Acting::Pending => true,
            Acting::Failed(_) => !self.told,
        })
    }

    /// Draws a frame at `now`, at `date`, and gives the view where it reads
    /// otherwise than the last did. `shown` says whether the page has it open.
    pub fn frame(&mut self, now: Duration, date: Timestamp, shown: bool) -> Option<MessageView> {
        if let Some((table, grid)) = &mut self.open {
            draw(table, grid, now, date);
            if self.read == Some(table.revision()) {
                return None;
            }
        }
        let view = self.read();
        self.told = shown && !view.failed.is_empty();
        self.read = self.open.as_ref().map(|(table, _)| table.revision());
        (self.view.as_ref() != Some(&view)).then(|| {
            self.view = Some(view.clone());
            view
        })
    }

    /// Whose conversation it belongs to: its sender's, or for one that
    /// flotilla sends of a crew, that crew's.
    pub fn asker(&self) -> Option<Asker> {
        let (table, _) = self.open.as_ref()?;
        ["sender", "subject"].iter().find_map(|field| conversation_of(&table.selected_field(field)?))
    }

    /// Runs its act `act` with a text for each of its fields.
    pub fn run(&mut self, act: usize, given: &[String]) -> Result<(), String> {
        self.touch();
        let (table, grid) = self.open.as_mut().ok_or("it hasn't come yet")?;
        table.run_act(grid, act, given)
    }

    fn read(&mut self) -> MessageView {
        let asker = self.asker();
        let mut view = MessageView {
            address: self.address.clone(),
            stands: Stands::Looking,
            says: "Looking for this message…".to_owned(),
            title: String::new(),
            line: String::new(),
            time: String::new(),
            text: String::new(),
            about: Vec::new(),
            acts: Vec::new(),
            others: Vec::new(),
            pending: false,
            failed: String::new(),
            conversation: asker.map(|(address, _)| address),
            alone: String::new(),
        };
        let Some((table, grid)) = &mut self.open else { return view };
        let Some((row, item)) = table.selected_row().zip(table.selected().cloned()) else {
            match table.status() {
                Some(status) => view.says = status,
                None if !table.empty_message(grid).is_empty() => {
                    view.stands = Stands::Unknown;
                    view.says = "Nothing here knows this message. The link may be wrong, or the message is no longer kept.".to_owned();
                }
                None => {}
            }
            return view;
        };
        (view.title, view.text) = (item.title, rich_text::html(&item.text));
        view.about = item.about.into_iter().map(|(_, address)| address).filter(|address| *address != self.address).collect();
        (view.line, view.time) = crate::inbox::line(table, row);
        (view.stands, view.says) = stands(table);
        for (index, act) in table.acts().acts.iter().enumerate() {
            let mut shown = InboxAct::of(index, act);
            if act.about {
                view.others.push(shown);
                continue;
            }
            if view.stands == Stands::Over && shown.unavailable.is_empty() {
                shown.unavailable.clone_from(&view.says);
            }
            // Its one box is named for what it does.
            if let [field] = shown.fields.as_mut_slice() {
                field.label.clone_from(&shown.label);
            }
            view.acts.push(shown);
        }
        // What takes an answer comes before what only needs a press.
        view.acts.sort_by_key(|act| act.fields.is_empty());
        match table.acting(grid) {
            Acting::Idle => {}
            Acting::Pending => view.pending = true,
            Acting::Failed(why) => why.clone_into(&mut view.failed),
        }
        if view.conversation.is_none() {
            let sender = table.selected_field("sender").unwrap_or_default();
            let name = sender.rsplit('/').next().and_then(|last| decoded(last.split_once(':')?.1));
            view.alone = format!("{} sent this, and has no conversation to show.", name.as_deref().unwrap_or("Its sender"));
        }
        view
    }
}

/// How the message selected in `table` stands, as its row says.
fn stands(table: &Table) -> (Stands, String) {
    let field = |name| table.selected_field(name);
    if field("to_person").as_deref() == Some("false") {
        return (Stands::Over, "This message isn't to you, so it can't be answered here.".to_owned());
    }
    let (stands, says) = match (field("state").as_deref(), field("ended").as_deref()) {
        (Some("waiting"), _) => (Stands::Waiting, "Waiting on you."),
        (Some("set aside"), _) => (Stands::SetAside, "No longer waiting: it was acknowledged. It can still be answered."),
        (_, Some("answered")) => (Stands::Over, "No longer waiting: it was answered."),
        (_, Some("acknowledged")) => (Stands::Over, "No longer waiting: it was acknowledged."),
        (_, Some("replaced")) => (Stands::Over, "No longer waiting: a newer message replaced it."),
        (_, Some("withdrawn")) => (Stands::Over, "No longer waiting: it was withdrawn."),
        (_, Some("received")) => (Stands::Over, "No longer waiting: nothing more is asked of you."),
        (_, Some("undelivered")) => (Stands::Over, "No longer waiting: it expired, or couldn't be delivered."),
        // An older flotillad doesn't say which.
        _ => (Stands::Over, "No longer waiting: it was answered, acknowledged or replaced."),
    };
    (stands, says.to_owned())
}
