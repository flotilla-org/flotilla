//! The fleets this machine can use: the front doors its Tender holds Bindings
//! for, grouped by fleet. A fleet's name is not unique, so two doors are of
//! one fleet only when one of their homes says so.

use std::collections::{BTreeMap, BTreeSet};

use tender_types::{
    BindingState, Fingerprint, PublicationId,
    api::{BindingEntry, Diagnostics},
};

/// What a front door's publication name starts with.
pub const FRONT_DOOR_PUBLICATION_NAME: &str = "flotilla/http";

/// The name of the front door publication of `home`, the node id of the daemon it serves, in
/// `fleet`: `flotilla/http/<fleet>/<home>`. Tender carries it to every Binding, so another
/// machine finds a home's door, and its fleet, from its Bindings alone.
pub fn front_door_publication_name(fleet: &str, home: &str) -> String {
    format!("{FRONT_DOOR_PUBLICATION_NAME}/{fleet}/{home}")
}

/// The fleet and the home of the front door publication named `name`, if it is one.
/// `flotilla/http` alone, and with only a home, are not.
pub fn front_door(name: &str) -> Option<(&str, &str)> {
    let (fleet, home) = name.strip_prefix(FRONT_DOOR_PUBLICATION_NAME)?.strip_prefix('/')?.split_once('/')?;
    (!fleet.is_empty() && !home.is_empty()).then_some((fleet, home))
}

/// The home the front door publication named `name` serves, if it is a door of `fleet`.
pub fn front_door_home<'a>(fleet: &str, name: &'a str) -> Option<&'a str> {
    front_door(name).filter(|(door_fleet, _)| *door_fleet == fleet).map(|(_, home)| home)
}

/// One home's front door, as this machine's Tender holds it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Door {
    pub publication: PublicationId,
    /// The home's Tender instance.
    pub instance: Fingerprint,
    /// What this machine's Tender calls that instance; its fingerprint when it has no name.
    pub machine: String,
    /// The home is this machine's own.
    pub own: bool,
    /// Its Binding can be used now.
    pub reachable: bool,
}

/// A fleet with at least one door open to this machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fleet {
    /// What the fleet calls itself.
    pub name: String,
    /// What tells it apart here: its name, or `<name>@<machine>` when another fleet has that name.
    pub label: String,
    /// This machine's own first, then the reachable ones.
    pub doors: Vec<Door>,
}

impl Fleet {
    /// The door to use: a reachable one, this machine's own first.
    pub fn door(&self) -> Option<&Door> {
        self.doors.iter().find(|door| door.reachable)
    }

    /// Whether `asked` names this fleet: its name, or its name `@` any of its homes' machines or
    /// fingerprints.
    pub fn is_named(&self, asked: &str) -> bool {
        self.name == asked
            || asked
                .strip_prefix(&self.name)
                .and_then(|rest| rest.strip_prefix('@'))
                .is_some_and(|machine| self.doors.iter().any(|door| door.machine == machine || door.instance.0 == machine))
    }
}

/// Every front door open to this machine, with its fleet's name. A door closed to it is not one.
pub fn doors(tender: &Diagnostics, bindings: &[BindingEntry]) -> Vec<(String, Door)> {
    let door = |entry: &BindingEntry| {
        let (fleet, _) = front_door(&entry.publication.name)?;
        let instance = entry.publication.scope.owner()?;
        if entry.state == BindingState::Revoked {
            return None;
        }
        let peer = tender.peers.iter().find(|peer| peer.fingerprint == instance && !peer.name.is_empty());
        let own = instance == tender.instance.fingerprint;
        let machine = match peer {
            Some(peer) => peer.name.clone(),
            None if own => "here".to_owned(),
            None => instance.0.clone(),
        };
        let reachable = matches!(entry.state, BindingState::Available { .. });
        Some((fleet.to_owned(), Door { publication: entry.publication.clone(), instance, machine, own, reachable }))
    };
    bindings.iter().filter_map(door).collect()
}

/// The doors whose homes have to be asked which homes their fleet lists: the reachable ones whose
/// name another door shares. None when names alone tell the fleets apart.
pub fn to_ask(doors: &[(String, Door)]) -> Vec<&Door> {
    let shared = |fleet: &String, door: &Door| doors.iter().any(|(name, other)| name == fleet && other.instance != door.instance);
    doors.iter().filter(|(fleet, door)| door.reachable && shared(fleet, door)).map(|(_, door)| door).collect()
}

/// `doors` grouped into fleets, sorted by label. `homes` is what the asked homes answered: the
/// instances each one's fleet lists. Doors of one name are one fleet when a home lists the other,
/// or both are one instance's; with no answer they stay apart.
pub fn fleets(doors: Vec<(String, Door)>, homes: &BTreeMap<Fingerprint, BTreeSet<Fingerprint>>) -> Vec<Fleet> {
    let lists = |a: &Door, b: &Door| homes.get(&a.instance).is_some_and(|listed| listed.contains(&b.instance));
    let together = |a: &Door, b: &Door| a.instance == b.instance || lists(a, b) || lists(b, a);
    let mut fleets: Vec<Fleet> = Vec::new();
    for (name, door) in doors {
        // A door may join groups that nothing joined before it.
        let (joined, mut rest): (Vec<_>, Vec<_>) =
            fleets.into_iter().partition(|fleet| fleet.name == name && fleet.doors.iter().any(|other| together(other, &door)));
        let mut doors: Vec<_> = joined.into_iter().flat_map(|fleet| fleet.doors).collect();
        doors.push(door);
        rest.push(Fleet { label: name.clone(), name, doors });
        fleets = rest;
    }
    for fleet in &mut fleets {
        fleet.doors.sort_by_key(|door| (!door.own, !door.reachable, door.machine.clone(), door.publication.to_string()));
    }
    let named = |test: &dyn Fn(&Fleet) -> bool| fleets.iter().filter(|fleet| test(fleet)).count();
    let labels: Vec<_> = fleets
        .iter()
        .map(|fleet| {
            let first = &fleet.doors[0];
            let by_machine = format!("{}@{}", fleet.name, first.machine);
            if named(&|other| other.name == fleet.name) == 1 {
                fleet.name.clone()
            } else if named(&|other| other.is_named(&by_machine)) == 1 {
                by_machine
            } else {
                format!("{}@{}", fleet.name, first.instance.0)
            }
        })
        .collect();
    for (fleet, label) in fleets.iter_mut().zip(labels) {
        fleet.label = label;
    }
    fleets.sort_by(|a, b| a.label.cmp(&b.label));
    fleets
}

/// Why no fleet was chosen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Unchosen {
    /// There are none.
    NoFleet,
    /// There are several and none was asked for.
    Several,
    /// None has the name asked for.
    Unknown,
    /// More than one has the name asked for: their labels.
    Ambiguous(Vec<String>),
}

/// The fleet `asked` names, or the only one there is when nothing is asked. Never a guess.
pub fn choose<'a>(fleets: &'a [Fleet], asked: Option<&str>) -> Result<&'a Fleet, Unchosen> {
    let Some(asked) = asked else {
        return match fleets {
            [] => Err(Unchosen::NoFleet),
            [only] => Ok(only),
            _ => Err(Unchosen::Several),
        };
    };
    match fleets.iter().filter(|fleet| fleet.is_named(asked)).collect::<Vec<_>>()[..] {
        [] => Err(Unchosen::Unknown),
        [only] => Ok(only),
        ref several => Err(Unchosen::Ambiguous(several.iter().map(|fleet| fleet.label.clone()).collect())),
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use tender_types::Scope;

    use super::*;

    fn door(instance: usize, machine: &str, reachable: bool) -> Door {
        let instance = Fingerprint(format!("f{instance}"));
        let publication = PublicationId { scope: Scope::instance(&instance), name: front_door_publication_name("lab", &instance.0) };
        Door { publication, own: instance.0 == "f0", instance, machine: machine.to_owned(), reachable }
    }

    // Two fleets of one name are told apart, never merged, and one fleet's homes are never shown as
    // two. Up to six homes over two real fleets of the same name, some unreachable and so unasked,
    // on machines whose names may collide, in any order.
    #[hegel::test]
    fn doors_are_one_fleet_only_as_their_homes_say(tc: TestCase) {
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(6));
        let real: Vec<bool> = (0..count).map(|_| tc.draw(gs::booleans())).collect();
        let mut doors: Vec<_> = (0..count)
            .map(|i| {
                let machine = tc.draw(gs::sampled_from(vec!["kiwi", "feta"]));
                ("lab".to_owned(), door(i, machine, tc.draw(gs::booleans())))
            })
            .collect();
        doors.rotate_left(tc.draw(gs::integers::<usize>().min_value(0).max_value(count - 1)));
        let index = |door: &Door| door.instance.0[1..].parse::<usize>().expect("index");
        let homes: BTreeMap<_, BTreeSet<_>> = to_ask(&doors)
            .into_iter()
            .map(|asked| {
                let same = (0..count).filter(|i| real[*i] == real[index(asked)]);
                (asked.instance.clone(), same.map(|i| Fingerprint(format!("f{i}"))).collect())
            })
            .collect();
        let found = fleets(doors.clone(), &homes);

        assert_eq!(found.iter().map(|fleet| fleet.doors.len()).sum::<usize>(), count, "every door is in one fleet");
        for fleet in &found {
            assert!(fleet.doors.iter().all(|door| real[index(door)] == real[index(&fleet.doors[0])]), "merged: {fleet:?}");
            assert_eq!(choose(&found, Some(&fleet.label)), Ok(fleet), "its label names it alone");
            let own = fleet.doors.iter().find(|door| door.own && door.reachable);
            assert!(own.is_none() || fleet.door() == own, "this machine's own home first");
            assert_eq!(fleet.door().is_some(), fleet.doors.iter().any(|door| door.reachable));
        }
        for side in [true, false] {
            let of_side = |fleet: &&Fleet| real[index(&fleet.doors[0])] == side;
            let asked = doors.iter().any(|(_, door)| door.reachable && real[index(door)] == side);
            assert!(!asked || found.iter().filter(of_side).count() == 1, "a home that answered brings its whole fleet together");
        }
        match &found[..] {
            [only] => assert_eq!(choose(&found, None), Ok(only)),
            several => {
                assert_eq!(choose(several, None), Err(Unchosen::Several));
                assert!(matches!(choose(several, Some("lab")), Err(Unchosen::Ambiguous(labels)) if labels.len() == several.len()));
            }
        }
        assert_eq!(choose(&found, Some("other")), Err(Unchosen::Unknown));
        assert_eq!(choose(&[], None), Err(Unchosen::NoFleet));
    }

    // Behaviour (#4980): a front door's name gives back the fleet and the home it was made from, and
    // names a home only to its own fleet. The names of before the fleet, bare or with a home alone,
    // are no door.
    #[hegel::test]
    fn a_door_names_its_fleet_and_home_and_serves_only_its_fleet(tc: hegel::TestCase) {
        let fleet: String = tc.draw(gs::text().min_size(1).max_size(8));
        let other: String = tc.draw(gs::text().min_size(1).max_size(8));
        let home: String = tc.draw(gs::text().min_size(1).max_size(12));
        tc.assume(!fleet.contains('/') && !other.contains('/'));
        let name = front_door_publication_name(&fleet, &home);
        assert_eq!(front_door(&name), Some((fleet.as_str(), home.as_str())));
        assert_eq!(front_door_home(&fleet, &name), Some(home.as_str()));
        if other != fleet {
            assert_eq!(front_door_home(&other, &name), None);
        }
        if !home.contains('/') {
            assert_eq!(front_door(&format!("{FRONT_DOOR_PUBLICATION_NAME}/{home}")), None);
        }
        assert_eq!(front_door(FRONT_DOOR_PUBLICATION_NAME), None);
    }
}
