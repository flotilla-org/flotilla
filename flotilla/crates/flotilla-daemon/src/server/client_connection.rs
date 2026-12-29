use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, RwLock,
    },
};

use flotilla_agent::SharedAgentStateStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::{CommandCaller, DaemonEvent, Message, QueryId, SurfaceDeclaration};
use flotilla_schema::reads::operation;
use flotilla_transport::message::MessageSession;
use tokio::sync::{watch, Notify};
use tracing::{error, info, warn, Instrument};

use super::{remote_commands::RemoteCommandRouter, request_dispatch::RequestDispatcher};

/// Named queries a client connection has subscribed to. Result-set events
/// for other queries are not relayed to the connection.
pub(super) type QuerySubscriptions = Arc<RwLock<HashSet<QueryId>>>;

fn event_subscribed(event: &DaemonEvent, subscriptions: &QuerySubscriptions, session_id: uuid::Uuid) -> bool {
    let query = match event {
        DaemonEvent::ResultSet(result_set) => result_set.query(),
        DaemonEvent::ResultDelta(delta) => delta.query(),
        DaemonEvent::LeafFired(fire) => return fire.watcher_id == session_id,
        DaemonEvent::LeafWaitFailed(failure) => return failure.watcher_id == session_id,
        _ => return true,
    };
    subscriptions.read().expect("query subscriptions lock poisoned").contains(&query)
}

pub(super) struct ClientConnection {
    daemon: Arc<InProcessDaemon>,
    shutdown_request_tx: tokio::sync::mpsc::UnboundedSender<()>,
    shutdown_rx: watch::Receiver<bool>,
    remote_command_router: RemoteCommandRouter,
    client_count: Arc<AtomicUsize>,
    client_notify: Arc<Notify>,
    agent_state_store: SharedAgentStateStore,
    caller: CommandCaller,
}

impl ClientConnection {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        daemon: Arc<InProcessDaemon>,
        shutdown_request_tx: tokio::sync::mpsc::UnboundedSender<()>,
        shutdown_rx: watch::Receiver<bool>,
        remote_command_router: RemoteCommandRouter,
        client_count: Arc<AtomicUsize>,
        client_notify: Arc<Notify>,
        agent_state_store: SharedAgentStateStore,
        caller: CommandCaller,
    ) -> Self {
        Self { daemon, shutdown_request_tx, shutdown_rx, remote_command_router, client_count, client_notify, agent_state_store, caller }
    }

    /// Run a stateful client session that began with a Hello handshake.
    ///
    /// The first message (Hello) has already been consumed and replied to, so
    /// the loop starts by awaiting the next message.
    pub(super) async fn run_stateful(self, session: Arc<MessageSession>, client_session_id: uuid::Uuid, surface: SurfaceDeclaration) {
        let (event_task, request_dispatcher, mut shutdown_rx) = self.start_session(&session, client_session_id, surface);
        request_loop(&session, &request_dispatcher, &self.shutdown_request_tx, &mut shutdown_rx).await;
        self.finish_session(event_task, client_session_id).await;
    }

    /// Common setup: increment client count, subscribe to events, create dispatcher.
    ///
    /// Returns the event relay task, request dispatcher, and the shutdown receiver
    /// (moved out of `self` so the caller can pass it to `request_loop` without
    /// conflicting borrows).
    fn start_session(
        &self,
        session: &Arc<MessageSession>,
        session_id: uuid::Uuid,
        surface: SurfaceDeclaration,
    ) -> (tokio::task::JoinHandle<()>, RequestDispatcher<'_>, watch::Receiver<bool>) {
        let count = self.client_count.fetch_add(1, Ordering::SeqCst) + 1;
        info!(%count, "client connected");
        self.client_notify.notify_one();
        self.daemon.connect_surface(session_id, surface);

        let event_session = Arc::clone(session);
        let mut event_rx = self.daemon.subscribe();
        let subscriptions = QuerySubscriptions::default();
        let event_subscriptions = Arc::clone(&subscriptions);
        let events = async move {
            loop {
                match event_rx.recv().await {
                    Ok(event) => {
                        if !event_subscribed(&event, &event_subscriptions, session_id) {
                            continue;
                        }
                        let msg = Message::Event { event: Box::new(event) };
                        if event_session.write(msg).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!(skipped = n, "event subscriber lagged");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        };
        let event_task = tokio::spawn(events.instrument(operation("client events")));

        let request_dispatcher = RequestDispatcher::new_with_caller(
            &self.daemon,
            &self.remote_command_router,
            &self.agent_state_store,
            session_id,
            subscriptions,
            self.caller.clone(),
        );
        (event_task, request_dispatcher, self.shutdown_rx.clone())
    }

    /// Common teardown: abort event relay, decrement client count.
    async fn finish_session(&self, event_task: tokio::task::JoinHandle<()>, session_id: uuid::Uuid) {
        event_task.abort();
        self.daemon.cancel_session_starts(session_id).await;
        self.daemon.unsubscribe_queries(session_id).await;
        self.daemon.unsubscribe_waits(session_id).await;
        if let Err(error) = self.daemon.disconnect_surface(session_id).await {
            warn!(%error, "failed to disconnect client surface");
        }

        let count = self.client_count.fetch_sub(1, Ordering::SeqCst) - 1;
        info!(%count, "client disconnected");
        self.client_notify.notify_one();
    }
}

/// Read request messages from the session, dispatch them, and write responses.
///
/// Extracted as a free function to avoid borrow conflicts between the
/// `RequestDispatcher` (which borrows fields of `ClientConnection`) and the
/// mutable `shutdown_rx` receiver.
async fn request_loop(
    session: &Arc<MessageSession>,
    request_dispatcher: &RequestDispatcher<'_>,
    shutdown_request_tx: &tokio::sync::mpsc::UnboundedSender<()>,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            message_result = session.read() => {
                match message_result {
                    Ok(Some(msg)) => {
                        match msg {
                            Message::Request { id, request } => {
                                let shutdown_requested = matches!(request, flotilla_protocol::Request::Shutdown);
                                let response = request_dispatcher.dispatch(id, request).await;
                                if session.write(response).await.is_err() {
                                    break;
                                }
                                if shutdown_requested {
                                    info!("graceful shutdown requested by client");
                                    let _ = shutdown_request_tx.send(());
                                    break;
                                }
                            }
                            other => {
                                warn!(msg = ?other, "unexpected message type from client");
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        error!(err = %e, "error reading from client");
                        break;
                    }
                    Ok(None) => break,
                }
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }
}
