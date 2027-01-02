//! Log entries read in place: what a reader of a log shows of an [`Event`] or a [`ChangeHeader`], lent
//! from the entry's bytes, without building either.
//!
//! The whole entry is checked, so one [`Event::decode`] refuses is refused here with the same error.
//! Each type read here mirrors the one it is named for, and a test compares them.

use std::{fmt, marker::PhantomData};

use serde::{
    de::{Error, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};

use crate::{
    by::NOT_KNOWN,
    code::Code,
    event::{whole_log_topic, Cause, ChangeHeader, Event, EventError, LOG_LIMITS, STARTED_BY_SESSION},
    time::{CreatedAt, Timestamp},
    value::KindCode,
};

/// What an [`Event`]'s bytes say of it beside its effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LentEvent<'a> {
    pub kind: KindCode,
    pub name: &'a str,
    pub home: &'a str,
    pub home_seq: u64,
    pub cause: Cause,
    pub change: u64,
    /// The session an earlier build's create says started it: see [`Event::made_by`].
    pub started_by: Option<&'a str>,
}

/// What a [`ChangeHeader`]'s bytes say of when it was and who asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LentChange<'a> {
    pub seq: u64,
    pub at: Timestamp,
    /// Who asked, as [`By::shown`](crate::By::shown) gives it.
    pub by: Option<&'a str>,
}

impl<'a> LentEvent<'a> {
    pub fn read(body: &'a [u8]) -> Result<Self, EventError> {
        let read: EventRead<'a> = read(body, |body| Event::decode(body).err())?;
        let EventRead { kind, name, home, home_seq, cause, change, effect, .. } = read;
        Ok(Self { kind, name, home, home_seq, cause, change, started_by: effect.changes.0.flatten() })
    }
}

impl<'a> LentChange<'a> {
    pub fn read(body: &'a [u8]) -> Result<Self, EventError> {
        let read: ChangeRead<'a> = read(body, |body| flotilla_cbor::from_slice::<ChangeHeader>(body, &LOG_LIMITS).err().map(EventError))?;
        Ok(Self { seq: read.seq, at: read.at, by: read.by.0 })
    }
}

/// `body` read as `T`. Where it is refused, the error is that of the type `T` mirrors, which `refused`
/// reads: what it says of a value names the type that was to hold it.
fn read<'a, T: Deserialize<'a>>(body: &'a [u8], refused: impl FnOnce(&[u8]) -> Option<EventError>) -> Result<T, EventError> {
    flotilla_cbor::from_slice(body, &LOG_LIMITS).map_err(|error| refused(body).unwrap_or(EventError(error)))
}

#[derive(Deserialize)]
struct EventRead<'a> {
    #[serde(rename = "q", default = "whole_log_topic")]
    _topic: Code,
    #[serde(rename = "k")]
    kind: KindCode,
    #[serde(rename = "n")]
    name: &'a str,
    #[serde(rename = "h")]
    home: &'a str,
    #[serde(rename = "s")]
    home_seq: u64,
    #[serde(rename = "p")]
    _prev_seq: u64,
    #[serde(rename = "c")]
    cause: Cause,
    #[serde(rename = "g")]
    change: u64,
    #[serde(rename = "a", default, borrow)]
    _about: Option<IdentityRead<'a>>,
    #[serde(rename = "y", default)]
    _arguments: Option<BytesRead>,
    #[serde(rename = "e", borrow)]
    effect: EffectRead<'a>,
}

#[derive(Deserialize)]
struct ChangeRead<'a> {
    #[serde(rename = "h")]
    _home: &'a str,
    #[serde(rename = "s")]
    seq: u64,
    #[serde(rename = "w")]
    _writer: &'a str,
    #[serde(rename = "t")]
    at: Timestamp,
    #[serde(rename = "i", default, borrow)]
    _items: Every<ItemRead<'a>>,
    #[serde(rename = "b", default, borrow)]
    by: ByRead<'a>,
}

#[derive(Deserialize)]
struct ItemRead<'a> {
    #[serde(rename = "r", borrow)]
    _record: IdentityRead<'a>,
    #[serde(rename = "v", default)]
    _revision: Option<&'a str>,
}

/// A [`By`](crate::By) as it is shown.
#[derive(Default)]
struct ByRead<'a>(Option<&'a str>);

impl<'de: 'a, 'a> Deserialize<'de> for ByRead<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(Some(Option::<&'a str>::deserialize(deserializer)?.unwrap_or(NOT_KNOWN))))
    }
}

#[derive(Deserialize)]
struct IdentityRead<'a> {
    #[serde(rename = "kind")]
    _kind: KindCode,
    #[serde(rename = "name")]
    _name: &'a str,
    #[serde(rename = "home")]
    _home: &'a str,
}

#[derive(Deserialize)]
struct EffectRead<'a> {
    #[serde(rename = "c", default, borrow)]
    changes: ChangesRead<'a>,
    #[serde(rename = "o", default)]
    _objects: Every<ObjectRead>,
    #[serde(rename = "x", default, borrow)]
    _expunged: Option<IdentityRead<'a>>,
    #[serde(rename = "t", default)]
    _created: Option<CreatedAt>,
}

#[derive(Deserialize)]
struct ObjectRead {
    #[serde(rename = "h")]
    _hash: HashRead,
    #[serde(rename = "b")]
    _bytes: BytesRead,
}

/// What the last change that sets [`STARTED_BY_SESSION`] of the record itself sets it to.
#[derive(Default)]
struct ChangesRead<'a>(Option<Option<&'a str>>);

impl<'de: 'a, 'a> Deserialize<'de> for ChangesRead<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Changes<'a>(PhantomData<&'a str>);
        impl<'de: 'a, 'a> Visitor<'de> for Changes<'a> {
            type Value = ChangesRead<'a>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut changes: A) -> Result<Self::Value, A::Error> {
                let mut started = None;
                while let Some(change) = changes.next_element::<OneRead<'a>>()? {
                    if let OneRead::Set { row: Every { count: 0, .. }, values: NamedRead(Some(by)), .. } = change {
                        started = Some(by);
                    }
                }
                Ok(ChangesRead(started))
            }
        }
        deserializer.deserialize_seq(Changes(PhantomData))
    }
}

/// A [`Change`](crate::Change).
#[derive(Deserialize)]
enum OneRead<'a> {
    #[serde(rename = "s")]
    Set {
        #[serde(rename = "r", default, borrow)]
        row: Every<StepRead<'a>>,
        #[serde(rename = "f")]
        _field: &'a str,
        #[serde(rename = "v", borrow)]
        values: NamedRead<'a>,
    },
    #[serde(rename = "t")]
    State {
        #[serde(rename = "r", default, borrow)]
        _row: Every<StepRead<'a>>,
        #[serde(rename = "f")]
        _field: &'a str,
        #[serde(rename = "v", borrow)]
        _values: NamedRead<'a>,
    },
    #[serde(rename = "p")]
    Put {
        #[serde(rename = "r", default, borrow)]
        _row: Every<StepRead<'a>>,
        #[serde(rename = "c")]
        _collection: &'a str,
        #[serde(rename = "k", borrow)]
        _key: NamedRead<'a>,
        #[serde(rename = "v", borrow)]
        _values: NamedRead<'a>,
    },
    #[serde(rename = "d")]
    Remove {
        #[serde(rename = "r", default, borrow)]
        _row: Every<StepRead<'a>>,
        #[serde(rename = "c")]
        _collection: &'a str,
        #[serde(rename = "k", borrow)]
        _key: NamedRead<'a>,
    },
    #[serde(rename = "a")]
    Append {
        #[serde(rename = "r", default, borrow)]
        _row: Every<StepRead<'a>>,
        #[serde(rename = "c")]
        _records: &'a str,
        #[serde(rename = "n")]
        _position: u32,
        #[serde(rename = "v", borrow)]
        _values: NamedRead<'a>,
    },
}

#[derive(Deserialize)]
struct StepRead<'a> {
    #[serde(rename = "f")]
    _field: &'a str,
    #[serde(rename = "k", borrow)]
    _key: NamedRead<'a>,
}

/// Column values by name: what [`STARTED_BY_SESSION`] is, where it is among them, as
/// [`started_by`](crate::started_by) reads it.
struct NamedRead<'a>(Option<Option<&'a str>>);

impl<'de: 'a, 'a> Deserialize<'de> for NamedRead<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Values<'a>(PhantomData<&'a str>);
        impl<'de: 'a, 'a> Visitor<'de> for Values<'a> {
            type Value = NamedRead<'a>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut values: A) -> Result<Self::Value, A::Error> {
                let mut started = None;
                while let Some((name, value)) = values.next_entry::<&'a str, ValueRead<'a>>()? {
                    if name == STARTED_BY_SESSION {
                        started = Some(match value {
                            ValueRead::Text(session) | ValueRead::Str(session) => Some(session),
                            _ => None,
                        });
                    }
                }
                Ok(NamedRead(started))
            }
        }
        deserializer.deserialize_map(Values(PhantomData))
    }
}

/// A [`Value`](crate::Value).
#[derive(Deserialize)]
enum ValueRead<'a> {
    #[serde(rename = "n")]
    Null,
    #[serde(rename = "i")]
    Int(#[allow(dead_code)] i64),
    #[serde(rename = "t")]
    Text(&'a str),
    #[serde(rename = "b")]
    Blob(#[allow(dead_code)] BytesRead),
    #[serde(rename = "s")]
    Str(&'a str),
    #[serde(rename = "r", borrow)]
    Ref(#[allow(dead_code)] (KindCode, &'a str, &'a str)),
    #[serde(rename = "o")]
    Object(#[allow(dead_code)] HashRead),
}

/// A byte string, of which only its length is kept.
struct BytesRead(usize);

impl<'de> Deserialize<'de> for BytesRead {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bytes;
        impl Visitor<'_> for Bytes {
            type Value = BytesRead;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a byte string")
            }
            fn visit_bytes<E: Error>(self, bytes: &[u8]) -> Result<BytesRead, E> {
                Ok(BytesRead(bytes.len()))
            }
        }
        deserializer.deserialize_bytes(Bytes)
    }
}

/// A [`Hash`](crate::Hash).
struct HashRead;

impl<'de> Deserialize<'de> for HashRead {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match BytesRead::deserialize(deserializer)?.0 {
            32 => Ok(Self),
            len => Err(D::Error::invalid_length(len, &"32 bytes")),
        }
    }
}

/// An array of `T`, of which only how many it holds is kept.
struct Every<T> {
    count: usize,
    of: PhantomData<T>,
}

impl<T> Default for Every<T> {
    fn default() -> Self {
        Self { count: 0, of: PhantomData }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Every<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Items<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Items<T> {
            type Value = Every<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Every<T>, A::Error> {
                let mut count = 0;
                while items.next_element::<T>()?.is_some() {
                    count += 1;
                }
                Ok(Every { count, of: PhantomData })
            }
        }
        deserializer.deserialize_seq(Items(PhantomData))
    }
}
