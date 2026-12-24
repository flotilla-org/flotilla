//! The described tables selection reads, kept live: each is a source fed by its own watch on the
//! daemon, so a change arrives as the rows that changed and nothing is listed again. A watch that
//! ends is opened again once, as the source asks; a daemon that cannot be reached then is the
//! viewer's to reach again.

use binnacle_described::{decode_json_line, DescribedSource, HostRequest, Received, Scope, WatchRequest};

use flotilla_client::DaemonEndpoint;

use super::http::{get_from, Failure, Lines};

pub const TERMINALS: &str = "terminal_session";
pub const AGENTS: &str = "agent_session";
pub const CONVOYS: &str = "convoys";
const NAMESPACE: &str = "flotilla";

/// One table: its source, the watch feeding it, and a request for it not yet served. Every await
/// here may be cut short by another watch's message; a request cut short is served next time.
struct Watched {
    source: DescribedSource,
    lines: Option<Lines>,
    pending: Option<WatchRequest>,
}

impl Watched {
    fn new(table: &str) -> Self {
        Self { source: DescribedSource::new(table, Scope::new(NAMESPACE)), lines: None, pending: None }
    }

    /// Serves what the source asks: its watch, opened (again).
    async fn serve(&mut self, daemon: &DaemonEndpoint) -> Result<(), Failure> {
        while let Some(HostRequest::OpenWatch(watch)) = self.source.poll_request() {
            self.pending = Some(watch);
        }
        if let Some(watch) = &self.pending {
            self.lines = None;
            self.lines = Some(get_from(daemon, &watch.target(), "application/x-ndjson").await?);
            self.pending = None;
        }
        Ok(())
    }

    /// Takes the watch's next message; whether it changed the rows.
    async fn next(&mut self, daemon: &DaemonEndpoint) -> Result<bool, Failure> {
        self.serve(daemon).await?;
        let table = self.source.table().to_owned();
        let line = match self.lines.as_mut() {
            Some(lines) => lines.next().await.map_err(|error| Failure::Unreachable(format!("the {table} watch: {error}")))?,
            None => None,
        };
        let applied = match line {
            Some(line) => {
                let message = decode_json_line(&line).map_err(|error| Failure::Refused(format!("the {table} watch: {error}")))?;
                matches!(self.source.receive(message), Received::Applied(_))
            }
            None => {
                self.lines = None;
                self.source.ended();
                false
            }
        };
        self.serve(daemon).await?;
        if self.source.status().partial {
            return Err(Failure::Refused(format!(
                "the {table} table holds more rows than one watch carries; name the session by its address"
            )));
        }
        Ok(applied)
    }
}

/// The terminal sessions, agent sessions and convoys, as their watches last said.
pub struct Tables {
    daemon: DaemonEndpoint,
    terminals: Watched,
    agents: Watched,
    convoys: Watched,
}

impl Tables {
    /// Opens the three watches on `daemon` and takes each one's rows.
    pub async fn open(daemon: DaemonEndpoint) -> Result<Tables, Failure> {
        let mut tables =
            Tables { daemon, terminals: Watched::new(TERMINALS), agents: Watched::new(AGENTS), convoys: Watched::new(CONVOYS) };
        for watched in [&mut tables.terminals, &mut tables.agents, &mut tables.convoys] {
            watched.serve(&tables.daemon).await?;
            while !watched.source.status().synced {
                watched.next(&tables.daemon).await?;
            }
        }
        Ok(tables)
    }

    /// Tables with no daemon behind them, whose rows a test gives through [`Tables::receive`].
    #[cfg(test)]
    pub fn fed() -> Tables {
        let daemon = DaemonEndpoint::Local(std::path::PathBuf::new());
        let mut tables =
            Tables { daemon, terminals: Watched::new(TERMINALS), agents: Watched::new(AGENTS), convoys: Watched::new(CONVOYS) };
        for watched in [&mut tables.terminals, &mut tables.agents, &mut tables.convoys] {
            assert!(matches!(watched.source.poll_request(), Some(HostRequest::OpenWatch(_))));
        }
        tables
    }

    /// Takes `message` on `table`'s watch.
    #[cfg(test)]
    pub fn receive(&mut self, table: &str, message: serde_json::Value) {
        let watched =
            [&mut self.terminals, &mut self.agents, &mut self.convoys].into_iter().find(|watched| watched.source.table() == table);
        let message = decode_json_line(message.to_string().as_bytes()).expect("a watch message");
        assert!(matches!(watched.expect("a table read here").source.receive(message), Received::Applied(_)));
    }

    /// Resolves once a watch has changed the rows.
    pub async fn changed(&mut self) -> Result<(), Failure> {
        loop {
            let daemon = &self.daemon;
            let changed = tokio::select! {
                changed = self.terminals.next(daemon) => changed?,
                changed = self.agents.next(daemon) => changed?,
                changed = self.convoys.next(daemon) => changed?,
            };
            if changed {
                return Ok(());
            }
        }
    }

    /// The daemon they are read from.
    pub fn daemon(&self) -> &DaemonEndpoint {
        &self.daemon
    }

    pub fn terminals(&self) -> &DescribedSource {
        &self.terminals.source
    }

    pub fn agents(&self) -> &DescribedSource {
        &self.agents.source
    }

    pub fn convoys(&self) -> &DescribedSource {
        &self.convoys.source
    }
}
