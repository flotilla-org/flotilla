//! The fleets this machine can use: the front doors its Tender holds Bindings
//! for, grouped by fleet. A fleet's name is not unique, so a door joins a fleet
//! only on the word of a home already known to be in it:
//!
//! - Where this machine runs a flotillad, its own word alone says which doors of
//!   its fleet's name are of its fleet. While it holds no designation it is
//!   joining, and follows every door of the name. While it does not answer, none
//!   is known to be.
//! - Doors that no home here speaks for, all of them on a machine with no
//!   flotillad, are one fleet when each home lists the other.
//!
//! Doors that don't join stay apart, and [`choose`] says when that is because a
//! home has not said.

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
    /// Another fleet here may be this one: they share a name, and a home that would say has not.
    pub unsettled: bool,
}

/// What a home said when asked which homes its fleet lists. A home not asked has no answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Answer {
    /// The Tender instances its designation lists.
    Lists(BTreeSet<Fingerprint>),
    /// It holds no designation that lists any.
    NoDesignation,
    /// It could not be asked, or its answer not read.
    Silent,
}

/// What each home asked said, by its door.
pub type Answers = BTreeMap<PublicationId, Answer>;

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

/// What decides which doors are of one fleet.
struct Rule<'a> {
    doors: &'a [(String, Door)],
    answers: &'a Answers,
}

impl Rule<'_> {
    /// Whether the home of `instance` in a fleet called `name` says that `other` is of it. `None`
    /// when it has not said.
    fn lists(&self, name: &str, instance: &Fingerprint, other: &Fingerprint) -> Option<bool> {
        let of_home = self.doors.iter().filter(|(fleet, door)| fleet == name && door.instance == *instance);
        let said: Vec<_> = of_home.filter_map(|(_, door)| Some((door, self.answers.get(&door.publication)?))).collect();
        let listed: Vec<_> =
            said.iter().filter_map(|(_, answer)| if let Answer::Lists(homes) = answer { Some(homes) } else { None }).collect();
        if !listed.is_empty() {
            return Some(listed.iter().any(|homes| homes.contains(other)));
        }
        // This machine's own flotillad follows every door of its fleet's name until it holds the
        // designation. Which doors another such home follows is not known here.
        said.iter().find(|(_, answer)| **answer == Answer::NoDesignation).map(|(door, _)| door.own)
    }

    /// Whether `a` and `b`, doors of fleets called `name`, are of one fleet. `None` when it can't be
    /// told: a home that would say has not.
    fn together(&self, name: &str, a: &Door, b: &Door) -> Option<bool> {
        if a.instance == b.instance {
            return Some(true);
        }
        if let Some((_, own)) = self.doors.iter().find(|(fleet, door)| fleet == name && door.own) {
            let with_own = |door: &Door| if door.own { Some(true) } else { self.lists(name, &own.instance, &door.instance) };
            match (with_own(a), with_own(b)) {
                (Some(false), Some(false)) => {}
                (Some(a), Some(b)) => return Some(a && b),
                _ if a.own || b.own => return None,
                _ => {}
            }
        }
        match (self.lists(name, &a.instance, &b.instance), self.lists(name, &b.instance, &a.instance)) {
            (Some(true), Some(true)) => Some(true),
            (Some(false), _) | (_, Some(false)) => Some(false),
            _ => None,
        }
    }
}

/// The doors whose homes are to be asked next which homes their fleet lists, given the `answers` so
/// far. None when names, or those answers, are enough. Every door it gives needs an answer, if only
/// [`Answer::Silent`], before it is asked again.
pub fn to_ask<'a>(doors: &'a [(String, Door)], answers: &Answers) -> Vec<&'a Door> {
    let rule = Rule { doors, answers };
    // Another home's word counts only with a third's, never against this machine's own.
    let untold = |name: &String, door: &Door| {
        doors.iter().any(|(fleet, other)| fleet == name && (door.own || !other.own) && rule.together(name, door, other).is_none())
    };
    let open = |(name, door): &&(String, Door)| door.reachable && !answers.contains_key(&door.publication) && untold(name, door);
    let ask: Vec<_> = doors.iter().filter(open).map(|(_, door)| door).collect();
    // This machine's own flotillad first: its word may leave nothing to ask the others.
    let own: Vec<_> = ask.iter().copied().filter(|door| door.own).collect();
    if own.is_empty() { ask } else { own }
}

/// `doors` grouped into fleets, sorted by label, by what the homes [`to_ask`] gave answered.
pub fn fleets(doors: Vec<(String, Door)>, answers: &Answers) -> Vec<Fleet> {
    let rule = Rule { doors: &doors, answers };
    let mut fleets: Vec<Fleet> = Vec::new();
    for (name, door) in doors.iter().cloned() {
        // A door may join groups that nothing joined before it.
        let (joined, mut rest): (Vec<_>, Vec<_>) = fleets
            .into_iter()
            .partition(|fleet| fleet.name == name && fleet.doors.iter().any(|other| rule.together(&name, other, &door) == Some(true)));
        let mut doors: Vec<_> = joined.into_iter().flat_map(|fleet| fleet.doors).collect();
        doors.push(door);
        rest.push(Fleet { label: name.clone(), name, doors, unsettled: false });
        fleets = rest;
    }
    let unsettled: Vec<_> = fleets
        .iter()
        .map(|fleet| {
            let others = fleets.iter().filter(|other| other.name == fleet.name && !std::ptr::eq(*other, fleet));
            others.flat_map(|other| &other.doors).any(|b| fleet.doors.iter().any(|a| rule.together(&fleet.name, a, b).is_none()))
        })
        .collect();
    for (fleet, unsettled) in fleets.iter_mut().zip(unsettled) {
        fleet.unsettled = unsettled;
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
    /// These share a name, and whether they are one fleet can't be told: their labels. A home that
    /// would say has not.
    CantTell(Vec<String>),
}

/// The fleet `asked` names, or the only one there is when nothing is asked. Never a guess.
pub fn choose<'a>(fleets: &'a [Fleet], asked: Option<&str>) -> Result<&'a Fleet, Unchosen> {
    let found: Vec<_> = fleets.iter().filter(|fleet| asked.is_none_or(|asked| fleet.is_named(asked))).collect();
    let labels = || found.iter().map(|fleet| fleet.label.clone()).collect();
    match (&found[..], asked) {
        ([only], _) => Ok(only),
        ([], None) => Err(Unchosen::NoFleet),
        ([], Some(_)) => Err(Unchosen::Unknown),
        ([first, rest @ ..], _) if first.unsettled && rest.iter().all(|fleet| fleet.name == first.name && fleet.unsettled) => {
            Err(Unchosen::CantTell(labels()))
        }
        (_, None) => Err(Unchosen::Several),
        (_, Some(_)) => Err(Unchosen::Ambiguous(labels())),
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use tender_types::Scope;

    use super::*;

    fn print(instance: usize) -> Fingerprint {
        Fingerprint(format!("f{instance}"))
    }

    /// The door of home `instance`, this machine's own when it is home 0.
    fn door(fleet: &str, instance: usize, machine: &str, reachable: bool) -> (String, Door) {
        let instance = print(instance);
        let publication = PublicationId { scope: Scope::instance(&instance), name: front_door_publication_name(fleet, &instance.0) };
        (fleet.to_owned(), Door { publication, own: instance.0 == "f0", instance, machine: machine.to_owned(), reachable })
    }

    fn index(door: &Door) -> usize {
        door.instance.0[1..].parse().expect("index")
    }

    fn lists<const N: usize>(homes: [usize; N]) -> Answer {
        Answer::Lists(homes.map(print).into())
    }

    /// The fleets a client finds, asking as [`to_ask`] says until it asks no more.
    fn found(doors: &[(String, Door)], said: impl Fn(&Door) -> Answer) -> Vec<Fleet> {
        let mut answers = Answers::new();
        loop {
            let asked: Vec<_> = to_ask(doors, &answers).into_iter().map(|door| (door.publication.clone(), said(door))).collect();
            if asked.is_empty() {
                return fleets(doors.to_vec(), &answers);
            }
            for (door, answer) in asked {
                assert!(answers.insert(door, answer).is_none(), "asked twice");
            }
        }
    }

    /// Each fleet's label and homes.
    fn homes(fleets: &[Fleet]) -> Vec<(&str, Vec<usize>)> {
        fleets.iter().map(|fleet| (fleet.label.as_str(), fleet.doors.iter().map(index).collect())).collect()
    }

    const OWN: usize = 0;
    const KIWI: usize = 1;
    const FETA: usize = 2;

    // Behaviour (#5893): this machine's own flotillad says which doors are of its fleet. A home it
    // lists is in, whatever that home says; one that only lists it, or is only listed by a home in
    // the fleet, is not.
    #[test]
    fn our_own_daemon_says_which_doors_are_of_its_fleet() {
        let doors = [door("lab", OWN, "here", true), door("lab", KIWI, "kiwi", true), door("lab", FETA, "feta", true)];
        let said = |door: &Door| match index(door) {
            OWN => lists([OWN, KIWI]),
            KIWI => lists([KIWI, FETA]),
            _ => lists([OWN, KIWI, FETA]),
        };
        let fleets = found(&doors, said);
        assert_eq!(homes(&fleets), [("lab@feta", vec![FETA]), ("lab@here", vec![OWN, KIWI])]);
        assert_eq!(choose(&fleets, None), Err(Unchosen::Several), "it has said, so they are two");
    }

    // Behaviour (#5893): with no flotillad here, two doors are of one fleet only when each home lists
    // the other. One home's word is not enough, and a home that has not said leaves it untold.
    #[test]
    fn with_no_daemon_here_two_homes_are_one_fleet_when_each_lists_the_other() {
        let doors = [door("lab", KIWI, "kiwi", true), door("lab", FETA, "feta", true)];
        let feta_says = |feta: Answer| found(&doors, |door| if index(door) == KIWI { lists([KIWI, FETA]) } else { feta.clone() });
        let both = feta_says(lists([KIWI, FETA]));
        assert_eq!(homes(&both), [("lab", vec![FETA, KIWI])]);
        assert_eq!(choose(&both, None), Ok(&both[0]));

        let apart = [("lab@feta", vec![FETA]), ("lab@kiwi", vec![KIWI])];
        let labels = || vec!["lab@feta".to_owned(), "lab@kiwi".to_owned()];
        for feta in [lists([FETA]), Answer::NoDesignation] {
            let fleets = feta_says(feta);
            assert_eq!(homes(&fleets), apart);
            assert_eq!(choose(&fleets, None), Err(Unchosen::Several));
            assert_eq!(choose(&fleets, Some("lab")), Err(Unchosen::Ambiguous(labels())));
        }
        let silent = feta_says(Answer::Silent);
        assert_eq!(homes(&silent), apart);
        assert_eq!(choose(&silent, None), Err(Unchosen::CantTell(labels())));
    }

    // Behaviour (#5893): while this machine's own flotillad is down, or up and not saying, which
    // doors it listed can't be told, though every other home says it is of their fleet: no command
    // goes to them until a person names one.
    #[test]
    fn with_our_own_daemon_down_no_other_door_is_taken_for_its_fleets() {
        for up in [false, true] {
            let doors = [door("lab", OWN, "here", up), door("lab", KIWI, "kiwi", true), door("lab", FETA, "feta", true)];
            let fleets = found(&doors, |door| if door.own { Answer::Silent } else { lists([OWN, KIWI, FETA]) });
            assert_eq!(homes(&fleets), [("lab@feta", vec![FETA, KIWI]), ("lab@here", vec![OWN])]);
            for asked in [None, Some("lab")] {
                assert!(matches!(choose(&fleets, asked), Err(Unchosen::CantTell(labels)) if labels == ["lab@feta", "lab@here"]));
            }
            assert_eq!(choose(&fleets, Some("lab@kiwi")).map(|fleet| fleet.door().map(index)), Ok(Some(FETA)));
        }
    }

    // Behaviour (#5893): a flotillad still joining its fleet holds no designation, and is of one fleet
    // with every door of its fleet's name, reachable or not. A door of another name is another fleet's.
    #[test]
    fn a_machine_joining_its_fleet_follows_every_door_of_its_name() {
        let doors = [
            door("lab", KIWI, "kiwi", true),
            door("lab", OWN, "here", true),
            door("lab", FETA, "feta", false),
            door("prod", 3, "udder", true),
        ];
        let fleets = found(&doors, |door| if door.own { Answer::NoDesignation } else { panic!("{door:?} has nothing to add") });
        assert_eq!(homes(&fleets), [("lab", vec![OWN, KIWI, FETA]), ("prod", vec![3])]);
        assert_eq!(choose(&fleets, Some("lab")).map(|fleet| fleet.door().map(index)), Ok(Some(OWN)));
    }

    // Behaviour (#5893): one machine of two fleets has each through its own home of it, so both are
    // whole with a home of each away, and `--fleet` chooses.
    #[test]
    fn a_machine_with_a_home_in_each_of_two_fleets_has_both() {
        let doors = [
            door("lab", OWN, "kiwi", true),
            door("lab", FETA, "feta", false),
            door("changedirection", OWN, "kiwi", true),
            door("changedirection", 3, "studio", false),
        ];
        let said = |door: &Door| if door.publication.name.contains("/lab/") { lists([OWN, FETA]) } else { lists([OWN, 3]) };
        let fleets = found(&doors, said);
        assert_eq!(homes(&fleets), [("changedirection", vec![OWN, 3]), ("lab", vec![OWN, FETA])]);
        assert_eq!(choose(&fleets, None), Err(Unchosen::Several));
        for name in ["lab", "changedirection"] {
            assert_eq!(choose(&fleets, Some(name)).map(|fleet| fleet.name.as_str()), Ok(name));
        }
    }

    // Whatever up to six homes of one name say of each other, some unreachable or silent, on machines
    // whose names may collide and in any order: this machine's own fleet is what its flotillad says,
    // the others are joined just where each lists the other, and each label names its fleet alone.
    #[hegel::test]
    fn doors_are_joined_only_on_the_word_of_a_home_in_the_fleet(tc: TestCase) {
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(6));
        // With no home 0, no flotillad runs here.
        let first = usize::from(tc.draw(gs::booleans()));
        let mut doors: Vec<_> = (first..first + count)
            .map(|i| door("lab", i, tc.draw(gs::sampled_from(vec!["kiwi", "feta"])), tc.draw(gs::booleans())))
            .collect();
        doors.rotate_left(tc.draw(gs::integers::<usize>().min_value(0).max_value(count - 1)));
        let answers: BTreeMap<usize, Answer> = (first..first + count)
            .map(|i| {
                let answer = match tc.draw(gs::integers::<usize>().min_value(0).max_value(4)) {
                    0 => Answer::Silent,
                    1 => Answer::NoDesignation,
                    _ => Answer::Lists((first..first + count).filter(|_| tc.draw(gs::booleans())).map(print).collect()),
                };
                (i, answer)
            })
            .collect();
        let found = found(&doors, |door| answers[&index(door)].clone());

        assert_eq!(found.iter().map(|fleet| fleet.doors.len()).sum::<usize>(), count, "every door is in one fleet");
        let reachable = |i: usize| doors.iter().any(|(_, door)| index(door) == i && door.reachable);
        let says = |i: usize, other: usize| reachable(i) && matches!(&answers[&i], Answer::Lists(homes) if homes.contains(&print(other)));
        let own_says = |i: usize| i == OWN || says(OWN, i) || (reachable(OWN) && answers[&OWN] == Answer::NoDesignation);
        let own = found.iter().find(|fleet| fleet.doors.iter().any(|door| door.own));
        assert_eq!(own.is_some(), first == OWN);
        if let Some(own) = own {
            for (_, door) in &doors {
                assert_eq!(own.doors.contains(door), own_says(index(door)), "{door:?} in {own:?}");
            }
            assert!(!reachable(OWN) || own.door().is_some_and(|door| door.own), "this machine's own home first");
        }
        let others: Vec<_> = found.iter().filter(|fleet| Some(*fleet) != own).collect();
        for fleet in &others {
            // From any one of its doors, homes that list each other lead to all the rest.
            let mut led = BTreeSet::from([index(&fleet.doors[0])]);
            while let Some(next) =
                fleet.doors.iter().map(index).find(|i| !led.contains(i) && led.iter().any(|j| says(*i, *j) && says(*j, *i)))
            {
                led.insert(next);
            }
            assert_eq!(led.len(), fleet.doors.len(), "{fleet:?}");
            for other in others.iter().filter(|other| *other != fleet) {
                let joined = |a: &Door, b: &Door| says(index(a), index(b)) && says(index(b), index(a));
                assert!(!fleet.doors.iter().any(|a| other.doors.iter().any(|b| joined(a, b))), "{fleet:?} {other:?}");
            }
        }
        for fleet in &found {
            assert_eq!(choose(&found, Some(&fleet.label)), Ok(fleet), "its label names it alone");
        }
        match &found[..] {
            [only] => assert_eq!(choose(&found, None), Ok(only)),
            several => {
                assert!(matches!(choose(several, None), Err(Unchosen::Several | Unchosen::CantTell(_))));
                let refused = choose(several, Some("lab"));
                assert!(matches!(refused, Err(Unchosen::Ambiguous(labels) | Unchosen::CantTell(labels)) if labels.len() == several.len()));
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
