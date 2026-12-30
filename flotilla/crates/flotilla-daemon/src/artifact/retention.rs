//! What artifact retention reads, kept from one listing and each change after (#3108).
//!
//! One listing of every home's artifacts builds it: this home's unpinned artifacts by expiry, and
//! how many artifacts reference each blob. Each artifact change then updates only that artifact's
//! entry. Retention deletes this home's artifacts from the head of the expiry queue; a convoy's
//! retirement deletes none of them. A blob whose last reference goes is collected once its grace
//! has passed. Nothing is listed again to find them.
//!
//! Names and digests are held as the bytes their digits stand for; the rest of an artifact stays in
//! its record.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use chrono::{DateTime, Utc};
use flotilla_resources::{artifact::is_blob_digest, Artifact, ReadResourceObject, ReadWatchEvent, ResourceProvenance};
use rigging_alloc::held::{Figure, HeapBytes, Tree, TreeSet};

use crate::blobs::BlobDigest;

/// The bytes a digest's hexadecimal digits stand for, half as many.
type Packed = [u8; 32];

/// `digest` packed; none for what is no digest as one is written, which would not unpack as it was.
fn packed(digest: &str) -> Option<Packed> {
    let mut bytes = Packed::default();
    is_blob_digest(digest).then(|| hex::decode_to_slice(digest, &mut bytes).ok())??;
    Some(bytes)
}

fn blob(digest: &BlobDigest) -> Packed {
    packed(digest.as_str()).expect("a digest is hex")
}

fn unpacked(digest: &Packed) -> BlobDigest {
    BlobDigest::parse(&hex::encode(digest)).expect("a packed digest is one")
}

/// An artifact's record name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
enum Name {
    /// `artifact-` and the digest of its address, as an artifact put here is named.
    Addressed(Packed),
    Other(Box<str>),
}

const ADDRESSED: &str = "artifact-";

impl Name {
    fn of(name: &str) -> Self {
        name.strip_prefix(ADDRESSED).and_then(packed).map_or_else(|| Self::Other(name.into()), Self::Addressed)
    }
}

impl std::fmt::Display for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Addressed(digest) => write!(f, "{ADDRESSED}{}", hex::encode(digest)),
            Self::Other(name) => f.write_str(name),
        }
    }
}

/// An artifact by name and home: [`LOCAL`], or its place among [`Retention::homes`], counted from 1.
type Key = (Name, u32);

/// This home.
const LOCAL: u32 = 0;

/// What retention reads of one artifact.
#[derive(HeapBytes)]
struct Entry {
    /// The blob it references.
    digest: Packed,
    /// When it expires, for this home's unpinned artifacts: retention deletes only those.
    expires_at: Option<DateTime<Utc>>,
}

/// Every home's artifacts as retention reads them.
pub(crate) struct Retention {
    grace: chrono::Duration,
    artifacts: Tree<Key, Entry>,
    /// The other homes artifacts are held at.
    homes: Vec<String>,
    /// This home's unpinned artifacts, by when they expire.
    expiry: TreeSet<(DateTime<Utc>, Name)>,
    /// How many artifacts reference each blob.
    references: Tree<Packed, u32>,
    /// The blobs no artifact references any more, by when they may be collected.
    unreferenced: TreeSet<(DateTime<Utc>, Packed)>,
    collectable: Tree<Packed, DateTime<Utc>>,
    figure: Arc<Figure>,
}

impl Retention {
    /// Nothing held yet; a blob's last reference going makes it collectable `grace` later.
    pub(crate) fn new(grace: std::time::Duration) -> Self {
        Self {
            grace: chrono::Duration::from_std(grace).unwrap_or(chrono::Duration::MAX),
            artifacts: Tree::default(),
            homes: Vec::new(),
            expiry: TreeSet::default(),
            references: Tree::default(),
            unreferenced: TreeSet::default(),
            collectable: Tree::default(),
            figure: Figure::new("artifact retention"),
        }
    }

    /// Holds `listed`, every home's artifacts, as [`Retention::new`].
    pub(crate) fn of(listed: Vec<ReadResourceObject<Artifact>>, grace: std::time::Duration) -> Self {
        let mut retention = Self::new(grace);
        let entries: Vec<_> = listed.iter().filter_map(|item| Some((retention.key_of(item), entry(item)?))).collect();
        let mut references = BTreeMap::<Packed, u32>::new();
        entries.iter().for_each(|(_, entry)| *references.entry(entry.digest).or_default() += 1);
        retention.expiry.load(entries.iter().filter_map(|((name, _), entry)| Some((entry.expires_at?, name.clone()))).collect());
        retention.references.load(references.into_iter().collect());
        retention.artifacts.load(entries);
        retention.reckon();
        retention
    }

    /// Takes in one change at `now`.
    pub(crate) fn apply(&mut self, event: ReadWatchEvent<Artifact>, now: DateTime<Utc>) {
        match event {
            ReadWatchEvent::Added(item) | ReadWatchEvent::Modified(item) => self.insert(item, now),
            ReadWatchEvent::Deleted { tombstone, provenance } => {
                let key = self.key(&tombstone.name, &provenance);
                self.remove(&key, now);
            }
        }
        self.reckon();
    }

    /// Says what is held now.
    fn reckon(&self) {
        let blobs = self.references.heap_bytes() + self.unreferenced.heap_bytes() + self.collectable.heap_bytes();
        self.figure.set(self.artifacts.heap_bytes() + self.homes.heap_bytes() + self.expiry.heap_bytes() + blobs, self.artifacts.len());
    }

    fn insert(&mut self, item: ReadResourceObject<Artifact>, now: DateTime<Utc>) {
        let key = self.key_of(&item);
        self.remove(&key, now);
        let Some(entry) = entry(&item) else { return };
        self.references.change_or_new(entry.digest, |count| *count += 1);
        self.uncollect(&entry.digest);
        if let Some(expires_at) = entry.expires_at {
            self.expiry.insert((expires_at, key.0.clone()));
        }
        self.artifacts.insert(key, entry);
    }

    fn remove(&mut self, key: &Key, now: DateTime<Utc>) {
        let Some(entry) = self.artifacts.remove(key) else { return };
        if let Some(expires_at) = entry.expires_at {
            self.expiry.remove(&(expires_at, key.0.clone()));
        }
        let count = self.references.change(&entry.digest, |count| {
            *count -= 1;
            *count
        });
        if count == Some(0) {
            self.references.remove(&entry.digest);
            self.collect_at(entry.digest, now + self.grace);
        }
    }

    fn key_of(&mut self, item: &ReadResourceObject<Artifact>) -> Key {
        self.key(&item.object.metadata.name, &item.provenance)
    }

    fn key(&mut self, name: &str, provenance: &ResourceProvenance) -> Key {
        let home = match provenance {
            ResourceProvenance::Local => LOCAL,
            ResourceProvenance::Replica { origin_root, .. } => {
                let origin = origin_root.as_str();
                let place = self.homes.iter().position(|home| home == origin).unwrap_or_else(|| {
                    self.homes.push(origin.to_owned());
                    self.homes.len() - 1
                });
                u32::try_from(place + 1).expect("few homes")
            }
        };
        (Name::of(name), home)
    }

    /// This home's artifact `name`, deleted at `now`.
    pub(crate) fn deleted(&mut self, name: &str, now: DateTime<Utc>) {
        self.remove(&(Name::of(name), LOCAL), now);
        self.reckon();
    }

    /// `digest` was put at `now` for an artifact whose write then failed: unless an artifact
    /// references it, it is collectable a grace later.
    pub(crate) fn unwritten(&mut self, digest: &BlobDigest, now: DateTime<Utc>) {
        if !self.references.contains_key(&blob(digest)) {
            self.defer(digest, now + self.grace);
        }
    }

    /// This home's unpinned artifacts expired at `now`.
    pub(crate) fn expired(&self, now: DateTime<Utc>) -> Vec<String> {
        self.expiry.iter().take_while(|(expires_at, _)| *expires_at <= now).map(|(_, name)| name.to_string()).collect()
    }

    /// The blobs no artifact references whose grace has passed at `now`.
    pub(crate) fn collectable(&self, now: DateTime<Utc>) -> Vec<BlobDigest> {
        self.unreferenced.iter().take_while(|(at, _)| *at <= now).map(|(_, digest)| unpacked(digest)).collect()
    }

    /// `digest` is collected.
    pub(crate) fn collected(&mut self, digest: &BlobDigest) {
        self.uncollect(&blob(digest));
        self.reckon();
    }

    /// `digest` is collectable at `at`, and not before.
    pub(crate) fn defer(&mut self, digest: &BlobDigest, at: DateTime<Utc>) {
        self.collect_at(blob(digest), at);
        self.reckon();
    }

    fn collect_at(&mut self, digest: Packed, at: DateTime<Utc>) {
        self.uncollect(&digest);
        self.unreferenced.insert((at, digest));
        self.collectable.insert(digest, at);
    }

    fn uncollect(&mut self, digest: &Packed) {
        if let Some(at) = self.collectable.remove(digest) {
            self.unreferenced.remove(&(at, *digest));
        }
    }

    /// The blobs some artifact references.
    pub(crate) fn referenced(&self) -> HashSet<BlobDigest> {
        self.references.keys().map(unpacked).collect()
    }

    /// When the next unpinned artifact here expires or the next blob's grace passes.
    pub(crate) fn next_deadline(&self) -> Option<DateTime<Utc>> {
        let expiry = self.expiry.first().map(|(at, _)| *at);
        let grace = self.unreferenced.first().map(|(at, _)| *at);
        expiry.into_iter().chain(grace).min()
    }

    /// [`Self::next_deadline`] still ahead of `now`: what is already due and failing is skipped.
    pub(crate) fn next_deadline_after(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let expiry = self.expiry.iter().map(|(at, _)| *at).find(|at| *at > now);
        let grace = self.unreferenced.iter().map(|(at, _)| *at).find(|at| *at > now);
        expiry.into_iter().chain(grace).min()
    }
}

/// What is held of `item`. Every artifact names a blob: a put and the import both refuse one that
/// does not.
fn entry(item: &ReadResourceObject<Artifact>) -> Option<Entry> {
    let spec = &item.object.spec;
    let local = matches!(item.provenance, ResourceProvenance::Local) && !spec.pinned;
    Some(Entry { digest: packed(&spec.digest)?, expires_at: local.then_some(spec.expires_at) })
}

#[cfg(test)]
mod tests {
    use flotilla_resources::{ArtifactSpec, ObjectMeta, ResourceObject};

    use super::*;

    fn epoch() -> chrono::DateTime<Utc> {
        chrono::DateTime::from_timestamp(1_800_000_000, 0).expect("a timestamp")
    }

    fn artifact(name: &str, digest: &str, provenance: ResourceProvenance) -> ReadResourceObject<Artifact> {
        let spec = ArtifactSpec::builder()
            .convoy("demo".into())
            .producer("coder".into())
            .kind("review-round".into())
            .subject(name.into())
            .digest(digest.into())
            .size(4)
            .media_type("text/plain".into())
            .expires_at(epoch() + chrono::Duration::days(1))
            .build();
        let metadata = ObjectMeta {
            name: name.into(),
            namespace: "flotilla".into(),
            resource_version: "1".into(),
            labels: Default::default(),
            annotations: Default::default(),
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: epoch(),
            merge: None,
        };
        ReadResourceObject { object: ResourceObject { metadata, spec, status: None }, provenance }
    }

    // Behaviour (#3108): a blob becomes collectable a grace after its last reference goes, at any
    // home, and not while another artifact references it; a new reference takes it back.
    #[test]
    fn a_blob_is_collectable_a_grace_after_its_last_reference_goes() {
        let digest = BlobDigest::parse(&flotilla_resources::artifact::blob_digest_of(b"body")).expect("digest");
        let elsewhere = ResourceProvenance::Replica { origin_root: flotilla_protocol::NodeId::new("there"), last_synced_at: epoch() };
        let grace = chrono::Duration::hours(1);
        let now = epoch();
        let mut retention = Retention::new(grace.to_std().expect("grace"));
        retention.apply(ReadWatchEvent::Added(artifact("here", digest.as_str(), ResourceProvenance::Local)), now);
        retention.apply(ReadWatchEvent::Added(artifact("there", digest.as_str(), elsewhere.clone())), now);

        retention.deleted("here", now);
        assert!(retention.referenced().contains(&digest), "another home's artifact still references it");
        assert_eq!(retention.next_deadline(), None, "nothing here expires and nothing is collectable");

        retention.apply(ReadWatchEvent::deleted(artifact("there", digest.as_str(), elsewhere)), now);
        assert!(retention.referenced().is_empty());
        assert!(retention.collectable(now + grace - chrono::Duration::seconds(1)).is_empty(), "within its grace");
        assert_eq!(retention.collectable(now + grace), vec![digest.clone()]);
        assert_eq!(retention.next_deadline(), Some(now + grace));

        retention.apply(ReadWatchEvent::Added(artifact("again", digest.as_str(), ResourceProvenance::Local)), now);
        assert!(retention.collectable(now + grace).is_empty(), "referenced again");
    }

    // Behaviour: artifacts read whole at the start are retained as those told of one at a time are,
    // each expired one named as its record is, whatever its name.
    #[test]
    fn a_listing_is_retained_as_its_artifacts_one_by_one() {
        let digest = |n: u32| flotilla_resources::artifact::blob_digest_of(&n.to_le_bytes());
        let elsewhere = ResourceProvenance::Replica { origin_root: flotilla_protocol::NodeId::new("there"), last_synced_at: epoch() };
        let upper = format!("artifact-{}", digest(1).to_uppercase());
        let addressed = format!("artifact-{}", digest(2));
        let listed = || {
            let mut pinned = artifact("pinned", &digest(3), ResourceProvenance::Local);
            pinned.object.spec.pinned = true;
            let local = [upper.as_str(), &addressed, "artifact-short", "by-hand"];
            let mut every: Vec<_> = local.map(|name| artifact(name, &digest(1), ResourceProvenance::Local)).into();
            every.extend([pinned, artifact(&addressed, &digest(4), elsewhere.clone())]);
            every
        };
        let grace = std::time::Duration::from_secs(3600);
        let mut told = Retention::new(grace);
        listed().into_iter().for_each(|item| told.apply(ReadWatchEvent::Added(item), epoch()));
        let later = epoch() + chrono::Duration::days(2);
        for mut retention in [told, Retention::of(listed(), grace)] {
            assert!(retention.expired(epoch()).is_empty());
            let mut expired = retention.expired(later);
            expired.sort();
            let mut expected = vec!["artifact-short", "by-hand", &addressed, &upper];
            expected.sort();
            assert_eq!(expired, expected);
            assert_eq!(retention.referenced().len(), 3);
            expired.iter().for_each(|name| retention.deleted(name, later));
            assert_eq!(retention.next_deadline(), Some(later + chrono::Duration::hours(1)));
            assert_eq!(retention.collectable(later + chrono::Duration::hours(1)), [BlobDigest::parse(&digest(1)).expect("digest")]);
            assert_eq!(retention.referenced().len(), 2, "the pinned one's and the other home's");
        }
    }

    // Behaviour: what retention says it holds is what dropping it frees, after artifacts came and went.
    #[test]
    fn retention_claims_what_dropping_it_frees() {
        let live = || rigging_alloc::thread().expect("counters").sum().live_bytes();
        let now = epoch();
        let mut retention = Retention::new(std::time::Duration::from_secs(3600));
        let figure = Arc::clone(&retention.figure);
        let digest = |n: u32| flotilla_resources::artifact::blob_digest_of(&n.to_le_bytes());
        // As an artifact put here is named, and as none is.
        let name = |n: u32| if n.is_multiple_of(4) { digest(n)[7..].to_owned() } else { format!("artifact-{}", digest(n)) };
        for n in 0..900 {
            retention.apply(ReadWatchEvent::Added(artifact(&name(n), &digest(n / 2), ResourceProvenance::Local)), now);
        }
        (0..900).step_by(3).for_each(|n| retention.deleted(&name(n), now));
        (0..300).step_by(3).for_each(|n| retention.deleted(&name(n + 1), now));
        let (claimed, before) = (figure.bytes(), live());
        drop(retention);
        let freed = before - live();
        assert!((claimed - freed).abs() * 10 <= freed, "claimed {claimed}, freed {freed}");
    }
}
