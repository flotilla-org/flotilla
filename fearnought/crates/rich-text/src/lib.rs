//! Rich Text for markdown (#558) and conversations (#614); decided on #538,
//! #540, #541, #546 and #548.
use conversation_events::{Capabilities, Event, Page};
use std::collections::HashMap;
use std::time::Duration;

pub use stream::{ListOp, SubscriptionId, UnknownSubscription};
pub use surface::{Input, Item as SurfaceItem, ItemKind as SurfaceKind, Variant as SurfaceVariant};

mod conversation;
mod documents;
mod drawing;
mod find;
#[doc(hidden)]
pub mod generate;
pub mod heights;
mod html;
mod ingest;
mod log;
mod pages;
mod present;
mod ring;
mod select;
mod tail;
mod tree;
mod view;

#[cfg(test)]
mod conversation_tests;
#[cfg(test)]
mod drawing_tests;
#[cfg(test)]
mod property_tests;
#[cfg(test)]
mod scale_tests;
#[cfg(test)]
mod testkit;
#[cfg(test)]
mod tests;

pub use conversation::{CopyAction, SURFACE_MEDIA_TYPE, TAIL_BYTES, TAIL_ITEMS};
pub use documents::{Document, Typed};
pub use drawing::{Drawing, Placed};
pub use find::{Find, FindOptions, FindStatus, Match, FIND_BUDGET, MATCH_LIMIT};
pub use log::{CHUNK_BYTES, CHUNK_LINES, LINE_CAP};
pub use pages::PAGE;
pub use present::{byte_at_utf16, diff_lines, fixed_rgb, utf16_len, DiffLine, Header, Marks, Run, Target};
pub use ring::{Delta, Op, RING_CAPACITY};
pub use select::{copy_block, html, rendered, Format, Point, Selection};
pub use tree::{
    Alert, Align, Attr, Cell, Children, Color, Detail, Entry, InlineObject, Key, Kind, NodeContent, NodeId, Part, Pending, Role,
    RunSummary, SectionKind, Span, Table, ToolKind, ToolStatus, Tree, NO_STRING, TABLE_MEDIA_TYPE,
};
pub use view::{Anchor, Line, Measure, Metrics, Position, Thumb, View, Window, WindowEntry, OVERSCAN};

#[derive(Debug)]
struct Subscriber {
    /// The generation its last delta brought it to; None before its first.
    generation: Option<u64>,
    view: View,
}

#[derive(Debug)]
pub struct RichText {
    doc: Tree,
    ring: ring::Ring,
    generation: u64,
    subscribers: HashMap<SubscriptionId, Subscriber>,
    next_subscription: u64,
    conversation: Option<Box<conversation::Conversation>>,
}

/// Backfill's slice per poll (#540, decision 10).
pub const BACKFILL_BUDGET: Duration = Duration::from_millis(2);

impl RichText {
    pub fn open(markdown: &str) -> RichText {
        RichText::with_ring_capacity(markdown, RING_CAPACITY)
    }

    /// `capacity` counts changes plus child-list operations; a subscriber
    /// that falls further behind gets a snapshot.
    pub fn with_ring_capacity(markdown: &str, capacity: usize) -> RichText {
        let mut rich = RichText {
            doc: Tree::default(),
            ring: ring::Ring::new(capacity),
            generation: 0,
            subscribers: HashMap::new(),
            next_subscription: 1,
            conversation: None,
        };
        rich.reload(markdown);
        rich
    }

    /// A conversation from contract JSON Lines (#548): its newest items
    /// first; [`RichText::backfill`] fills in the rest.
    pub fn open_conversation(jsonl: &[u8]) -> RichText {
        RichText::conversation_with_ring_capacity(jsonl, RING_CAPACITY)
    }

    pub fn conversation_with_ring_capacity(jsonl: &[u8], capacity: usize) -> RichText {
        RichText::tuned_conversation(jsonl, capacity, conversation::Tuning::default())
    }

    pub(crate) fn tuned_conversation(jsonl: &[u8], capacity: usize, tuning: conversation::Tuning) -> RichText {
        RichText::tuned_thread(jsonl, capacity, tuning, None)
    }

    /// One thread of a conversation, a subagent's, at the root: what a View
    /// of that thread alone shows. The threads it started stay inside the
    /// calls that started them, and the rest of the conversation is left
    /// out.
    pub fn open_thread(jsonl: &[u8], thread: &str) -> RichText {
        RichText::tuned_thread(jsonl, RING_CAPACITY, conversation::Tuning::default(), Some(thread))
    }

    pub(crate) fn tuned_thread(jsonl: &[u8], capacity: usize, tuning: conversation::Tuning, thread: Option<&str>) -> RichText {
        let mut rich = RichText::with_ring_capacity("", capacity);
        let conversation = rich.edit(|sink| conversation::Conversation::open(jsonl, tuning, thread, sink));
        rich.conversation = Some(Box::new(conversation));
        rich
    }

    /// A conversation fed by a watch stream (wheelhouse#691) rather than a
    /// file: [`RichText::receive`] gives it events, newest page first, and
    /// [`RichText::receive_page`] the older ones.
    pub fn watch_conversation(thread: Option<&str>) -> RichText {
        RichText::tuned_thread(b"", RING_CAPACITY, conversation::Tuning::default(), thread)
    }

    /// Events from a watch stream. Returns whether anything changed; false
    /// for markdown.
    pub fn receive(&mut self, events: Vec<Event>) -> bool {
        self.feed(|conversation, sink| conversation.receive(events, sink))
    }

    /// An older page, inserted at the front; the anchor keeps each View
    /// still.
    pub fn receive_page(&mut self, page: Page) -> bool {
        self.feed(|conversation, sink| conversation.receive_page(page, sink))
    }

    fn feed(&mut self, f: impl FnOnce(&mut conversation::Conversation, &mut conversation::Sink)) -> bool {
        let Some(mut conversation) = self.conversation.take() else { return false };
        let before = self.generation;
        self.edit(|sink| f(&mut conversation, sink));
        self.conversation = Some(conversation);
        self.generation != before
    }

    /// Whether the watched thread takes input: its View shows a composer.
    pub fn conversation_takes_input(&self) -> bool {
        self.conversation.as_ref().is_some_and(|c| c.takes_input())
    }

    /// About how many of a watched thread's completed items are not loaded
    /// yet, and the `seq` to page back from.
    pub fn conversation_earlier(&self) -> (u64, u64) {
        self.conversation.as_ref().map_or((0, 0), |c| c.earlier())
    }

    /// The `seq` to ask for older items before, once View `id` reads near the
    /// start of what is loaded.
    pub fn earlier_wanted(&self, id: SubscriptionId) -> Option<u64> {
        let conversation = self.conversation.as_ref().filter(|c| c.more())?;
        let near = self.view(id).is_ok_and(|view| view.near_start(&self.doc));
        near.then_some(conversation.earlier().1)
    }

    /// The watched thread's `status` document, if it publishes one.
    pub fn conversation_status(&self) -> Option<&str> {
        self.conversation.as_ref()?.status()
    }

    /// The state documents of the thread shown, by key; none for markdown.
    pub fn conversation_documents(&self) -> Vec<&Document> {
        self.conversation.as_ref().map(|c| c.documents()).unwrap_or_default()
    }

    /// Moves when a state document is added or changes, and only then.
    pub fn conversation_documents_revision(&self) -> u64 {
        self.conversation.as_ref().map_or(0, |c| c.documents_revision())
    }

    /// What the watched thread's hello says it offers.
    pub fn conversation_capabilities(&self) -> Option<&Capabilities> {
        self.conversation.as_ref()?.capabilities()
    }

    /// Where tool call `id` of the thread shown is, once it is loaded.
    pub fn conversation_tool_call(&self, id: &str) -> Option<Key> {
        self.conversation.as_ref()?.tool_call(id)
    }

    /// The first open Interrupt of a watched thread: the item it shows in,
    /// and its reason, such as `approval`.
    pub fn conversation_open_interrupt(&self) -> Option<(Key, String)> {
        let (key, reason) = self.conversation.as_ref()?.open_interrupt()?;
        Some((key, reason.to_owned()))
    }

    /// The surface Embeds of a watched thread's open Interrupts, which take
    /// input.
    pub fn conversation_open_surfaces(&self) -> impl Iterator<Item = Key> + '_ {
        self.conversation.iter().flat_map(|c| c.open_surfaces())
    }

    /// Applies an input to an open Interrupt's surface Embed `key`: the
    /// RunAgentInput to post when it completes an answer.
    pub fn conversation_surface_input(&mut self, key: Key, component: &str, input: Input) -> Option<String> {
        let mut conversation = self.conversation.take()?;
        let mut body = None;
        self.edit(|sink| body = conversation.surface_input(key, component, input, sink));
        self.conversation = Some(conversation);
        body
    }

    pub fn is_conversation(&self) -> bool {
        self.conversation.is_some()
    }

    /// Whether a conversation's top-level run is open, and the title of its
    /// running tool; not running for markdown.
    pub fn conversation_activity(&self) -> (bool, Option<&str>) {
        self.conversation.as_ref().map_or((false, None), |c| c.activity())
    }

    pub fn conversation_run_started(&self) -> Option<u64> {
        self.conversation.as_ref().and_then(|c| c.run_started())
    }

    pub fn has_user_message(&self, id: &str) -> bool {
        self.conversation.as_ref().is_some_and(|c| c.has_user_message(id))
    }

    /// Shows a prompt sent as user message `id` at a conversation's end,
    /// pending, until the producer's message with that id replaces it.
    pub fn pend_user_message(&mut self, id: &str, text: &str, how: Pending) {
        // Pending already, or arrived: nothing changes, so nothing settles.
        if self.conversation.as_ref().is_none_or(|c| c.has_user_message(id) || c.is_pending(id)) {
            return;
        }
        let Some(mut conversation) = self.conversation.take() else { return };
        self.edit(|sink| conversation.pend(id, text, how, sink));
        self.conversation = Some(conversation);
    }

    /// The input modes the watched thread offers: `steer`, `queue`.
    pub fn conversation_modes(&self) -> &[String] {
        self.conversation.as_ref().map_or(&[], |c| c.modes())
    }

    /// Whether the watched thread lets a queued prompt be withdrawn.
    pub fn conversation_withdraws(&self) -> bool {
        self.conversation.as_ref().is_some_and(|c| c.withdraws())
    }

    /// The message id of the queued prompt whose Turn is `key`, if it can
    /// be withdrawn: its Remove.
    pub fn removable(&self, key: Key) -> Option<&str> {
        self.conversation.as_ref()?.removable(key)
    }

    /// Takes out a pending prompt that won't arrive.
    pub fn withdraw_user_message(&mut self, id: &str) {
        let Some(mut conversation) = self.conversation.take() else { return };
        self.edit(|sink| conversation.withdraw(id, sink));
        self.conversation = Some(conversation);
    }

    /// Bytes appended to a conversation's file, in any pieces: a line waits
    /// for its newline. Returns whether anything changed; false for markdown.
    pub fn append(&mut self, bytes: &[u8]) -> bool {
        self.feed(|conversation, sink| conversation.append(bytes, sink))
    }

    /// Ingests earlier lines for about `budget`, inserting them at the
    /// front; the anchor keeps each View still. Returns the bytes left.
    /// `clock` reads the time since any fixed moment: a browser has no
    /// `Instant`.
    pub fn backfill(&mut self, budget: Duration, clock: impl Fn() -> Duration) -> usize {
        let Some(mut conversation) = self.conversation.take() else { return 0 };
        let left = self.edit(|sink| conversation.backfill(budget, clock, sink));
        self.conversation = Some(conversation);
        left
    }

    /// What `action` copies of the Container `key`, collapsed or not, as
    /// plain text; None if the action doesn't apply to it (or for
    /// markdown).
    pub fn copy_action(&self, key: Key, action: CopyAction) -> Option<String> {
        self.conversation.as_ref()?.copy(key, action)
    }

    /// Whether [`RichText::copy_action`] copies something, cheaply.
    pub fn can_copy(&self, key: Key, action: CopyAction) -> bool {
        self.conversation.as_ref().is_some_and(|c| c.can_copy(key, action))
    }

    /// The whole conversation as markdown, backfilled first so none of it
    /// is missing; None for markdown, which a selection copies. The backfill
    /// runs to the end here, without yielding: a frontend that mustn't wait
    /// on a large file backfills a step a frame and copies once
    /// [`RichText::backfill_remaining`] is 0.
    pub fn copy_all(&mut self) -> Option<String> {
        self.conversation.as_ref()?;
        while self.backfill(Duration::from_secs(1), || Duration::ZERO) > 0 {}
        self.conversation.as_ref().map(|c| c.transcript())
    }

    /// The bytes backfill has yet to read; 0 for markdown.
    pub fn backfill_remaining(&self) -> usize {
        self.conversation.as_ref().map_or(0, |c| c.remaining())
    }

    fn edit<T>(&mut self, f: impl FnOnce(&mut conversation::Sink) -> T) -> T {
        let anchors: Vec<(SubscriptionId, _)> = self.subscribers.iter_mut().map(|(&id, s)| (id, s.view.before_edit(&self.doc))).collect();
        let mut sink = conversation::Sink {
            doc: &mut self.doc,
            ring: &mut self.ring,
            generation: self.generation + 1,
            views: self.subscribers.values_mut().map(|s| &mut s.view).collect(),
            changed: false,
        };
        let out = f(&mut sink);
        if sink.changed {
            self.generation += 1;
        }
        for (id, anchor) in anchors {
            self.subscribers.get_mut(&id).unwrap().view.settle(&self.doc, anchor);
        }
        out
    }

    /// Nodes whose key and content are unchanged keep their versions. A
    /// conversation becomes markdown. Returns whether anything changed.
    /// Offsets are `u32`, so markdown is under 4 GiB. CRLF and lone CR line
    /// endings read as LF.
    pub fn reload(&mut self, markdown: &str) -> bool {
        self.conversation = None;
        assert!(u32::try_from(markdown.len()).is_ok(), "markdown under 4 GiB");
        let markdown = &*ingest::lf_line_endings(markdown);
        let before = view::was(&self.doc);
        let anchors: Vec<(SubscriptionId, _)> = self.subscribers.iter_mut().map(|(&id, s)| (id, s.view.before_edit(&self.doc))).collect();
        let staged = ingest::parse(markdown);
        let changed = self.doc.reconcile(staged, markdown, &mut self.ring, self.generation + 1);
        if changed {
            self.generation += 1;
        }
        for (id, anchor) in anchors {
            let subscriber = self.subscribers.get_mut(&id).unwrap();
            subscriber.view.sync(&self.doc, &before, anchor);
        }
        changed
    }

    pub fn doc(&self) -> &Tree {
        &self.doc
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn subscribe(&mut self) -> SubscriptionId {
        let id = SubscriptionId(self.next_subscription);
        self.next_subscription += 1;
        self.subscribers.insert(id, Subscriber { generation: None, view: View::new(&self.doc) });
        id
    }

    pub fn unsubscribe(&mut self, id: SubscriptionId) -> bool {
        self.subscribers.remove(&id).is_some()
    }

    fn subscriber(&self, id: SubscriptionId) -> Result<&Subscriber, UnknownSubscription> {
        self.subscribers.get(&id).ok_or(UnknownSubscription(id))
    }

    pub fn changed_since(&self, id: SubscriptionId) -> Result<bool, UnknownSubscription> {
        Ok(self.subscriber(id)?.generation != Some(self.generation))
    }

    /// A snapshot for the first poll and for a subscriber that fell off the
    /// ring's end; None if nothing changed.
    pub fn poll(&mut self, id: SubscriptionId) -> Result<Option<Delta>, UnknownSubscription> {
        let generation = self.generation;
        let subscriber = self.subscribers.get_mut(&id).ok_or(UnknownSubscription(id))?;
        let delta = match subscriber.generation {
            Some(since) if since == generation => return Ok(None),
            Some(since) if since >= self.ring.floor() => ring::changes(&self.doc, &self.ring, since, generation),
            _ => ring::snapshot(&self.doc, generation),
        };
        subscriber.generation = Some(generation);
        Ok(Some(delta))
    }

    pub fn view(&self, id: SubscriptionId) -> Result<&View, UnknownSubscription> {
        Ok(&self.subscriber(id)?.view)
    }

    pub fn view_mut(&mut self, id: SubscriptionId) -> Result<(&Tree, &mut View), UnknownSubscription> {
        let subscriber = self.subscribers.get_mut(&id).ok_or(UnknownSubscription(id))?;
        Ok((&self.doc, &mut subscriber.view))
    }
}
