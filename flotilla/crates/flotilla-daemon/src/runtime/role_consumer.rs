//! A host's service role served through its inbox (#3108): a service bound to
//! `host:<h>/role:<role>`, answering each request as it arrives. A request is taken with the
//! service's receipt, which its sender reads as the answer, or dropped as failed, with the
//! service's own reason, when the service could not do what it asked. It wakes on the inbox's
//! watch only.
//!
//! A role does not stop quietly (#4800). A watch whose cursor the log can no longer bridge, as an
//! archive's expunge makes it, is opened again at the log's head and the inbox read afresh, which
//! is what an expired cursor asks for; a request whose handling panics fails alone. A role that
//! cannot go on ends loudly: requests to it are refused here from then, and those it holds are
//! dropped with its reason, so whoever waits on one is told.

use std::{panic::AssertUnwindSafe, sync::Arc};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_engine_messages::MessagePrimitives;
use flotilla_inbox::{InboxBackend, Pending};
use flotilla_schema::Timestamp;
use flotilla_state_machines::machines::{consumer::Receiver, message::Deliver};
use futures::{FutureExt, TryStreamExt};
use tracing::{error, info, warn};

/// How many times in a row a role's inbox watch may fail to open, or fail other than by expiring,
/// with no request answered between, before the role ends.
const WATCH_ATTEMPTS: usize = 3;

/// What the role's service made of one request.
pub(super) enum Handled {
    /// Done, or nothing to do: the request takes the service's receipt.
    Answered,
    /// Not done, for this reason: the request is dropped, and its sender's wait fails.
    Failed(String),
}

/// One service role at this host.
#[async_trait]
pub(super) trait RoleRequests: Send + Sync {
    /// The role's name, which names its service and its inbox under this host.
    fn role(&self) -> &'static str;
    /// The role's inbox at host `home`.
    fn inbox(&self, home: &str) -> Result<Address, String>;
    /// Does what request `item` asks of this host.
    async fn handle(&self, item: &Pending, home: &str) -> Handled;
}

/// Serves `requests` until it cannot go on, then ends the role loudly: refused here from then,
/// and every request it holds dropped with the reason.
pub(super) async fn serve_role(primitives: Arc<MessagePrimitives>, requests: Arc<dyn RoleRequests>) {
    let reason = match AssertUnwindSafe(serve(&primitives, requests.as_ref())).catch_unwind().await {
        Ok(reason) => reason,
        Err(panic) => format!("it panicked: {}", panic_message(panic.as_ref())),
    };
    end(&primitives, requests.as_ref(), &reason).await;
}

/// Serves `requests`; why it could not go on.
async fn serve(primitives: &MessagePrimitives, requests: &dyn RoleRequests) -> String {
    let home = primitives.home().to_owned();
    let address = match requests.inbox(&home) {
        Ok(address) => address,
        Err(error) => return error,
    };
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    let consumer = match primitives.register_service(requests.role(), now).await {
        Ok(consumer) => consumer,
        Err(error) => return format!("register its consumer: {error}"),
    };
    let inbox = primitives.inbox();
    // Bound here as well as by the delivery pass: binding is an idempotent insert.
    if let Err(error) = inbox.bind(address.clone(), consumer.clone()).await {
        return format!("bind {address}: {error}");
    }
    primitives.role_serving(&address);
    let mut failures = 0;
    loop {
        // The watch is opened before pending is read, so a request admitted between the two
        // still wakes the role.
        let mut watch = match inbox.watch(&address, None).await {
            Ok(watch) => watch,
            Err(error) => {
                failures += 1;
                if failures >= WATCH_ATTEMPTS {
                    return format!("watch {address}: {error}");
                }
                warn!(%address, %error, "a service role's inbox watch could not be opened; it is opened again");
                continue;
            }
        };
        loop {
            answer_pending(primitives, requests, &address, &consumer, &home).await;
            match futures::StreamExt::next(&mut watch).await {
                Some(Ok(_)) => failures = 0,
                // The log cannot bridge the cursor any more (an archive expunged what lay past it):
                // a new watch at its head, and the inbox read afresh, miss nothing. Not a failure.
                Some(Err(flotilla_inbox::Error::CursorExpired)) => {
                    info!(%address, "a service role's inbox watch expired; it is opened again and its inbox read afresh");
                    break;
                }
                Some(Err(error)) => {
                    warn!(%address, %error, "a service role's inbox watch failed; it is opened again");
                    failures += 1;
                    break;
                }
                None => {
                    warn!(%address, "a service role's inbox watch ended; it is opened again");
                    failures += 1;
                    break;
                }
            }
        }
        if failures >= WATCH_ATTEMPTS {
            return format!("the watch of {address} kept failing");
        }
    }
}

/// Ends the role at this home for `reason`, loudly: it is refused here from now, and every request
/// it holds is dropped with the reason, which ends its sender's wait.
async fn end(primitives: &MessagePrimitives, requests: &dyn RoleRequests, reason: &str) {
    let (role, home) = (requests.role(), primitives.home().to_owned());
    error!(role, %reason, "a service role stopped; requests to it here are refused, and those it held are dropped");
    let address = match requests.inbox(&home) {
        Ok(address) => address,
        Err(error) => return error!(role, %error, "a stopped service role has no inbox to refuse"),
    };
    primitives.role_ended(&address, reason);
    let dropped = format!("the {role} at {home} stopped: {reason}");
    match primitives.pending_in(&address) {
        Ok(pending) => {
            for (_, message) in pending.into_iter().filter(|(held, _)| *held == home) {
                if let Err(error) = primitives.fail_request(message.name(), &dropped).await {
                    warn!(role, message = %message.name(), %error, "a stopped service role's request could not be dropped");
                }
            }
        }
        Err(error) => warn!(role, %error, "a stopped service role's requests could not be read to drop them"),
    }
}

/// What a panic said, when it said it as text.
fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    match (panic.downcast_ref::<&str>(), panic.downcast_ref::<String>()) {
        (Some(message), _) => (*message).to_owned(),
        (_, Some(message)) => message.clone(),
        _ => "no message".to_owned(),
    }
}

async fn answer_pending(primitives: &MessagePrimitives, requests: &dyn RoleRequests, address: &Address, consumer: &Receiver, home: &str) {
    let inbox = primitives.inbox();
    let pending: Result<Vec<Pending>, _> = match inbox.pending(address, consumer, &super::primitives::delivery_rules()).await {
        Ok(stream) => stream.try_collect().await,
        Err(error) => Err(error),
    };
    match pending {
        Ok(pending) => {
            for item in pending {
                // A request whose handling panics fails alone: the role goes on with the next.
                let handled = match AssertUnwindSafe(requests.handle(&item, home)).catch_unwind().await {
                    Ok(handled) => handled,
                    Err(panic) => {
                        Handled::Failed(format!("the {} panicked handling it: {}", requests.role(), panic_message(panic.as_ref())))
                    }
                };
                answer(primitives, &item, consumer, handled).await;
            }
        }
        Err(error) => warn!(%address, %error, "a service role could not read its inbox; it reads again at the next request"),
    }
}

async fn answer(primitives: &MessagePrimitives, item: &Pending, consumer: &Receiver, handled: Handled) {
    let inbox = primitives.inbox();
    let answered = match handled {
        Handled::Answered => match inbox.receive(consumer, &item.message, item.mode).await {
            Ok(()) => inbox.deliver(&item.message, Deliver { receiver: consumer.clone(), transport: item.mode }).await,
            Err(error) => Err(error),
        }
        .map_err(|error| error.to_string()),
        Handled::Failed(reason) => {
            warn!(message = %item.message, %reason, "a service role could not do what a request asked; it is dropped");
            primitives.fail_request(&item.message, &reason).await
        }
    };
    if let Err(error) = answered {
        warn!(message = %item.message, %error, "a service role could not answer a request; it answers at the next request");
    }
}
