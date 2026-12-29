use rigging_address::Address;

use crate::{ChangeId, Key, PersonId, ShortName};

/// Why a change or an offer is refused. Every keeper with the same earlier changes refuses it for
/// the same reason, and will not take it later.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    // The envelope.
    #[error("{0:?} is not a payload type that can be checked here")]
    PayloadType(String),
    #[error("it can't be read: {0}")]
    Unreadable(String),
    #[error("it is not in the one encoding its content has")]
    OddlyEncoded,
    #[error("{0} is of an algorithm this build doesn't know")]
    UnknownAlgorithm(Key),
    #[error("{0} is not a usable key")]
    BadKey(Key),
    #[error("it needs the signature of {0}")]
    NotSignedBy(Key),
    #[error("the signature of {0} is not of these bytes")]
    BadSignature(Key),
    #[error("it carries a signature of {0} that it has no use for")]
    ExtraSignature(Key),

    // What it says.
    #[error("a label is 1 to 64 characters, none of them invisible")]
    BadLabel,
    #[error("a nonce is 32 lowercase hex digits")]
    BadNonce,
    #[error("a time is 1 to 40 printable ASCII characters")]
    BadTime,
    #[error("an agent or service has at least one key")]
    NoKeys,
    #[error("{0} is listed twice")]
    RepeatedKey(Key),
    #[error("{0} is neither a person nor a project to work for")]
    BadWorksFor(Address),
    #[error("a first change names no list or roster and follows nothing; any other does both")]
    MisplacedBeginning,
    #[error("the first change is signed by the first device, or made by the first person")]
    BeganByAnother,
    #[error("a settlement names the changes it settles on")]
    SettlesOnNothing,

    // Where it stands among the changes it follows.
    #[error("{0} was not on the person's device list when this was written")]
    NotOnTheList(Key),
    #[error("{0} was not in the fleet when this was written")]
    NotInTheFleet(PersonId),
    #[error("{0} is a recovery code's key, but not of this list")]
    NotTheCode(Key),
    #[error("that recovery code was already used")]
    CodeUsed(Key),
    #[error("a new recovery code can't be a key the list has had before")]
    CodeNotNew(Key),
    #[error("it follows two recoveries made with one code; the list goes on from one of them")]
    FollowsRivals,
    #[error("the offer is to {0}, not to this list or roster")]
    OfferedElsewhere(ChangeId),
    #[error("the offer was already used")]
    OfferUsed(ChangeId),
    #[error("the offer was not signed by one of the person's devices")]
    OfferNotByThem(Key),
    #[error("a device can't remove itself; another of the person's devices can")]
    RemovesItself,
    #[error("what it names was not there when it was written")]
    NotThere,
    #[error("that person is already in the fleet")]
    AlreadyIn(PersonId),
    #[error("{0} is taken in this fleet")]
    NameTaken(ShortName),
    #[error("only {0} can add an agent or service that works for them")]
    OnlyTheyCanAdd(PersonId),
    #[error("a device can't settle its own removal")]
    SettlesItself,

    // Drafting only: this keeper knows better than to sign it.
    #[error("{0} is not on the person's device list now")]
    NoLongerListed(Key),
    #[error("{0} is not in the fleet now")]
    NoLongerInTheFleet(PersonId),
    #[error("this keeper holds no such list or roster")]
    NotHeld,
    #[error("it waits for a change or a device list this keeper hasn't got")]
    NotAllHeld,
    #[error("this keeper holds more that it has to follow than one change can name")]
    TooMuchToFollow,
    #[error("it would not count, as when it shows that whoever signs it was removed, or before a settlement shows a device approved again")]
    WouldNotCount,
    /// `left_out` is what it would keep after all, and `kept` what it was to keep that can't stand
    /// without that: because it follows some of it, or because an earlier settlement that does was
    /// made without it. Either can be tried, though something else may still be in the way.
    ///
    /// With `kept` empty, there are two ways it can be. The settlement can need `left_out` to count,
    /// or to follow an earlier one, and then only keeping it helps. Or `left_out` stands between it and
    /// a settlement for the other side, which would leave the dispute open. Then ending it does as
    /// well, though the dispute can take a second settlement.
    #[error("it can't be made without some of what it was to leave out: keep that, or end what needs it if that is named")]
    KeepsAlso { left_out: Vec<ChangeId>, kept: Vec<ChangeId> },
    /// These would stand or end otherwise than was asked, or than they do now. They can be named to
    /// be kept or ended.
    #[error("it would not leave the changes it is about as asked")]
    SettlesOtherwise(Vec<ChangeId>),
    #[error("the person's recovery is disputed: say which one to settle on")]
    WhichRecovery(Vec<ChangeId>),
}
