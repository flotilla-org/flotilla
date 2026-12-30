use std::path::PathBuf;

use binnacle_described::{decoded, heading};
use binnacle_described_http::Endpoint;
use wheelhouse_tables::Link;

/// A table's link and the server it is read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServedLink {
    pub endpoint: Endpoint,
    pub link: Link,
}

impl ServedLink {
    /// Reads `http://host[:port][/prefix]/tables/{table}[?query]`, or
    /// `http+unix://{socket path, percent-encoded}/tables/{table}[?query]`,
    /// the query as [`Link::read`] has it.
    pub fn parse(link: &str) -> Option<ServedLink> {
        let base = link.split_once("/tables/")?.0;
        let endpoint = if let Some(socket) = base.strip_prefix("http+unix://") {
            let socket = decoded(socket)?;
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
        Some(ServedLink { endpoint, link: Link::read(link, None)? })
    }
}

/// What a tab over the table `name` names says: a described table's name as
/// words (`Agent sessions`), not its link; a canned table's own name.
pub fn title(name: &str) -> String {
    let served = || ServedLink::parse(name).map(|served| served.link.table);
    Link::subscribed_table(name).or_else(served).map(|table| heading(&table)).unwrap_or_else(|| name.to_owned())
}
