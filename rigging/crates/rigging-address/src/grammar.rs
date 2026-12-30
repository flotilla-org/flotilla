use crate::{Address, Error, Kind, Qualifier};

/// A publisher's own rules about addresses, checked as each segment is added, whether an address
/// is built or parsed. The format's rules hold whatever the grammar: tokens, encoding, non-empty
/// values, and one qualifier at most, at the end.
///
/// Every rule defaults to allowing anything.
pub trait Grammar {
    type Error: From<Error>;

    /// The qualifier this grammar writes.
    fn qualifier(&self) -> Qualifier {
        Qualifier::About
    }

    /// The qualifier an address read with `read` at its end is held with, so that a publisher
    /// changing from one spelling to the other reads both as one address.
    fn held_as(&self, read: Qualifier) -> Qualifier {
        read
    }

    /// The spelling a qualifier's `subject` is held in, where it is another: for a publisher whose
    /// subjects have more than one, whether an address is built or parsed.
    fn held_subject(&self, _subject: &str) -> Option<String> {
        None
    }

    /// Whether a segment of `kind` may follow `parent`, or start an address when there is none.
    fn may_follow(&self, _parent: Option<&Address>, _kind: Kind<'_>) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Whether `value`, which is not empty, is one a segment of `kind` after `parent` may hold.
    fn check_value(&self, _parent: Option<&Address>, _kind: Kind<'_>, _value: &str) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Whether `qualifier` may end `address`; `None` where no segment comes before it, which the
    /// format then refuses.
    fn may_qualify(&self, _address: Option<&Address>, _qualifier: Qualifier) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Whether `address` is whole. Only parsing asks: an address being built has more to come.
    fn check_whole(&self, _address: &Address) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// The grammar with no rules but the format's.
#[derive(Clone, Copy, Debug, Default)]
pub struct Open;

impl Grammar for Open {
    type Error = Error;
}
