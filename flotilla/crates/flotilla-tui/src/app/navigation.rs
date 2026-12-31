use flotilla_protocol::ViewAddress;

use super::App;

impl App {
    pub fn switch_tab(&mut self, idx: usize) {
        if self.views.switch_to(idx) {
            self.dismiss_modals();
            self.sync_active_view();
        }
    }

    pub fn next_tab(&mut self) {
        self.dismiss_modals();
        self.views.step(1);
        self.sync_active_view();
    }

    pub fn prev_tab(&mut self) {
        self.dismiss_modals();
        self.views.step(-1);
        self.sync_active_view();
    }

    /// Focus the View at `address`, opening a tab for it if needed. Scoped
    /// sessions navigate in place (with a back stack) instead of growing a
    /// tab set — the pane stays one View (ADR 0013).
    pub fn open_view(&mut self, address: ViewAddress) {
        if matches!(address, ViewAddress::Repo { .. }) {
            self.set_error_message("Repo views have been retired; open a project or checkout view".into());
            return;
        }
        self.dismiss_modals();
        if self.views.open_or_focus(address) {
            self.subscriptions_dirty = true;
            self.persist_open_views();
        }
        self.sync_active_view();
    }

    /// Navigate in place inside the active tab. The previous address and its
    /// table state remain on that tab's history stack.
    pub fn drill_view(&mut self, address: ViewAddress) {
        if matches!(address, ViewAddress::Repo { .. }) {
            return;
        }
        self.dismiss_modals();
        if self.views.drill(address) {
            self.subscriptions_dirty = true;
            self.persist_open_views();
            self.sync_active_view();
        }
    }

    /// Pop the active tab's in-place navigation history.
    pub fn back_view(&mut self) -> bool {
        if self.views.back() {
            self.dismiss_modals();
            self.subscriptions_dirty = true;
            self.persist_open_views();
            self.sync_active_view();
            true
        } else {
            false
        }
    }

    /// Scoped-mode back navigation: return to the View the last in-place
    /// open left behind. Returns true if navigation happened.
    pub fn scoped_back(&mut self) -> bool {
        self.back_view()
    }

    /// Return to the previously active tab (overview dismiss).
    pub fn switch_to_last_view(&mut self) {
        if self.views.switch_to_last() {
            self.dismiss_modals();
            self.sync_active_view();
        }
    }

    /// Move the active tab by `delta`. Returns true if the order changed.
    pub fn move_tab(&mut self, delta: isize) -> bool {
        let moved = self.views.move_tab(self.views.active_index(), delta).is_some();
        if moved {
            self.persist_open_views();
        }
        moved
    }

    /// Close the tab at `idx` (the pinned overview refuses). Returns true if
    /// a tab was closed.
    pub fn close_tab(&mut self, idx: usize) -> bool {
        let closed = self.views.close(idx);
        if closed {
            self.dismiss_modals();
            self.subscriptions_dirty = true;
            self.sync_active_view();
            self.persist_open_views();
        }
        closed
    }

    pub fn close_active_tab(&mut self) -> bool {
        self.close_tab(self.views.active_index())
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{DaemonEvent, FleetHostRow, HostName, QueryId, ResultSet, Rows, ViewAddress};

    use crate::app::{test_support::stub_app, App};

    fn asks_for_the_hosts(app: &App) -> bool {
        app.query_cursors().iter().any(|cursor| cursor.query == QueryId::FleetHosts)
    }

    // Behaviour: a view asks for nothing it does not show. The fleet's hosts are the Overview's, so
    // project views, however many, leave them unasked, though the Overview stays open behind them.
    #[test]
    fn only_the_overview_asks_for_the_fleets_hosts() {
        let mut app = stub_app();
        app.open_view(ViewAddress::Overview);
        assert!(asks_for_the_hosts(&app));

        app.subscriptions_dirty = false;
        for name in ["a", "b", "c"] {
            app.open_view(ViewAddress::Project { namespace: "flotilla".into(), name: name.into() });
            assert!(!asks_for_the_hosts(&app));
        }
        assert!(app.subscriptions_dirty, "the daemon is told the hosts are not shown");

        for (tab, shown) in [(0, true), (1, false), (2, false), (0, true)] {
            app.subscriptions_dirty = false;
            let before = asks_for_the_hosts(&app);
            app.switch_tab(tab);
            assert_eq!((asks_for_the_hosts(&app), app.subscriptions_dirty), (shown, before != shown), "tab {tab}");
        }
    }

    // Behaviour: the Overview shows the hosts as the daemon sends them, and keeps those it has while
    // the daemon has yet to read them.
    #[test]
    fn the_overview_follows_the_fleets_hosts() {
        let mut app = stub_app();
        let mut sent = |rows: Vec<FleetHostRow>| {
            let set = ResultSet { seq: 1, rows: Rows::FleetHosts { rows }, state: Default::default() };
            app.handle_daemon_event(DaemonEvent::ResultSet(Box::new(set)));
            app.model.fleet_hosts.iter().map(|row| row.crew_count).collect::<Vec<_>>()
        };
        let host = |crews| {
            FleetHostRow::builder()
                .host(HostName::new("desk"))
                .is_local(true)
                .linked(true)
                .crew_count(crews)
                .convoy_count(crews)
                .staleness(flotilla_protocol::FleetHostStaleness::Current)
                .observation_agreement(flotilla_protocol::FleetObservationAgreement::Agree)
                .build()
        };
        assert_eq!(sent(vec![host(1)]), [1]);
        assert_eq!(sent(vec![]), [1]);
        assert_eq!(sent(vec![host(2)]), [2]);
    }
}
