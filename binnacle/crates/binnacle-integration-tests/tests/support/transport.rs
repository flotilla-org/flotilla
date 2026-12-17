use std::time::{Duration, Instant};

use binnacle_described_http::{Blocking, Event};
use binnacle_testkit::Scenario;

use super::support::{Table, apply, feed};

/// Feeds the scenario's source what `transport` brings, opening each watch
/// it asks for, until it is synced.
pub fn until_synced(s: &mut Scenario<Table>, transport: &Blocking) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(request) = s.source.0.poll_request() {
            transport.open(request);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        match transport.recv_timeout(left).expect("an event in time") {
            Event::Message(message) => {
                feed(s, message);
            }
            Event::Ended => {
                let received = s.source.0.ended();
                apply(s, received);
            }
            other => panic!("{other:?}"),
        }
        if s.source.0.status().synced && !s.source.0.has_request() {
            return;
        }
    }
}
