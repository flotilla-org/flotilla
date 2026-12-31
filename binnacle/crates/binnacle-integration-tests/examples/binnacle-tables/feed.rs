//! The tables example's live feed, shared with its tests: the events a
//! watch brings, given to the source, the server's verbs catalogue, the
//! verbs the user runs, and what to tell the user of them.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use binnacle_core::{Axis, ChangeNotice, Effect, FacetSubject, Grid};
use binnacle_described::{DescribedSource, HostRequest, Message, Scope, Verbs};
use binnacle_described_http::{Blocking, Event as Wire, Options};
use binnacle_ratatui::cli::Live;

/// The longest [`drain`] takes events at once, so a burst of changes still
/// lets frames draw and keys work between its parts; while changes keep
/// coming, the viewport doesn't wait for input between frames.
pub const BUDGET: Duration = Duration::from_millis(30);

/// What the feed has to say, for the status line (or stderr, piped).
#[derive(Debug, Default)]
pub struct Notes {
    /// Why the transport is reconnecting, while it is.
    pub reconnecting: Option<String>,
    /// How many live messages could not be decoded, and the latest's text.
    /// Unlike `reconnecting`, these stay for the session: a corrupted
    /// message is a signal the user should not lose to the next good one.
    pub undecodable: u32,
    pub latest: Option<String>,
    /// What the latest verb's run gave, or the Facet the user opened.
    pub said: Option<String>,
}

impl Notes {
    /// The undecodable messages, in a line: the count, when several, and
    /// the latest's text.
    pub fn corrupted(&self) -> Option<String> {
        let latest = self.latest.as_deref()?;
        Some(match self.undecodable {
            1 => format!("a live message could not be decoded: {latest}"),
            n => format!("{n} live messages could not be decoded, the latest: {latest}"),
        })
    }

    /// The status line's note: the reconnecting, the corrupted, then what
    /// was said.
    pub fn line(&self) -> Option<String> {
        let parts: Vec<String> = [
            self.reconnecting.clone(),
            self.corrupted(),
            self.said.clone(),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" | "))
    }
}

/// Feeds `source` the events `next` gives while it has any, for up to
/// `budget`, so a burst of changes still lets frames draw and keys work
/// between its parts. The messages in a row are taken in one batch, so a
/// grouped table regroups once for them. Its verbs' answers mark rows on
/// `grid`, once there is one. `open` serves the requests the source makes
/// (the watch again after an end, a verb's command to follow). Keeps
/// `notes` up to date;
/// returns the Change Notices, or why there is no watch: the server's
/// answer if it refused the watch or the retries ran out, or what the
/// transport could not send.
pub fn drain(
    source: &mut DescribedSource,
    mut grid: Option<&mut Grid>,
    mut next: impl FnMut() -> Option<Wire>,
    mut open: impl FnMut(HostRequest),
    notes: &mut Notes,
    budget: Duration,
) -> Result<Vec<(Axis, ChangeNotice)>, String> {
    let mut notices = Vec::new();
    let mut batch = Vec::new();
    let until = Instant::now() + budget;
    loop {
        let event = match Instant::now() < until {
            true => next(),
            false => None,
        };
        if let Some(Wire::Message(message)) = event {
            notes.reconnecting = None;
            // A `table` may ask for a new watch, opened before the next
            // message.
            let table = matches!(message, Message::Table(_));
            batch.push(message);
            if table {
                notices.extend(source.receive_all(std::mem::take(&mut batch)).notices);
                if let Some(request) = source.poll_request() {
                    open(request);
                }
            }
            continue;
        }
        if !batch.is_empty() {
            // Unhandled (a type this source does not know) changes nothing.
            notices.extend(source.receive_all(std::mem::take(&mut batch)).notices);
        }
        let Some(event) = event else {
            break;
        };
        match event {
            Wire::Undecodable(e) => {
                notes.undecodable = notes.undecodable.saturating_add(1);
                notes.latest = Some(e.to_string());
            }
            Wire::Retrying {
                attempt,
                wait,
                status,
                body,
            } => {
                // The body's first line says why, when the server gave one.
                let body = String::from_utf8_lossy(&body);
                let body = body.lines().map(str::trim).find(|l| !l.is_empty());
                let why = match (status, body) {
                    (Some(status), Some(body)) => format!("{status} {body}"),
                    (Some(status), None) => status.to_string(),
                    (None, body) => body.unwrap_or_default().to_owned(),
                };
                let wait = wait.as_millis();
                notes.reconnecting = Some(format!(
                    "reconnecting ({why}), retry {attempt} in {wait} ms"
                ));
            }
            Wire::Ended => {
                source.ended();
            }
            Wire::Failed { status, .. } if source.refused(status) => {}
            Wire::Failed { status, body } => {
                let body = String::from_utf8_lossy(&body);
                return Err(match status {
                    Some(status) => format!("{status} {body}"),
                    None => body.into_owned(),
                });
            }
            Wire::Unserved(why) => return Err(why.to_string()),
            Wire::Answered {
                invocation,
                status,
                body,
            } => {
                if let Some(grid) = grid.as_deref_mut() {
                    source.verb_answered(grid, &invocation, status, &body);
                }
            }
            Wire::Lost { invocation, .. } => {
                if let Some(grid) = grid.as_deref_mut() {
                    source.verb_lost(grid, &invocation);
                }
            }
            _ => {}
        }
        if let Some(request) = source.poll_request() {
            open(request);
        }
    }
    Ok(notices)
}

/// A server's verbs catalogue, read through a watch of each of its tables.
pub struct Catalogue {
    verbs: Verbs,
    watches: Vec<(String, Blocking)>,
}

impl Catalogue {
    /// The verbs of the server `options` reach, in `namespace`, their
    /// tables' watches opened.
    pub fn open(options: &Options, namespace: &str) -> std::io::Result<Catalogue> {
        let verbs = Verbs::new(Scope::new(namespace));
        let mut watches = Vec::new();
        while let Some(request) = verbs.poll_request() {
            let HostRequest::OpenWatch(watch) = &request else {
                continue;
            };
            let transport = Blocking::new(options.clone())?;
            watches.push((watch.table.clone(), transport));
            watches[watches.len() - 1].1.open(request);
        }
        Ok(Catalogue { verbs, watches })
    }

    /// The verbs, to give the source.
    pub fn verbs(&self) -> Verbs {
        self.verbs.clone()
    }

    /// Feeds the catalogue what its watches brought, opening each again
    /// after it ends; whether it may have changed, so the source declares
    /// its row actions again. A server without these tables has no verbs.
    pub fn drain(&self) -> bool {
        let mut changed = false;
        for (table, watch) in &self.watches {
            while let Some(event) = watch.try_recv() {
                match event {
                    Wire::Message(Message::Progress { .. }) => {}
                    Wire::Message(message) => {
                        self.verbs.receive(table, message);
                        changed = true;
                    }
                    Wire::Ended => self.verbs.ended(table),
                    _ => {}
                }
            }
        }
        while let Some(request) = self.verbs.poll_request() {
            let HostRequest::OpenWatch(watch) = &request else {
                continue;
            };
            if let Some((_, transport)) = self.watches.iter().find(|(t, _)| *t == watch.table) {
                transport.open(request);
            }
        }
        changed
    }
}

/// Acts on the Effects the session's Grid drained: runs each verb the user
/// invoked, and says on the status line what a verb's run gave or which
/// Facet the user opened. It opens and runs nothing else.
pub fn act(source: &mut DescribedSource, grid: &mut Grid, effects: Vec<Effect>, notes: &mut Notes) {
    for effect in effects {
        let said = match effect {
            Effect::ActionInvoked {
                action,
                rows,
                values,
            } => {
                source.invoke(grid, &action, &rows, &values);
                continue;
            }
            Effect::ActionResult {
                action,
                subject,
                result,
                ..
            } => format!("{action} {subject}: {result}"),
            Effect::Opened { subject } => format!("opened {subject}"),
            Effect::FacetOpened {
                subject,
                presentation,
                ..
            } => {
                let subject = match subject {
                    Some(FacetSubject::Address(address)) => address,
                    Some(FacetSubject::Related { resource, fields }) => {
                        let fields = fields.iter().map(|(f, v)| format!("{f}={v}"));
                        let fields = fields.collect::<Vec<_>>().join(" ");
                        format!("{} {fields}", resource.as_deref().unwrap_or("row"))
                    }
                    None => "the row".into(),
                };
                let presentation = presentation.as_deref().unwrap_or("view");
                format!("open {presentation} of {subject}")
            }
            _ => continue,
        };
        notes.said = Some(said.split_whitespace().collect::<Vec<_>>().join(" "));
    }
}

/// The session's live feed: the source's watch and its verbs' requests
/// over `rows`, the verbs from `catalogue`, the Effects acted on. A
/// failure of the watch goes to `failed` and ends the session.
pub fn live<'a>(
    rows: &'a Blocking,
    catalogue: &'a Catalogue,
    notes: &'a RefCell<Notes>,
    failed: &'a RefCell<Option<String>>,
) -> Live<'a, DescribedSource> {
    Box::new(move |source, grid, effects| {
        let notes = &mut notes.borrow_mut();
        act(source, grid, effects, notes);
        if catalogue.drain() {
            source.declare(grid);
        }
        while let Some(request) = source.poll_request() {
            rows.open(request);
        }
        let next = || rows.try_recv();
        drain(source, Some(grid), next, |r| rows.open(r), notes, BUDGET)
            .map_err(|e| *failed.borrow_mut() = Some(e))
            .ok()
    })
}
