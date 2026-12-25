//! Lifecycle reads that hold records this build cannot decode, beside those a fixture holds.
use std::sync::Arc;

use flotilla_protocol::LifecycleReading;
use flotilla_resources::{
    checkout_records::CheckoutRecords,
    clone_records::CloneRecords,
    convoy_records::ConvoyRecords,
    environment_records::EnvironmentRecords,
    feeder_records::FeederRecords,
    held_joins::HeldJoins,
    lifecycle_reads::{LifecycleReads, ProvisioningKind},
    terminal_records::TerminalRecords,
    unreadable::UnreadableRecord,
    vessel_records::VesselRecords,
};
use flotilla_schema::KindCode;

/// A record of kind `code` at `home` that does not read, with the text columns of it that do.
pub fn unreadable(code: KindCode, name: &str, home: &str, texts: &[(&str, &str)]) -> UnreadableRecord {
    UnreadableRecord {
        kind: code.to_string(),
        code,
        name: name.to_owned(),
        home: home.to_owned(),
        column: None,
        value: None,
        reason: "it is in a later build's form".to_owned(),
        created_at: None,
        texts: texts.iter().map(|(column, text)| ((*column).to_owned(), (*text).to_owned())).collect(),
        sets: Default::default(),
    }
}

/// `reads`, with `unreadable` held beside what it reads.
pub struct WithUnreadable {
    pub reads: Arc<dyn LifecycleReads>,
    pub unreadable: Vec<UnreadableRecord>,
}

impl LifecycleReads for WithUnreadable {
    fn home(&self) -> Result<&str, String> {
        self.reads.home()
    }

    fn try_reading(&self, kind: ProvisioningKind, name: &str, origin: Option<&str>) -> Result<Option<LifecycleReading>, String> {
        self.reads.try_reading(kind, name, origin)
    }

    fn unreadable(&self, kinds: &[KindCode]) -> Result<Vec<UnreadableRecord>, String> {
        Ok(self.unreadable.iter().filter(|record| kinds.contains(&record.code)).cloned().collect())
    }

    fn environments(&self) -> Result<&dyn EnvironmentRecords, String> {
        self.reads.environments()
    }

    fn clones(&self) -> Result<&dyn CloneRecords, String> {
        self.reads.clones()
    }

    fn checkouts(&self) -> Result<&dyn CheckoutRecords, String> {
        self.reads.checkouts()
    }

    fn terminals(&self, why: flotilla_resources::lifecycle_reads::TerminalsOnly) -> Result<&dyn TerminalRecords, String> {
        self.reads.terminals(why)
    }

    fn feeders(&self) -> Result<&dyn FeederRecords, String> {
        self.reads.feeders()
    }

    fn vessels(&self) -> Result<&dyn VesselRecords, String> {
        self.reads.vessels()
    }

    fn convoys(&self) -> Result<&dyn ConvoyRecords, String> {
        self.reads.convoys()
    }

    fn joins(&self) -> Result<&HeldJoins, String> {
        self.reads.joins()
    }

    fn deliveries(&self) -> Result<&flotilla_resources::launch_observations::DeliveryObservations, String> {
        self.reads.deliveries()
    }
}
