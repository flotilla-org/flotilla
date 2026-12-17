//! The vendor's own event stream ([`WayIn::Feed`]), for one instance: opened
//! through the module's feed port, listed after each open, read line by line,
//! and opened again when it ends, fails or falls silent. Nothing here lists:
//! the observer lists when the reader says the stream has opened.
use super::*;
use std::{sync::Weak, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    time::Instant,
};

const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(60);
/// The longest line a feed may send; a longer one ends the stream.
const MAX_LINE: usize = 1 << 20;
/// A stream silent for this many of the vendor's heartbeats is opened again.
const MISSED_HEARTBEATS: u32 = 3;

/// What the stream says next.
pub(super) enum Next {
    /// The stream has opened: what happened before it is not on it, so list.
    Opened,
    Delivery(VendorDelivery),
}

pub(super) struct Reader {
    /// How long the stream may stay silent, when the vendor states a heartbeat.
    silence: Option<Duration>,
    stream: Option<BufReader<module::ByteStream>>,
    /// The part of a line read so far: kept here, so a cancelled read loses nothing.
    line: Vec<u8>,
    heard: Instant,
    /// When the current stream opened.
    since: Instant,
    retry_at: Instant,
    retry: Duration,
    /// Streams opened so far, and lines read on the current one: a line's delivery id.
    opened: u64,
    lines: u64,
}
impl Reader {
    pub(super) fn new(heartbeat_ms: Option<u64>) -> Self {
        let silence = heartbeat_ms.map(|ms| Duration::from_millis(ms).saturating_mul(MISSED_HEARTBEATS));
        let now = Instant::now();
        Self { silence, stream: None, line: Vec::new(), heard: now, since: now, retry_at: now, retry: FIRST_RETRY, opened: 0, lines: 0 }
    }
    /// Drop the stream; the next read opens it again, after a pause that
    /// doubles with each failure up to a minute.
    pub(super) fn reconnect(&mut self) {
        self.stream = None;
        self.line.clear();
        self.retry_at = Instant::now() + self.retry;
        self.retry = (self.retry * 2).min(LAST_RETRY);
    }
    /// A line was delivered. A stream that has stayed open as long as the
    /// longest pause, and delivers, is working: a later failure starts its
    /// pauses again. The longest pause is the threshold because a stream
    /// that fails sooner would, reset, be opened more often than the pauses
    /// allow a failing one. A stream that fails sooner, after one line or on an
    /// error line, keeps doubling them. Only a delivery resets them: a
    /// stream with no heartbeat that stays open quietly for long, then
    /// drops, is opened again after the pause before.
    pub(super) fn delivered(&mut self) {
        if self.since.elapsed() >= LAST_RETRY {
            self.retry = FIRST_RETRY;
        }
    }
    /// Open the stream again at once, as after a new credential.
    pub(super) fn reopen(&mut self) {
        self.stream = None;
        self.line.clear();
        self.retry = FIRST_RETRY;
        self.retry_at = Instant::now();
    }
    /// The stream's next frame. Cancelling it loses nothing: a read is
    /// resumed, and an open is started again.
    pub(super) async fn next(&mut self, instance: &Weak<Instance>) -> Next {
        loop {
            if self.stream.is_none() {
                tokio::time::sleep_until(self.retry_at).await;
                let Some(instance) = instance.upgrade() else { return std::future::pending().await };
                match open(&instance).await {
                    Ok(stream) => {
                        self.stream = Some(BufReader::new(stream));
                        self.opened += 1;
                        self.lines = 0;
                        self.heard = Instant::now();
                        self.since = self.heard;
                        return Next::Opened;
                    }
                    Err(error) => {
                        tracing::warn!(provider = %instance.name, error = %error, "vendor feed unavailable");
                        self.reconnect();
                        continue;
                    }
                }
            }
            match self.line().await {
                Ok(Some(line)) => {
                    self.lines += 1;
                    if line.trim_ascii().is_empty() {
                        continue;
                    }
                    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&line) else {
                        tracing::warn!(provider = %name(instance), "unreadable vendor feed line skipped");
                        continue;
                    };
                    return Next::Delivery(VendorDelivery {
                        event: "feed".into(),
                        delivery_id: format!("{}.{}", self.opened, self.lines),
                        received_at: chrono::Utc::now().into(),
                        body,
                    });
                }
                Ok(None) => {
                    tracing::info!(provider = %name(instance), "vendor feed ended; opening it again");
                    self.reconnect();
                }
                Err(reason) => {
                    tracing::warn!(provider = %name(instance), reason, "vendor feed failed; opening it again");
                    self.reconnect();
                }
            }
        }
    }
    /// The next whole line, None when the stream ends.
    async fn line(&mut self) -> std::result::Result<Option<Vec<u8>>, &'static str> {
        let Self { stream, line, heard, silence, .. } = self;
        let stream = stream.as_mut().expect("an open stream");
        loop {
            let read = stream.fill_buf();
            let chunk = match silence {
                Some(silence) => tokio::time::timeout_at(*heard + *silence, read).await.map_err(|_| "silent past its heartbeats")?,
                None => read.await,
            }
            .map_err(|_| "read failed")?;
            if chunk.is_empty() {
                return Ok(None);
            }
            *heard = Instant::now();
            let (taken, end) = match chunk.iter().position(|b| *b == b'\n') {
                Some(at) => (at + 1, true),
                None => (chunk.len(), false),
            };
            line.extend_from_slice(&chunk[..taken]);
            stream.consume(taken);
            if line.len() > MAX_LINE {
                return Err("a line past its limit");
            }
            if end {
                return Ok(Some(std::mem::take(line)));
            }
        }
    }
}
fn name(instance: &Weak<Instance>) -> String {
    instance.upgrade().map(|i| i.name.clone()).unwrap_or_default()
}
/// The vendor's stream, through the module's feed port, under the same
/// admission and budget as every call, within the request deadline.
async fn open(instance: &Instance) -> Result<module::ByteStream> {
    let call = instance.call_with_budget(Gate::Feed, false, None, |p, c| async move {
        p.operations().feed.ok_or_else(|| refused("operation port unavailable"))?.open(&c).await
    });
    tokio::time::timeout(instance.request_timeout, call).await.unwrap_or_else(|_| {
        Err(ProtocolError::unavailable(format!("opening the feed timed out after {}s", instance.request_timeout.as_secs()), None))
    })
}
