//! The vessels a capped host holds, as the free-slot figure placement prefers by (#3793).
//!
//! Admission ranks candidates by it and the host publishes it as `free_vessel_slots`; neither
//! gates anything. The cap itself is decided by the host's home as each lease is placed. A vessel
//! counts from its convoy's admission until its launch is released, which its teardown writes last: a
//! crash mid-teardown keeps it counted. One that was lost or failed counts while its convoy is live,
//! since its work's next launch takes the slot; once the convoy is over it holds none.

use crate::convoy_reads::ConvoyRead;
use std::collections::{BTreeMap, BTreeSet};

use flotilla_protocol::PlacementDecision;

use crate::{convoy_records::UnreadableLaunch, vessel_placement_decision, vessel_records::VesselRecord};

/// The vessels one host holds, counted from the convoys and vessels that name it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostOccupancy {
    /// Vessel records placed on the host, including any still tearing down.
    pub placed: u32,
    /// Vessels live convoys place on the host that do not exist yet.
    pub admitted: u32,
}

impl HostOccupancy {
    /// Count what `host` (a canonical Host name) holds. The first record of
    /// each name counts, so callers list each record's home copy first.
    pub fn count<'a>(
        host: &str,
        convoys: impl IntoIterator<Item = &'a ConvoyRead>,
        unreadable: impl IntoIterator<Item = &'a UnreadableLaunch>,
        vessels: impl IntoIterator<Item = &'a VesselRecord>,
    ) -> Self {
        let mut convoys_by_name = BTreeMap::new();
        for convoy in convoys {
            convoys_by_name.entry(convoy.name()).or_insert(convoy);
        }
        let unread: BTreeSet<&str> = unreadable.into_iter().map(|launch| launch.name.as_str()).collect();
        let mut seen = BTreeSet::new();
        let vessels = vessels.into_iter().filter(|vessel| seen.insert(vessel.name.as_str())).collect::<Vec<_>>();
        let mut created = BTreeMap::<&str, BTreeSet<&str>>::new();
        let mut placed = 0;
        for vessel in &vessels {
            created.entry(vessel.convoy.as_str()).or_default().insert(vessel.work());
            // The vessel reconciler's own lookup: the vessel's pin, else the
            // convoy's decision. One whose convoy record is gone has none; one
            // whose convoy does not read is on the host that holds it.
            let on_host = match convoys_by_name.get(vessel.convoy.as_str()) {
                Some(convoy) => vessel_placement_decision(convoy, vessel.work()).is_some_and(|decision| targets(decision, host)),
                None => unread.contains(vessel.convoy.as_str()) && vessel.host == host,
            };
            if on_host {
                placed += 1;
            }
        }
        let mut admitted = 0;
        for (name, convoy) in &convoys_by_name {
            if convoy.is_over() {
                continue;
            }
            let created = created.get(name).cloned().unwrap_or_default();
            admitted += convoy
                .workflow()
                .vessels
                .iter()
                .filter(|vessel| !created.contains(vessel.name.as_str()))
                .filter(|vessel| vessel_placement_decision(convoy, &vessel.name).is_some_and(|decision| targets(decision, host)))
                .count() as u32;
        }
        Self { placed, admitted }
    }

    /// Vessels counted against the cap.
    pub fn live(&self) -> u32 {
        self.placed + self.admitted
    }

    pub fn free_slots(&self, cap: u32) -> u32 {
        cap.saturating_sub(self.live())
    }
}

fn targets(decision: &PlacementDecision, host: &str) -> bool {
    decision.target_host.reference.as_str() == host
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{convoy_reads, convoy_reads::sample_workflow, ConvoyPhase, VesselRequirement};
    use chrono::{TimeZone, Utc};
    use flotilla_protocol::{CanonicalHostId, LifecycleReading, PlacementTargetHost};
    use hegel::generators as gs;

    fn decision(host: &str) -> PlacementDecision {
        PlacementDecision {
            provider_instance: None,
            provider_storage_host: None,
            provider_capture: None,
            kind: format!("host-direct-{host}"),
            target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(host), display_name: host.into() },
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            refused_candidates: Vec::new(),
            viable_not_selected: Vec::new(),
            allocation: None,
            provider_workspace_root: None,
        }
    }

    const HOSTS: [&str; 2] = ["b1", "b2"];

    /// One convoy in the model: its host, its vessels (absent, or created and
    /// whether tearing down), and whether the convoy has finished.
    #[derive(Clone)]
    struct Modelled {
        host: usize,
        vessels: Vec<Option<bool>>,
        terminal: bool,
    }

    fn records(model: &[Modelled]) -> (Vec<ConvoyRead>, Vec<VesselRecord>) {
        let mut convoys = Vec::new();
        let mut vessels = Vec::new();
        for (index, convoy) in model.iter().enumerate() {
            let name = format!("convoy-{index}#1");
            let mut workflow = sample_workflow(&[]);
            workflow.vessels = (0..convoy.vessels.len())
                .map(|vessel| VesselRequirement::builder().name(format!("v{vessel}")).crew(Vec::new()).build())
                .collect();
            let mut read = convoy_reads::sample(&name, workflow);
            read.launch.admission_mut().expect("started").placement_decision = Some(decision(HOSTS[convoy.host]));
            read.phase = if convoy.terminal { ConvoyPhase::Landed } else { ConvoyPhase::Active };
            convoys.push(read);
            for (vessel, state) in convoy.vessels.iter().enumerate() {
                let Some(tearing_down) = state else { continue };
                let since = Utc.timestamp_opt(1_700_000_000 + index as i64, 0).unwrap();
                // One tearing down is held until its release is written, whatever it reads as.
                let reading = match tearing_down {
                    true => LifecycleReading::Lost { reason: None },
                    false => LifecycleReading::InProgress,
                };
                vessels.push(VesselRecord {
                    name: format!("convoy-{index}-v{vessel}#1"),
                    home: HOSTS[convoy.host].into(),
                    convoy: name.clone(),
                    convoy_home: HOSTS[convoy.host].into(),
                    launch_of: format!("convoy-{index}-v{vessel}"),
                    host: HOSTS[convoy.host].into(),
                    requested_at: since,
                    since,
                    reading,
                    realisation: None,
                    units: Default::default(),
                });
            }
        }
        (convoys, vessels)
    }

    // Behaviour (#5339): a convoy that does not read says neither where it was placed nor whether it
    // is over, so each vessel it has counts on the host the vessel is on, and it admits none.
    #[test]
    fn an_unreadable_convoys_vessels_count_where_they_are() {
        let model = [Modelled { host: 0, vessels: vec![Some(false), None], terminal: false }];
        let (convoys, vessels) = records(&model);
        let unread: Vec<_> = convoys.iter().map(|convoy| convoy.launch.unread("a later build's form".into())).collect();
        let live = HOSTS.map(|host| HostOccupancy::count(host, [], &unread, &vessels).live());
        assert_eq!(live, [1, 0]);
    }

    // #3793: convoys of one or two vessels are admitted, provisioned a vessel
    // at a time, and torn down in any interleaving. After every step, for
    // every host, free slots are the cap minus every vessel live convoys place
    // there, created or not, and every vessel still tearing down. Caps span 0
    // (always full) through 3. Admission refuses a convoy with more vessels
    // than the cap, as placement does.
    #[hegel::test]
    fn free_slots_track_admission_to_teardown(tc: hegel::TestCase) {
        let caps = [tc.draw(gs::integers::<u32>().min_value(0).max_value(3)), tc.draw(gs::integers::<u32>().min_value(0).max_value(3))];
        let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(20));
        let mut model = Vec::<Modelled>::new();
        for _ in 0..steps {
            let op = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
            let pick = tc.draw(gs::integers::<usize>().min_value(0).max_value(7));
            match op {
                0 => {
                    let host = pick % HOSTS.len();
                    let size = 1 + pick % 2;
                    if size as u32 <= caps[host] {
                        model.push(Modelled { host, vessels: vec![None; size], terminal: false });
                    }
                }
                1 if !model.is_empty() => {
                    let index = pick % model.len();
                    if !model[index].terminal {
                        if let Some(next) = model[index].vessels.iter_mut().find(|vessel| vessel.is_none()) {
                            *next = Some(false);
                        }
                    }
                }
                2 if !model.is_empty() => {
                    let index = pick % model.len();
                    model[index].terminal = true;
                    for vessel in model[index].vessels.iter_mut().flatten() {
                        *vessel = true;
                    }
                }
                3 if !model.is_empty() => {
                    let index = pick % model.len();
                    if let Some(vessel) = model[index].vessels.iter_mut().find(|vessel| **vessel == Some(true)) {
                        *vessel = None;
                    }
                }
                _ => {}
            }
            let (convoys, vessels) = records(&model);
            for (host_index, host) in HOSTS.iter().enumerate() {
                let cap = caps[host_index];
                let occupancy = HostOccupancy::count(host, &convoys, [], &vessels);
                let on_host = model.iter().enumerate().filter(|(_, convoy)| convoy.host == host_index).collect::<Vec<_>>();
                let existing = on_host.iter().map(|(_, convoy)| convoy.vessels.iter().flatten().count() as u32).sum::<u32>();
                let outstanding = |convoy: &Modelled| {
                    if convoy.terminal {
                        0
                    } else {
                        convoy.vessels.iter().filter(|vessel| vessel.is_none()).count() as u32
                    }
                };
                let pending = on_host.iter().map(|(_, convoy)| outstanding(convoy)).sum::<u32>();
                assert_eq!(occupancy.free_slots(cap), cap.saturating_sub(existing + pending), "{host}");
            }
        }
    }
}
