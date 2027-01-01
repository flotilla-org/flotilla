//! What a start waits for before its placement can be decided: a look at a host that has not said
//! yet what is there (#4899, #6152).

use std::{
    collections::BTreeSet,
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use chrono::{DateTime, Utc};
use flotilla_resources::{engine_records::Change, Clock, Host, ResourceError, ResourceObject, HEARTBEAT_READY_TTL_SECS};
use flotilla_store::kind_ports::KindQueried;
use futures::{stream::BoxStream, FutureExt, StreamExt};
use tokio_util::sync::CancellationToken;

/// A look a host makes again until it is answered.
pub(crate) struct AwaitedLook {
    /// When the host's heartbeat lapses: nothing is awaited of it past that.
    pub(crate) expires: DateTime<Utc>,
    /// The look, in words that follow "waiting for".
    pub(crate) what: String,
}

impl AwaitedLook {
    /// The look `what` of `host`; none of a host that is not ready, which looks at nothing.
    pub(crate) fn at(host: &ResourceObject<Host>, now: DateTime<Utc>, what: String) -> Option<Self> {
        let mut status = host.status.clone()?;
        status.apply_heartbeat_readiness(now);
        let expires = status.heartbeat_at.filter(|_| status.ready)? + chrono::Duration::seconds(HEARTBEAT_READY_TTL_SECS);
        Some(Self { expires, what })
    }
}

/// Whoever asked for a start, told what it waits for and able to end the wait.
#[derive(Clone)]
pub(crate) struct Waiter {
    pub(crate) tell: Arc<dyn Fn(&str) + Send + Sync>,
    pub(crate) cancelled: CancellationToken,
}

/// How the admission that runs now waits.
#[derive(Clone)]
enum Waits {
    Told(Waiter),
    /// Not at all: it is refused at once, and this says that it was for want of a look.
    Noted(Arc<AtomicBool>),
}

tokio::task_local! {
    static WAITS: Waits;
}

/// Runs `admission`, telling `tell` what it waits for. Within it a start waits for a look for as
/// long as the look's host is there, or until `cancelled`; any other is refused after a while.
pub async fn telling<T>(tell: Arc<dyn Fn(&str) + Send + Sync>, cancelled: CancellationToken, admission: impl Future<Output = T>) -> T {
    WAITS.scope(Waits::Told(Waiter { tell, cancelled }), admission).await
}

/// Runs `admission`, which waits for no look, for a caller that tries again itself: its result, and
/// whether it was refused for want of a look.
pub(crate) async fn noting<T>(admission: impl Future<Output = T>) -> (T, bool) {
    let wants = Arc::new(AtomicBool::new(false));
    let result = WAITS.scope(Waits::Noted(Arc::clone(&wants)), admission).await;
    (result, wants.load(Ordering::Relaxed))
}

/// Whether this admission waits for no look: it then notes that it was refused for want of one.
pub(crate) fn noted() -> bool {
    let wants = WAITS.try_with(|waits| match waits {
        Waits::Noted(wants) => Some(Arc::clone(wants)),
        Waits::Told(_) => None,
    });
    wants.ok().flatten().inspect(|wants| wants.store(true, Ordering::Relaxed)).is_some()
}

/// Whether whoever asked for this admission cancelled it, so that it was refused nothing.
pub(crate) fn cancelled() -> bool {
    WAITS.try_with(|waits| matches!(waits, Waits::Told(waiter) if waiter.cancelled.is_cancelled())).unwrap_or(false)
}

/// `awaited`, saying that `what` is waited for where that takes any time, unless whoever asked
/// cancels first.
pub(crate) async fn told<T>(awaited: impl Future<Output = T>, what: &str) -> Result<T, String> {
    let mut awaited = std::pin::pin!(awaited);
    let Ok(Waits::Told(waiter)) = WAITS.try_with(Waits::clone) else { return Ok(awaited.await) };
    if let Some(done) = awaited.as_mut().now_or_never() {
        return Ok(done);
    }
    (waiter.tell)(&format!("waiting for {what}"));
    tokio::select! {
        done = awaited => Ok(done),
        () = waiter.cancelled.cancelled() => Err(format!("cancelled while waiting for {what}")),
    }
}

/// The wait of one placement for the looks it is refused without.
pub(crate) struct LookWait {
    changes: BoxStream<'static, Result<Change, ResourceError>>,
    waits: Option<Waits>,
    /// When a start nobody is told about is refused, to be tried again: it holds up others like it.
    bound: tokio::time::Instant,
    told: String,
}

impl LookWait {
    /// Follows what `hosts` publish from now on.
    pub(crate) async fn following(hosts: &dyn KindQueried<Host>, namespace: &str) -> Result<Self, ResourceError> {
        Ok(Self {
            changes: hosts.record_changes(namespace).await?,
            waits: WAITS.try_with(Waits::clone).ok(),
            bound: tokio::time::Instant::now() + Duration::from_secs(HEARTBEAT_READY_TTL_SECS as u64),
            told: String::new(),
        })
    }

    /// Waits until a host publishes something, or may have beaten again. `false` ends the wait:
    /// there is no look to wait for, or nobody waits for it any longer.
    pub(crate) async fn goes_on(&mut self, looks: &[AwaitedLook], clock: &dyn Clock) -> bool {
        let Some(expires) = looks.iter().map(|look| look.expires).min() else { return false };
        if noted() {
            return false;
        }
        let waits_for = looks.iter().map(|look| look.what.as_str()).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("; ");
        if waits_for != self.told {
            tracing::info!(%waits_for, "a convoy start waits for a look at its host");
            if let Some(Waits::Told(waiter)) = &self.waits {
                (waiter.tell)(&format!("waiting for {waits_for}"));
            }
            self.told = waits_for;
        }
        // A moment past its heartbeat's expiry, a host that has not beaten again is no longer ready.
        let lapse = (expires - clock.now()).to_std().unwrap_or_default() + Duration::from_millis(100);
        let lapses = tokio::time::Instant::now() + lapse;
        let Some(Waits::Told(waiter)) = &self.waits else {
            return tokio::time::timeout_at(lapses.min(self.bound), self.changes.next()).await.is_ok_and(|change| change.is_some());
        };
        tokio::select! {
            () = waiter.cancelled.cancelled() => false,
            change = tokio::time::timeout_at(lapses, self.changes.next()) => change.map_or(true, |change| change.is_some()),
        }
    }
}
