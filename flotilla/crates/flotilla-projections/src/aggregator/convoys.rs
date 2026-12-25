//! The convoys held at every home, as last read, by name and home.
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use flotilla_protocol::NodeId;
use flotilla_resources::{
    convoy_reads::{ConvoyRead, ConvoyReads},
    convoy_records::UnreadableLaunch,
};

/// A convoy's name and the home that holds it, where that is not this one.
pub(super) type ConvoyKey = (String, Option<NodeId>);

/// A convoy as last read, or a launch that could not be, with why. Each is held behind an `Arc`.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub(super) enum HeldConvoy {
    Read(ConvoyRead),
    Unreadable(UnreadableLaunch),
}

impl HeldConvoy {
    pub(super) fn read(&self) -> Option<&ConvoyRead> {
        match self {
            Self::Read(convoy) => Some(convoy),
            Self::Unreadable(_) => None,
        }
    }

    /// The ensure it is a generation of.
    fn ensured_from(&self) -> Option<&str> {
        self.read()?.launch.ensured_from()
    }
}

#[derive(Default)]
pub(super) struct Convoys {
    held: HashMap<ConvoyKey, Arc<HeldConvoy>>,
    by_name: HashMap<String, HashSet<ConvoyKey>>,
}

/// What reading some convoys again changed.
#[derive(Debug, Default)]
pub(super) struct ConvoysChanged {
    /// The convoys that read differently, or are new or gone.
    pub(super) keys: Vec<ConvoyKey>,
    /// Whether any is new or gone.
    pub(super) membership: bool,
    /// The ensures they are generations of.
    pub(super) ensures: BTreeSet<String>,
}

impl Convoys {
    pub(super) fn get(&self, key: &ConvoyKey) -> Option<&Arc<HeldConvoy>> {
        self.held.get(key)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&ConvoyKey, &Arc<HeldConvoy>)> {
        self.held.iter()
    }

    /// Each convoy that read.
    pub(super) fn reads(&self) -> impl Iterator<Item = (&ConvoyKey, &ConvoyRead)> {
        self.held.iter().filter_map(|(key, convoy)| Some((key, convoy.read()?)))
    }

    /// The keys of the convoys named `name`, one per home holding one.
    pub(super) fn named(&self, name: &str) -> impl Iterator<Item = &ConvoyKey> {
        self.by_name.get(name).into_iter().flatten()
    }

    /// The other homes holding any, each as often as it does.
    pub(super) fn other_homes(&self) -> impl Iterator<Item = &NodeId> {
        self.held.keys().filter_map(|(_, home)| home.as_ref())
    }

    /// Holds `reads`, as this home `here` read them, and no others.
    pub(super) fn replace(&mut self, here: &str, reads: ConvoyReads) {
        *self = Self::default();
        for (key, convoy) in keyed(here, reads) {
            self.hold(key, convoy);
        }
    }

    /// Holds `reads`, as this home `here` read them, as all there is of the convoys `names`.
    pub(super) fn replace_named(&mut self, here: &str, names: &BTreeSet<String>, reads: ConvoyReads) -> ConvoysChanged {
        let mut before: HashMap<_, _> = names
            .iter()
            .filter_map(|name| self.by_name.remove(name))
            .flatten()
            .filter_map(|key| self.held.remove(&key).map(|convoy| (key, convoy)))
            .collect();
        let mut changed = ConvoysChanged::default();
        for (key, convoy) in keyed(here, reads) {
            let previous = before.remove(&key);
            if previous.as_deref() != Some(&convoy) {
                changed.membership |= previous.is_none();
                changed.ensures.extend(convoy.ensured_from().map(str::to_owned));
                changed.keys.push(key.clone());
            }
            self.hold(key, convoy);
        }
        for (key, gone) in before {
            changed.membership = true;
            changed.ensures.extend(gone.ensured_from().map(str::to_owned));
            changed.keys.push(key);
        }
        changed
    }

    fn hold(&mut self, key: ConvoyKey, convoy: HeldConvoy) {
        self.by_name.entry(key.0.clone()).or_default().insert(key.clone());
        self.held.insert(key, Arc::new(convoy));
    }
}

fn keyed(here: &str, reads: ConvoyReads) -> impl Iterator<Item = (ConvoyKey, HeldConvoy)> + '_ {
    let home = move |home: &str| (home != here).then(|| NodeId::new(home));
    let convoys = reads.convoys.into_iter().map(move |read| ((read.name().to_owned(), home(&read.launch.home)), HeldConvoy::Read(read)));
    let unreadable =
        reads.unreadable.into_iter().map(move |launch| ((launch.name.clone(), home(&launch.home)), HeldConvoy::Unreadable(launch)));
    convoys.chain(unreadable)
}
