//! A described table (#529): binnacle-described's source over a table a
//! server describes, read live over HTTP. The table is opened by its link;
//! the core holds the source, and a thread of its own runs the transport,
//! waking the host whenever an event comes so the table redraws as data
//! arrives. Its columns are laid out as binnacle lays out every described
//! table until the server's Presentations come (#577).

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use binnacle_core::{Axis, Grid, Key};
use binnacle_described::{DescribedSource, Received, Scope, Status};
use binnacle_described_http::{Endpoint, Event, Options};
use binnacle_format::{format, FixedOffset, FormatContext, FormatOptions, Timestamp, Value};
use binnacle_layout::{JsonId, Layout};

use crate::watcher::{Came, Watcher};
use crate::{Align, Cell};

/// Called from the transport's thread whenever an event is waiting.
pub type Wake = Box<dyn Fn() + Send + Sync>;

/// How often a table with relative dates redraws, to keep them current.
const RELATIVE_DATES: Duration = Duration::from_secs(1);

/// A table's link, taken apart: where the server is, the table and the
/// rows' scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub endpoint: Endpoint,
    pub table: String,
    pub namespace: String,
    pub wheres: Vec<String>,
}

impl Link {
    /// Reads `http://host[:port][/prefix]/tables/{table}[?query]`, or
    /// `http+unix://{socket path, percent-encoded}/tables/{table}[?query]`.
    /// The query may give `namespace` (`default` without one, as the
    /// server reads it) and any number of `where` clauses.
    pub fn parse(link: &str) -> Option<Link> {
        let (link, query) = link.split_once('?').unwrap_or((link, ""));
        let (base, table) = link.rsplit_once("/tables/")?;
        let table = decode(table)?;
        if table.is_empty() || table.contains('/') {
            return None;
        }
        let endpoint = if let Some(socket) = base.strip_prefix("http+unix://") {
            let socket = decode(socket)?;
            if socket.is_empty() {
                return None;
            }
            Endpoint::Unix(PathBuf::from(socket))
        } else {
            let host = base.strip_prefix("http://")?;
            if host.is_empty() || host.starts_with('/') {
                return None;
            }
            Endpoint::Tcp(base.to_owned())
        };
        let mut namespace = None;
        let mut wheres = Vec::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = decode(&value.replace('+', " "))?;
            match name {
                "namespace" => namespace = Some(value),
                "where" => wheres.push(value),
                // Anything else is the server's business, not the scope's.
                _ => {}
            }
        }
        let namespace = namespace.unwrap_or_else(|| "default".into());
        Some(Link { endpoint, table, namespace, wheres })
    }

    fn scope(&self) -> Scope {
        self.wheres.iter().fold(Scope::new(self.namespace.clone()), |scope, clause| scope.with_where(clause.clone()))
    }
}

/// `text` with its `%XX` escapes decoded, or `None` if one is malformed or
/// the result is not UTF-8.
fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// How the watch stands, beyond what the source's status says.
#[derive(Clone, Debug, Default, PartialEq)]
enum Connection {
    #[default]
    Open,
    Retrying {
        attempt: u32,
        status: Option<u16>,
        body: String,
    },
    Failed {
        status: Option<u16>,
        body: String,
    },
}

/// A described table: its source and the watch that feeds it.
pub struct Described {
    pub(crate) source: DescribedSource,
    watcher: Watcher,
    connection: Connection,
    zone: FixedOffset,
    /// The columns have been laid out: once, when they are first described.
    laid_out: bool,
}

impl Described {
    /// Opens the table at `link`, its dates drawn `utc_offset` seconds east
    /// of UTC; `wake` is called from another thread whenever data comes.
    pub fn open(link: &Link, utc_offset: i32, wake: Wake) -> std::io::Result<Described> {
        let watcher = Watcher::start(Options::new(link.endpoint.clone()), wake)?;
        let source = DescribedSource::new(link.table.clone(), link.scope()).zone(FixedOffset(utc_offset));
        Ok(Described { source, watcher, connection: Connection::Open, zone: FixedOffset(utc_offset), laid_out: false })
    }

    /// Feeds the source what came, telling `grid` what changed, and serves
    /// what the source asks. Returns how long until the table needs drawing
    /// again by itself (relative dates), or `None`, and whether any rows or
    /// columns changed.
    pub fn tick(&mut self, grid: &mut Grid) -> (Option<Duration>, bool) {
        let mut changed = false;
        for (_, came) in self.watcher.take() {
            let Came::Event(event) = came else { continue };
            let received = match event {
                Event::Message(message) => {
                    self.connection = Connection::Open;
                    self.source.receive(message)
                }
                Event::Ended => self.source.ended(),
                Event::Retrying { attempt, status, body, .. } => {
                    self.connection = Connection::Retrying { attempt, status, body: text(&body) };
                    continue;
                }
                // The transport does not open a failed watch again, so this
                // stands until the table is opened anew.
                Event::Failed { status, body } => {
                    self.connection = Connection::Failed { status, body: text(&body) };
                    continue;
                }
                Event::Unserved(why) => {
                    self.connection = Connection::Failed { status: None, body: why.to_string() };
                    continue;
                }
                // Bytes that are no message: the stream goes on.
                _ => continue,
            };
            if let Received::Applied(notices) = received {
                changed |= !notices.is_empty();
                let described = notices.iter().any(|(axis, _)| *axis == Axis::Cols);
                for (axis, notice) in notices {
                    grid.notify(axis, notice);
                }
                if let Some((spec, totals)) = self.source.poll_view() {
                    grid.view_changed(spec, totals);
                }
                // New columns: say what each supports, and lay them out the
                // first time.
                if described {
                    self.source.declare(grid);
                    if !self.laid_out {
                        self.layout().restore(grid, &self.source);
                        self.laid_out = true;
                    }
                }
            }
        }
        self.serve();
        let options = FormatOptions::default();
        let relative = self.source.columns().iter().any(|c| options.relative_dates(c.role()));
        ((relative && self.source.row_count() != 0).then_some(RELATIVE_DATES), changed)
    }

    /// Opens the watches the source asks for: after what came (a stream
    /// that ended, columns described), and after a View Spec that changes
    /// the `where` clauses its filter sends.
    pub fn serve(&mut self) {
        while let Some(request) = self.source.poll_request() {
            self.watcher.watch(0, request);
        }
    }

    /// How the columns start: binnacle's generic Layout (Nested columns
    /// hidden, the key then the state columns pinned leading), with the
    /// fields the server gave no title hidden too, as bookkeeping
    /// (`metadata.resourceVersion`). Hidden columns stay in the table, for
    /// filters and find.
    fn layout(&self) -> Layout<JsonId, JsonId> {
        let mut layout = self.source.presentation(None, None);
        let untitled = self.source.columns().iter().filter(|c| c.title().is_none() && !c.nested());
        let hidden = &mut layout.view.get_or_insert_with(Default::default).cols.hidden;
        hidden.extend(untitled.map(|c| JsonId::from(c.name())));
        layout
    }

    /// What to say about the table above it, if anything: connecting,
    /// loading, retrying, failed, or only part of its rows shown.
    pub fn status(&self) -> Option<String> {
        status_line(&self.connection, self.source.status(), self.source.row_count())
    }

    pub fn cell(&self, row: Key, col: Key) -> Cell {
        let Some(column) = self.source.column(col) else {
            return Cell { text: String::new(), align: Align::Left };
        };
        let value = self.source.cell(row, col).unwrap_or(&Value::Null);
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let ctx = FormatContext::new(Timestamp::from_unix_nanos(now.as_nanos() as i128), &self.zone);
        let formatted = format(value, column.unit(), column.role(), &FormatOptions::default(), &ctx);
        let align = match formatted.align {
            binnacle_format::Align::Start => Align::Left,
            binnacle_format::Align::End => Align::Right,
        };
        Cell { text: formatted.text, align }
    }

    pub fn header(&self, axis: Axis, key: Key, position: u64) -> String {
        match axis {
            Axis::Cols => self.source.column(key).map(|c| c.header().to_owned()).unwrap_or_default(),
            Axis::Rows => position.saturating_add(1).to_string(),
        }
    }
}

/// The status line for a watch as it stands, its source's status, and the
/// rows it holds. Until the first rows or `synced` come, the table has no
/// rows yet, which the body must not take for an empty table.
fn status_line(connection: &Connection, status: &Status, rows: usize) -> Option<String> {
    match connection {
        Connection::Failed { status, body } => {
            return Some(match (status, body.is_empty()) {
                (None, _) => format!("Couldn't read the table: {body}"),
                (Some(status), true) => format!("Couldn't read the table: HTTP {status}"),
                (Some(status), false) => format!("Couldn't read the table: HTTP {status}: {body}"),
            });
        }
        Connection::Retrying { attempt, status, body } => {
            let why = match status {
                Some(status) => format!("HTTP {status}"),
                None => body.clone(),
            };
            return Some(format!("Reconnecting (attempt {attempt}): {why}"));
        }
        Connection::Open => {}
    }
    if !status.described {
        return Some("Connecting…".into());
    }
    if !status.synced && rows == 0 {
        return Some("Loading…".into());
    }
    if status.partial {
        return Some(format!("Showing the first {rows} rows"));
    }
    None
}

/// The start of a server's answer, as one line of text.
fn text(body: &[u8]) -> String {
    const MOST: usize = 120;
    let text = String::from_utf8_lossy(body);
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_described_table_is_loading_until_its_first_rows_or_synced() {
        let mut status = Status::default();
        status.described = true;
        assert_eq!(status_line(&Connection::Open, &status, 0).as_deref(), Some("Loading…"));
        assert_eq!(status_line(&Connection::Open, &status, 3), None, "rows have come");
        status.synced = true;
        assert_eq!(status_line(&Connection::Open, &status, 0), None, "synced with no rows: an empty table");
    }
}
