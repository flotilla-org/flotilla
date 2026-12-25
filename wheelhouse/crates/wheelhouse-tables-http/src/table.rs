use std::ops::{Deref, DerefMut};
use std::time::{Duration, SystemTime};

use binnacle_core::{Grid, ParamValue, Stamped};
use binnacle_described::std_random;
use binnacle_described_http::Options;
use binnacle_format::Timestamp;
use wheelhouse_tables::{Metrics, Table};

use crate::watcher::Watcher;
use crate::{ServedLink, Wake};

/// A [`Table`] with the thread that reads it, where its rows come from a
/// server. The calls that ask something of the server are its own, so each
/// ask goes at once; the rest are the table's.
pub struct ServedTable {
    table: Table,
    watcher: Option<Watcher>,
}

impl From<Table> for ServedTable {
    /// One whose rows are given, which reads nothing.
    fn from(table: Table) -> ServedTable {
        ServedTable { table, watcher: None }
    }
}

impl ServedTable {
    /// The table at `link` and an empty Grid for it, as
    /// [`Table::open_described`] opens them. `wake` is called from another
    /// thread whenever data comes; the host then draws a frame, which takes
    /// it in. `None` if no thread could start.
    pub fn open(link: &ServedLink, metrics: Metrics, utc_offset: i32, wake: Wake) -> Option<(ServedTable, Grid)> {
        let watcher = Watcher::start(Options::new(link.endpoint.clone()), None, wake).ok()?;
        let (table, grid) = Table::open_described(&link.link, metrics, utc_offset, std_random);
        Some((ServedTable { table, watcher: Some(watcher) }, grid))
    }

    /// Takes in what came, then [`Table::tick`]s at this machine's time.
    pub fn tick(&mut self, grid: &mut Grid, now: Duration) -> Option<Duration> {
        if let Some(watcher) = &self.watcher {
            watcher.give(&mut self.table);
        }
        let date = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        let wake = self.table.tick(grid, now, Timestamp::from_unix_nanos(date.as_nanos() as i128));
        self.serve();
        wake
    }

    /// As [`Table::pump`].
    pub fn pump(&mut self, grid: &mut Grid, pass_on: impl FnMut(Stamped)) {
        self.table.pump(grid, pass_on);
        self.serve();
    }

    /// As [`Table::act`].
    pub fn act(&mut self, verb: &str, values: &[(String, ParamValue)], grid: &mut Grid) -> bool {
        let ran = self.table.act(verb, values, grid);
        self.serve();
        ran
    }

    /// As [`Table::press`].
    pub fn press(&mut self, grid: &mut Grid, button: usize, text: &str) -> Result<(), String> {
        let pressed = self.table.press(grid, button, text);
        self.serve();
        pressed
    }

    /// As [`Table::run_act`].
    pub fn run_act(&mut self, grid: &mut Grid, act: usize, given: &[impl AsRef<str>]) -> Result<(), String> {
        let ran = self.table.run_act(grid, act, given);
        self.serve();
        ran
    }

    /// As [`Table::send`].
    pub fn send(&mut self, button: usize, text: &str) -> Result<(), String> {
        let sent = self.table.send(button, text);
        self.serve();
        sent
    }

    fn serve(&mut self) {
        if let Some(watcher) = &self.watcher {
            watcher.send(&mut self.table);
        }
    }
}

impl Deref for ServedTable {
    type Target = Table;

    fn deref(&self) -> &Table {
        &self.table
    }
}

impl DerefMut for ServedTable {
    fn deref_mut(&mut self) -> &mut Table {
        &mut self.table
    }
}
