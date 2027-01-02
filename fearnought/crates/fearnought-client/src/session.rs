//! An agent session's conversation as flotillad serves it: what its refusals and
//! its end mean (`flotilla/docs/conversations.md`).
use std::sync::Arc;
use std::time::Instant;

use conversation_events::{Event, Page, RunError};
use reqwest::StatusCode;

use crate::{Connection, Endpoint, Subject, Update, REQUEST_TIMEOUT};

/// The items a stream's snapshot has, if the session has that many.
const SNAPSHOT_ITEMS: u32 = 50;

/// Whether asking again may get what was refused. flotillad's own refusals go by
/// their code: many that stand for good are a 5xx. One that ended before it
/// began a conversation never has one.
pub(crate) fn may_pass(status: StatusCode, code: Option<&str>) -> bool {
    match code {
        Some(code) => code == "unavailable",
        None => matches!(status.as_u16(), 408 | 429 | 502..=504),
    }
}

/// Whether `event`, the last of a stream, says that what followed it wasn't kept.
pub(crate) fn not_closed(event: &Event) -> bool {
    matches!(event, Event::RunError(RunError { code: Some(code), .. }) if code == "log_not_closed")
}

impl Endpoint {
    /// An ended session's newest items, at least `limit` of them where it has as
    /// many. flotillad has no page for these, only the stream.
    pub(crate) fn ended(&self, session: Subject, limit: u32) -> Result<Page, String> {
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let watch = self.watch(&session, Arc::new(|| {}));
        let mut page: Option<Page> = None;
        loop {
            match watch.next(Some(deadline)) {
                Some(Update::Hello(hello)) => {
                    if let Some(snapshot) = hello.snapshot {
                        page = Some(Page { events: vec![], earlier_items: snapshot.earlier_items, oldest_seq: snapshot.oldest_seq });
                    }
                }
                Some(Update::Event(event)) => {
                    if let Some(page) = &mut page {
                        page.events.push(event);
                    }
                }
                Some(Update::Connection(Connection::Finished { .. })) => break,
                Some(Update::Connection(Connection::Retrying { why, .. })) if page.is_none() => return Err(why),
                Some(Update::Connection(Connection::Failed(why))) => return Err(why),
                Some(Update::Connection(_) | Update::Page(_)) => {}
                None => return Err("its conversation didn't come to an end in time: it may be running still".to_owned()),
            }
        }
        let mut page = page.ok_or("its conversation came with no start")?;
        if limit > SNAPSHOT_ITEMS && page.earlier_items > 0 {
            let mut older = self.page(&session, Some(page.oldest_seq), limit - SNAPSHOT_ITEMS)?;
            older.events.append(&mut page.events);
            page = older;
        }
        Ok(page)
    }
}
