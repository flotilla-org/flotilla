//! A host in the app's own process. It answers the messages a daemon answers,
//! with the daemon's own code, but takes and gives them as they are: there is
//! no stream, and one client.
//!
//! It has a thread, which sleeps until a message, a session or a deadline
//! wakes it.
use std::{sync::Weak, thread::JoinHandle};

use cleat_client::{connection::Connection, ffi::Wake, transport::Host};

use super::*;
use crate::host::actor::WakeCallback;

pub(crate) struct InAppHost {
    inbox: Arc<Inbox>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Inbox {
    queue: Mutex<Queue>,
    arrived: Condvar,
}

#[derive(Default)]
struct Queue {
    items: Vec<Item>,
    /// A session has something new.
    woken: bool,
    stopped: bool,
}

enum Item {
    Message(ClientMessage),
    Run(Box<dyn FnOnce(&mut Sessions) + Send>),
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn put(&self, put: impl FnOnce(&mut Queue)) {
        put(&mut self.lock());
        self.arrived.notify_one();
    }

    /// Wait for something to do, or for `until`. None once stopped.
    fn take(&self, until: Option<Instant>) -> Option<Vec<Item>> {
        let mut queue = self.lock();
        loop {
            if queue.stopped {
                return None;
            }
            let left = until.map(|until| until.saturating_duration_since(Instant::now()));
            if std::mem::take(&mut queue.woken) || !queue.items.is_empty() || left == Some(Duration::ZERO) {
                return Some(std::mem::take(&mut queue.items));
            }
            queue = match left {
                None => self.arrived.wait(queue).unwrap_or_else(std::sync::PoisonError::into_inner),
                Some(left) => self.arrived.wait_timeout(queue, left).unwrap_or_else(std::sync::PoisonError::into_inner).0,
            };
        }
    }
}

impl InAppHost {
    /// Start a host whose sessions live under `layout`, joined to a client that
    /// lists those with every tag in `selectors`.
    pub(crate) fn open(layout: RuntimeLayout, selectors: Vec<String>, wake: &Wake) -> Arc<Connection> {
        let host = Arc::new(Self { inbox: Arc::default(), thread: Mutex::default() });
        let connection =
            Connection::join(Arc::clone(&host) as Arc<dyn Host>, DirectorySnapshot { daemon: None, sessions: Vec::new() }, wake.callback());
        let (inbox, client) = (Arc::clone(&host.inbox), Arc::downgrade(&connection));
        let thread = thread::Builder::new()
            .name("cleat-in-app-host".into())
            .spawn(move || {
                let sessions = Sessions::new(layout, selectors);
                if panic::catch_unwind(AssertUnwindSafe(|| serve(sessions, &inbox, &client))).is_err() {
                    inbox.put(|queue| (queue.stopped, queue.items) = (true, Vec::new()));
                    if let Some(client) = client.upgrade() {
                        client.lost("the session host failed");
                    }
                }
            })
            .expect("spawn in-app session host thread");
        *host.thread.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(thread);
        connection
    }

    /// For a session's actor to say that it has something new.
    pub(crate) fn wake(&self) -> WakeCallback {
        let inbox = Arc::clone(&self.inbox);
        Arc::new(move || inbox.put(|queue| queue.woken = true))
    }

    /// Run `job` on the host's thread, after the messages sent before, and wait
    /// for it.
    pub(crate) fn run<R: Send + 'static>(&self, job: impl FnOnce(&mut Sessions) -> R + Send + 'static) -> Result<R, String> {
        let (reply, result) = std::sync::mpsc::channel();
        self.inbox.put(|queue| {
            if !queue.stopped {
                queue.items.push(Item::Run(Box::new(move |sessions| drop(reply.send(job(sessions))))));
            }
        });
        result.recv().map_err(|_| "the session host has stopped".into())
    }
}

impl Host for InAppHost {
    fn kind(&self) -> &'static str {
        "in_process"
    }

    fn send(&self, message: ClientMessage) {
        self.inbox.put(|queue| {
            if !queue.stopped {
                queue.items.push(Item::Message(message));
            }
        });
    }

    fn close(&self) {
        self.inbox.put(|queue| (queue.stopped, queue.items) = (true, Vec::new()));
        let thread = self.thread.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(thread) = thread.filter(|thread| thread.thread().id() != thread::current().id()) {
            let _ = thread.join();
        }
    }
}

fn serve(mut sessions: Sessions, inbox: &Inbox, client: &Weak<Connection>) {
    let mut look_again = None;
    while let Some(items) = inbox.take(look_again) {
        for item in items {
            match item {
                Item::Message(message) => sessions.handle(message),
                Item::Run(job) => job(&mut sessions),
            }
        }
        look_again = sessions.service();
        let messages = sessions.said();
        if !messages.is_empty() {
            let Some(client) = client.upgrade() else { return };
            client.deliver(messages);
        }
    }
}

/// The sessions, as the host's thread has them.
pub(crate) struct Sessions {
    layout: RuntimeLayout,
    hosted: HashMap<String, HostedSession>,
    /// The one client. The daemon's code takes any number.
    clients: Vec<PacketClient>,
    /// The channels that know their program has exited.
    told_exit: HashSet<u32>,
    #[cfg(unix)]
    terminations: Vec<PendingTermination>,
}

const CLIENT: usize = 0;

impl Sessions {
    fn new(layout: RuntimeLayout, selectors: Vec<String>) -> Self {
        let line = Line::Joined(Vec::new());
        let mut client = PacketClient::on(1, line, selectors, crate::output_admission::OutputContext::External);
        (client.views, client.virtual_placements) = (true, true);
        Self {
            layout,
            hosted: HashMap::new(),
            clients: vec![client],
            told_exit: HashSet::new(),
            #[cfg(unix)]
            terminations: Vec::new(),
        }
    }

    /// Host a session whose actor has started, with cells of `cell_size`.
    pub(crate) fn insert(
        &mut self,
        metadata: SessionMetadata,
        actor: SessionActor,
        hosting_epoch: u64,
        cell_size: (u32, u32),
    ) -> Result<(), String> {
        let id = metadata.id.clone();
        if self.hosted.contains_key(&id) {
            return Err(format!("session {id} already exists"));
        }
        actor.set_query_passthrough(false)?;
        let mut hosted = HostedSession::for_views(metadata, actor, hosting_epoch);
        hosted.applied_cell_size = (cell_size.0.max(1), cell_size.1.max(1));
        let entry = directory_entry_for_session(&self.layout, &hosted, &self.clients)?;
        self.hosted.insert(id, hosted);
        broadcast_directory_upsert(entry, &mut self.clients)
    }

    pub(crate) fn layout(&self) -> &RuntimeLayout {
        &self.layout
    }

    pub(crate) fn actor(&self, id: &str) -> Result<&SessionActor, String> {
        self.hosted.get(id).map(|hosted| &hosted.actor).ok_or_else(|| format!("unknown session {id}"))
    }

    /// Stop hosting a session, which ends its program unless it has moved.
    /// `moved` is an attachment that goes with it; the others hear `reason`.
    pub(crate) fn remove(&mut self, id: &str, reason: &str, moved: Option<u32>) {
        if self.hosted.remove(id).is_none() {
            return;
        }
        remove_packet_channels_for_session(id, None, reason, moved, &mut self.clients);
        let open = &self.clients[CLIENT].channels;
        self.told_exit.retain(|channel| open.contains_key(channel));
        let _ = broadcast_directory_remove(id, &mut self.clients);
    }

    /// Ask the session's processes to end, and kill those that do not.
    #[cfg(unix)]
    pub(crate) fn end(&mut self, id: &str) -> Result<(), String> {
        let hosted = self.hosted.get_mut(id).ok_or_else(|| format!("unknown session {id}"))?;
        begin_termination(id, &mut hosted.termination_started, &mut self.terminations, Instant::now, || hosted.actor.terminate_tree())
    }

    #[cfg(not(unix))]
    pub(crate) fn end(&mut self, id: &str) -> Result<(), String> {
        self.actor(id)?.dispatch_signal(TERMINATE_SIGNAL, crate::protocol::SignalTarget::Tree)
    }

    fn handle(&mut self, message: ClientMessage) {
        let channel = message.channel();
        if let ClientMessage::CloseChannel(_) = &message {
            self.told_exit.remove(&channel);
        }
        let handled = handle_client_message(&self.layout, &mut self.hosted, &mut self.clients, CLIENT, message)
            .and_then(|changed| changed.into_iter().try_for_each(|entry| broadcast_directory_upsert(entry, &mut self.clients)));
        // The channel's state is suspect from here on.
        if let Err(message) = handled {
            let close = ClientMessage::CloseChannel(CloseChannel { channel, reason: None });
            let _ = handle_client_message(&self.layout, &mut self.hosted, &mut self.clients, CLIENT, close);
            let _ = self.clients[CLIENT].send(DaemonMessage::ChannelError(ControlError::new(channel, message)));
        }
    }

    /// Say what is new in the sessions. The result is when to look again if
    /// nothing happens before.
    fn service(&mut self) -> Option<Instant> {
        let mut look_again: Option<Instant> = None;
        let mut failed = Vec::new();
        for (id, hosted) in &mut self.hosted {
            // The session stays, with its last screen, for as long as the app
            // wants it. A daemon closes it instead. Read before the renders,
            // which then have all that the program wrote.
            let exit = hosted.actor.observation().exit();
            let mut untold = Vec::new();
            for (channel, attachment) in self.clients[CLIENT].channels.iter_mut().filter(|(_, c)| exit.is_some() && c.session_id == *id) {
                if self.told_exit.insert(*channel) {
                    untold.push(*channel);
                    // The last screen replaces a frame that nobody has taken,
                    // so it has to be whole.
                    if attachment.live.in_flight_generation.take().is_some() {
                        attachment.live.last_source_generation = 0;
                    }
                }
            }
            let pushed = contain_session_unwind(id, || {
                push_due_packet_renders(id, &hosted.actor, &mut self.clients, &mut hosted.packet_render_cache)
            });
            if pushed.is_none() || hosted.actor.worker_finished() {
                failed.push(id.clone());
                continue;
            }
            if let Some(exit) = exit {
                for channel in untold {
                    let _ = self.clients[CLIENT].send(DaemonMessage::Exited(ChannelExit { channel, exit_code: exit.code() }));
                }
            }
            if hosted.running_changed() {
                let told = directory_entry_for_session(&self.layout, hosted, &self.clients)
                    .and_then(|entry| broadcast_directory_upsert(entry, &mut self.clients));
                if told.is_err() {
                    failed.push(id.clone());
                    continue;
                }
            }
            let owed = next_look(id, hosted, &self.clients);
            look_again = look_again.into_iter().chain(owed).min();
        }
        for id in failed {
            self.remove(&id, &format!("session {id} failed"), None);
        }
        #[cfg(unix)]
        {
            self.terminations.retain(|pending| match pending.service(Instant::now(), |tree| tree.kill_survivors()) {
                None => true,
                Some(delivery) => {
                    for err in delivery.errors {
                        eprintln!("session {}: kill after termination: {err}", pending.session_id);
                    }
                    false
                }
            });
            look_again = look_again.into_iter().chain(self.terminations.iter().map(|pending| pending.deadline)).min();
        }
        look_again
    }

    fn said(&mut self) -> Vec<DaemonMessage> {
        match &mut self.clients[CLIENT].line {
            Line::Joined(messages) => std::mem::take(messages),
            Line::Stream(_) => Vec::new(),
        }
    }
}

/// When a stream is owed a frame that its credit holds back for now.
fn next_look(id: &str, hosted: &HostedSession, clients: &[PacketClient]) -> Option<Instant> {
    let latest = hosted.packet_render_cache.latest_generation()?;
    attached_streams(id, clients).filter_map(|stream| stream.retry_at(latest)).min()
}
