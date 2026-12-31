//! What each host holds against its vessel cap, read from every live convoy and vessel this home
//! sees: admission's capacity judgement, a convoy's capacity wait and the fulfilment listing's
//! free slots share it.
use std::collections::{BTreeMap, BTreeSet};

use flotilla_resources::{
    convoy_reads,
    convoy_records::PlacementListing,
    lifecycle_reads::{LifecycleReads, Told},
    vessel_reads, HostOccupancy,
};

/// What each of `hosts` holds against its cap, read from every live convoy
/// and vessel this home sees, and each convoy a vessel names, read once for
/// all of them. The owning daemon is
/// the only placer on its SSH hosts, so its records hold every convoy
/// admitted there.
pub fn host_occupancies(reads: &dyn LifecycleReads, hosts: &BTreeSet<String>) -> Result<BTreeMap<String, HostOccupancy>, String> {
    if hosts.is_empty() {
        return Ok(BTreeMap::new());
    }
    // Only live convoys hold admissions, and an ended convoy counts only through a vessel it still
    // has, so ended convoys are read by name: the reads grow with live work, not history.
    let live = convoy_reads::placements(reads, None)?;
    let vessels = vessel_reads::holding_launches(reads, &live)?;
    let PlacementListing { mut placements, mut unreadable } = live;
    let live = placements.iter().map(|convoy| convoy.name.clone()).collect::<BTreeSet<_>>();
    let ended = vessels.iter().map(|vessel| vessel.convoy.as_str()).filter(|name| !live.contains(*name)).collect::<BTreeSet<_>>();
    for name in ended {
        let named = convoy_reads::placements(reads, Some(name))?;
        placements.extend(named.placements);
        unreadable.extend(named.unreadable);
    }
    // The first launch of a name counts: this home's before another's.
    let here = reads.convoys()?.home();
    placements.sort_by_key(|convoy| convoy.home != here);
    Ok(hosts.iter().map(|host| (host.clone(), HostOccupancy::count(host, &placements, &unreadable, &vessels))).collect())
}

pub fn host_occupancy(reads: &dyn LifecycleReads, host: &str) -> Result<HostOccupancy, String> {
    Ok(host_occupancies(reads, &BTreeSet::from([host.to_string()]))?.remove(host).unwrap_or_default())
}

/// One host's occupancy, counted again only once a vessel or convoy may have changed.
#[derive(Default)]
pub struct HeldOccupancy {
    /// The writes of vessels and convoys, of whichever home.
    told: Option<Told>,
    /// What was counted, and the writes told before it was.
    counted: Option<(u64, HostOccupancy)>,
}

impl HeldOccupancy {
    /// What `host`, the same at every call, holds now.
    pub fn read(&mut self, reads: &dyn LifecycleReads, host: &str) -> Result<HostOccupancy, String> {
        if self.told.is_none() {
            self.told = writes(reads)?;
        }
        let told = self.told.as_ref().map(Told::get);
        if let Some((_, occupancy)) = self.counted.as_ref().filter(|(at, _)| Some(*at) == told) {
            return Ok(occupancy.clone());
        }
        let occupancy = host_occupancy(reads, host)?;
        self.counted = told.map(|told| (told, occupancy.clone()));
        Ok(occupancy)
    }
}

/// The count of the writes that may change an occupancy; none where the records cannot tell.
fn writes(reads: &dyn LifecycleReads) -> Result<Option<Told>, String> {
    let told = [reads.vessels()?.cursor(), reads.convoys()?.cursor()].map(|cursor| cursor?.told());
    Ok(told.into_iter().collect::<Option<Vec<_>>>().map(Told::together))
}
