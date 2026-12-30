//! The traits generated code implements and relies on, and their primitive implementations.
//!
//! Primitive implementations come from `macro_rules!` rather than blanket impls, so derived types
//! implement these traits without coherence conflicts.

use chrono::{DateTime, Utc};
use flotilla_address::Address;

use crate::{
    code::Code,
    codec::{DecodeError, Decoder, EncodeError, Encoder},
    descriptor::{ColumnType, TableSet, MAY_LACK},
    history::Labelled,
    layout::Layout,
    state::StateDelta,
    time::Timestamp,
    value::{Identity, KindCode, Value},
};

/// The closed attribute list, named by every refusal. The derive refuses with the same text.
pub const SUPPORTED_ATTRIBUTES: &str =
    "the storage derive supports only the attributes child, records, history, frozen, cbor, intern, flatten, \
                                        state, alias and code (fields and variants), unknown (variants) and kind, code, state, index, labels, edges and named_by_address (types)";

/// Anything that lays out as zero or more columns of the current row, plus nested tables.
#[doc(hidden)]
pub trait Columns: Sized {
    /// Tables the layout declares, in pre-order; the codec cursor skips this many.
    const TABLES: usize;
    /// Columns the layout declares on the row itself.
    const COLUMNS: usize;
    /// Declares the columns under `name` (a joined prefix; empty for a scalar element).
    fn layout(layout: &mut Layout, name: &str, required: bool);
    fn encode(&self, e: &mut Encoder) -> Result<(), EncodeError>;
    /// Writes the columns of an absent value: all nulls and zero-row nested tables.
    fn encode_absent(e: &mut Encoder) -> Result<(), EncodeError>;
    /// `None` when the value is absent (its columns are null).
    fn decode(d: &mut Decoder) -> Result<Option<Self>, DecodeError>;
    /// Consumes an absent value's columns and tables, refusing any that are present. The dual of
    /// [`Columns::encode_absent`], for inactive variants and absent flattened structs.
    fn decode_absent(d: &mut Decoder) -> Result<(), DecodeError>;
}

/// A type usable as a field with no attribute.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a storage column: the storage derive supports only the attributes child, records, history, frozen, cbor, intern, \
               flatten, state, alias and code (fields and variants), unknown (variants) and kind, code, state, index, labels, edges and named_by_address (types)",
    label = "needs a column type or one of the storage attributes",
    note = "column types are integers, bool, String, Vec<u8>, Timestamp, DateTime<Utc>, Address, Option of a column, and enums and newtypes deriving Stored"
)]
pub trait Column: Columns {}

/// A struct usable under `#[store(flatten)]`: it derives `Stored` and has no table fields.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be flattened: the storage derive supports only the attributes child, records, history, frozen, cbor, intern, \
               flatten, state, alias and code (fields and variants), unknown (variants) and kind, code, state, index, labels, edges and named_by_address (types)",
    label = "flatten needs a struct deriving Stored with no table fields"
)]
pub trait Flat: Columns {}

/// A single non-null column that can key a child table (a `BTreeMap` key or a `BTreeSet` value) or
/// an index (an `eq` or `order` field, inside `Option` when optional).
/// Scalars, code enums, references and newtypes of these; not options, data enums or structs,
/// whose values span several columns or none.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot key a child table or an index: the storage derive supports only the attributes child, records, history, frozen, cbor, \
               intern, flatten, state, alias and code (fields and variants), unknown (variants) and kind, code, state, index, labels, edges and named_by_address (types)",
    label = "map keys, set values and index columns are single-column types: scalars, code enums, references and their newtypes"
)]
pub trait KeyColumn: Column {}

/// A unit enum with a stable code on every variant: the target of `#[store(state)]` and of index
/// predicates. Codes come from `#[store(code = "..")]` (short text, #3392 ruling G7), never from
/// serde names or declaration order.
pub trait CodeEnum: Column {
    /// Every variant's code, ascending.
    const CODES: &'static [Code];
    /// The Rust name of the variant carrying each of [`CodeEnum::CODES`], in the same order: the
    /// `codes` table's names, which only the readable views read.
    const NAMES: &'static [&'static str];
    fn code(&self) -> Code;
    /// The variant whose code's [`Code::tag`] is `tag`; `None` for a code this build does not
    /// declare, unless the enum has an unknown variant to hold it.
    fn from_tag(tag: u64) -> Option<Self>;
}

/// The value of a `#[store(state)]` field's `State<S>`: a code enum (the label alone) or a
/// label-plus-data enum (`#[store(labels = L)]`: one label column, then data columns and tables
/// shared by name across the labels, with one CHECK per label). Generated by the derive for both;
/// `State<S>` lays out the label column and `<field>_since`, and this trait the data after them.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a state: the storage derive supports only the attributes child, records, history, frozen, cbor, intern, \
               flatten, state, alias and code (fields and variants), unknown (variants) and kind, code, state, index, labels, edges and named_by_address (types)",
    label = "a state is a code enum, or an enum deriving Stored with #[store(labels = Label)]"
)]
#[doc(hidden)]
pub trait StateData: Labelled + Sized {
    /// Tables the data declares, in pre-order.
    const TABLES: usize;
    /// Columns the data declares.
    const COLUMNS: usize;
    /// Every label's code, ascending: the variant codes.
    const CODES: &'static [Code];
    /// The Rust name of each label, in the order of [`StateData::CODES`].
    const NAMES: &'static [&'static str];
    /// The data's names in declaration order; empty for a code enum.
    const DATA: &'static [&'static str];
    /// Whether a label outside [`StateData::CODES`] decodes, to the enum's `Unknown` variant.
    const OPEN: bool = false;
    /// The label's code, as stored.
    fn code(&self) -> Code;
    /// Declares the data's columns and tables, and one CHECK per label on the label column `label`.
    fn layout_data(layout: &mut Layout, label: &str);
    fn encode_data(&self, e: &mut Encoder) -> Result<(), EncodeError>;
    fn encode_absent_data(e: &mut Encoder) -> Result<(), EncodeError>;
    /// The value whose label has code `code` (one of [`StateData::CODES`], or any code when
    /// [`StateData::OPEN`]), reading its data and refusing data stored under labels that lack it.
    fn decode_data(code: Code, d: &mut Decoder) -> Result<Self, DecodeError>;
    fn decode_absent_data(d: &mut Decoder) -> Result<(), DecodeError>;
    /// Records in `delta` the data that differs from `previous` to `next`: each column datum whose
    /// columns differ, and each row of a collection datum that differs.
    fn delta(previous: &Self, next: &Self, delta: &mut StateDelta) -> Result<(), EncodeError>;
}

/// A `#[store(intern = "tx")]` target: stored as an id in `strings`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be interned: the storage derive supports only the attributes child, records, history, frozen, cbor, intern, \
               flatten, state, alias and code (fields and variants), unknown (variants) and kind, code, state, index, labels, edges and named_by_address (types)",
    label = "intern needs String, Text or a newtype of either"
)]
pub trait Intern {
    fn as_str(&self) -> &str;
    fn from_string(value: String) -> Self;
}

/// A table row: a struct deriving `Stored`, or a primitive/enum element of a collection.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a storage row: the storage derive supports only the attributes child, records, history, frozen, cbor, intern, \
               flatten, state, alias and code (fields and variants), unknown (variants) and kind, code, state, index, labels, edges and named_by_address (types)",
    label = "collection elements are structs, enums or newtypes deriving Stored, or column primitives"
)]
pub trait Element: Sized {
    /// Tables nested under one row, in pre-order (the row's own table excluded).
    const TABLES: usize;
    /// Columns of the row, its key excluded.
    const COLUMNS: usize;
    fn layout_row(layout: &mut Layout);
    fn encode_row(&self, e: &mut Encoder) -> Result<(), EncodeError>;
    fn decode_row(d: &mut Decoder) -> Result<Self, DecodeError>;
}

/// Decodes an edge entry's arguments as a kind's edge, discarding it ([`Kind::ARGUMENTS`]).
pub type DecodeArguments = fn(&[u8]) -> Result<(), DecodeError>;

/// A resource kind: a struct with `#[store(kind = "...", code = "..")]`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a stored kind: a kind is a struct deriving Stored with #[store(kind = \"Name\", code = \"..\")]",
    label = "not a stored kind"
)]
pub trait Kind: Element {
    const KIND: &'static str;
    const CODE: KindCode;
    fn table_set() -> TableSet;

    /// The value loaded as resource `name` at `version`. The store keeps a resource's name (its
    /// identity row) and version beside its rows; a holder kind that carries them (the engine's
    /// `Resource<M>`, #3392 ruling D5) takes them here, and any other kind is unchanged.
    fn with_identity(self, name: &str, version: u64) -> Self {
        let _ = (name, version);
        self
    }

    /// Decodes one of this kind's edge entries' arguments ([`Event::arguments`]) as the kind's
    /// edge, discarding it: how a reader holding only the registry checks a logged document
    /// against this build (ADR 0047). `None` for a kind without edges, whose entries carry none.
    ///
    /// [`Event::arguments`]: crate::Event::arguments
    const ARGUMENTS: Option<DecodeArguments> = None;
}

/// The spec of a kind stored through a generic holder: a struct deriving `Stored` with
/// `#[store(kind = "Name", code = "..", state = S)]` (#3392 ruling D5). The holder (the engine's
/// `Resource<M>`) is the stored kind: its root row is the spec's columns, then its state `S` as
/// the field `state`, then its records, and it supplies the identity and version. The spec
/// carries what is particular to the kind: its name and code, its interning and its indexes,
/// whose `state in [...]` names the holder's state.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a kind's spec: a spec is a struct deriving Stored with #[store(kind = \"Name\", code = \"..\", state = State)]",
    label = "not a kind's spec"
)]
pub trait KindSpec: Element {
    const KIND: &'static str;
    const CODE: KindCode;
    /// The state the holder stores beside the spec.
    type State: StateData;
    /// Declares the kind's indexes on its root table: the holder calls this after laying out the
    /// spec, the state and the records.
    fn layout_indexes(layout: &mut Layout);
}

impl Intern for String {
    fn as_str(&self) -> &str {
        self
    }

    fn from_string(value: String) -> Self {
        value
    }
}

/// Implements `Columns`, `Column` and `Element` for a single-column primitive.
/// `$encode` maps `&Self` to `Result<Value, EncodeError>`; `$decode` maps a non-null `Value` to
/// `Result<Self, DecodeError>`. A trailing `then $mark` calls `layout.$mark()` on the declared column.
macro_rules! scalar {
    ($ty:ty, $column:expr, |$this:ident| $encode:expr, |$value:ident| $decode:expr $(, then $mark:ident)?) => {
        impl Columns for $ty {
            const TABLES: usize = 0;
            const COLUMNS: usize = 1;

            fn layout(layout: &mut Layout, name: &str, required: bool) {
                layout.column(name, $column, required);
                $(layout.$mark();)?
            }

            fn encode(&self, e: &mut Encoder) -> Result<(), EncodeError> {
                let $this = self;
                let value: Result<Value, EncodeError> = $encode;
                e.put(value?);
                Ok(())
            }

            fn encode_absent(e: &mut Encoder) -> Result<(), EncodeError> {
                e.put(Value::Null);
                Ok(())
            }

            fn decode(d: &mut Decoder) -> Result<Option<Self>, DecodeError> {
                match d.take()? {
                    Value::Null => Ok(None),
                    $value => {
                        let decoded: Result<Self, DecodeError> = $decode;
                        decoded.map(Some)
                    }
                }
            }

            fn decode_absent(d: &mut Decoder) -> Result<(), DecodeError> {
                match d.take()? {
                    Value::Null => Ok(()),
                    other => Err(DecodeError::unexpected("null", &other)),
                }
            }
        }

        impl Column for $ty {}

        impl KeyColumn for $ty {}

        impl Element for $ty {
            const TABLES: usize = 0;
            const COLUMNS: usize = 1;

            fn layout_row(layout: &mut Layout) {
                <Self as Columns>::layout(layout, "", true);
            }

            fn encode_row(&self, e: &mut Encoder) -> Result<(), EncodeError> {
                <Self as Columns>::encode(self, e)
            }

            fn decode_row(d: &mut Decoder) -> Result<Self, DecodeError> {
                <Self as Columns>::decode(d)?.ok_or_else(|| DecodeError::missing(""))
            }
        }
    };
}

/// Integers narrower than i64 are range-checked on decode, never truncated.
macro_rules! integer {
    ($($ty:ty),*) => {$(
        scalar!($ty, ColumnType::Integer, |this| Ok(Value::Int(i64::from(*this))), |value| match value {
            Value::Int(stored) => <$ty>::try_from(stored).map_err(|_| DecodeError::OutOfRange { column: String::new(), value: stored }),
            other => Err(DecodeError::unexpected("integer", &other)),
        });
    )*};
}

integer!(i8, i16, i32, i64, u8, u16, u32);

scalar!(
    u64,
    ColumnType::Integer,
    |this| i64::try_from(*this).map(Value::Int).map_err(|_| EncodeError::OutOfRange { column: String::new(), value: *this }),
    |value| match value {
        Value::Int(stored) => u64::try_from(stored).map_err(|_| DecodeError::OutOfRange { column: String::new(), value: stored }),
        other => Err(DecodeError::unexpected("integer", &other)),
    }
);

scalar!(bool, ColumnType::Bool, |this| Ok(Value::Int(i64::from(*this))), |value| match value {
    Value::Int(0) => Ok(false),
    Value::Int(1) => Ok(true),
    Value::Int(stored) => Err(DecodeError::OutOfRange { column: String::new(), value: stored }),
    other => Err(DecodeError::unexpected("boolean", &other)),
});

scalar!(String, ColumnType::Text, |this| Ok(Value::Text(this.clone())), |value| match value {
    Value::Text(text) => Ok(text),
    other => Err(DecodeError::unexpected("text", &other)),
});

scalar!(crate::Text, ColumnType::Text, |this| Ok(Value::Text(this.to_string())), |value| match value {
    Value::Text(text) => Ok(crate::Text::from(text)),
    other => Err(DecodeError::unexpected("text", &other)),
});

impl Intern for crate::Text {
    fn as_str(&self) -> &str {
        self
    }

    fn from_string(value: String) -> Self {
        crate::Text::from(value)
    }
}

scalar!(Vec<u8>, ColumnType::Blob, |this| Ok(Value::Blob(this.clone())), |value| match value {
    Value::Blob(bytes) => Ok(bytes),
    other => Err(DecodeError::unexpected("blob", &other)),
});

scalar!(Timestamp, ColumnType::Timestamp, |this| Ok(Value::Int(this.micros())), |value| match value {
    Value::Int(micros) => Ok(Timestamp(micros)),
    other => Err(DecodeError::unexpected("integer", &other)),
});

// Stored as microseconds, floored: a load returns the truncated time.
scalar!(DateTime<Utc>, ColumnType::Timestamp, |this| Ok(Value::Int(Timestamp::from_datetime(this).micros())), |value| match value {
    Value::Int(micros) => Timestamp(micros).to_datetime().ok_or(DecodeError::OutOfRange { column: String::new(), value: micros }),
    other => Err(DecodeError::unexpected("integer", &other)),
});

// An address (ADR 0066 §5, #3392 G1): a reference to a definitions-class kind or to anything outside
// the new store, which may not exist. Stored as its canonical text, interned, so equality is id
// equality; decoding refuses text that is not canonical. Existence is a recorded gate read at
// admission, never a foreign key.
// The column is described as an address (wire type `address`), which a condition's address shares
// the domain with but is not.
scalar!(
    Address,
    ColumnType::Interned(crate::ADDRESS_DOMAIN),
    |this| Ok(Value::Str(this.as_str().to_owned())),
    |value| match value {
        Value::Str(text) =>
            text.parse::<Address>().map_err(|error| DecodeError::Address { column: String::new(), text, reason: error.to_string() }),
        other => Err(DecodeError::unexpected("interned address", &other)),
    },
    then address
);

// A condition (ADR 0066 §4): an address, a field path, an operator and a literal, stored as its
// canonical print in the address domain, as condition addresses always were. Equality is id
// equality; decoding refuses text that is not canonical.
scalar!(flotilla_address::Condition, ColumnType::Interned(crate::ADDRESS_DOMAIN), |this| Ok(Value::Str(this.to_string())), |value| {
    match value {
        Value::Str(text) => text.parse::<flotilla_address::Condition>().map_err(|error| DecodeError::Address {
            column: String::new(),
            text,
            reason: error.to_string(),
        }),
        other => Err(DecodeError::unexpected("interned condition", &other)),
    }
});

// An untyped reference to a stored record of any kind in the new store. A reference to something
// outside it, such as an authority or an observed condition, is an `Address`.
scalar!(Identity, ColumnType::Ref, |this| Ok(Value::Ref(this.clone())), |value| match value {
    Value::Ref(identity) => Ok(identity),
    other => Err(DecodeError::unexpected("reference", &other)),
});

/// An optional column is the inner type's columns, nullable: present when the first of them is
/// non-null (a data enum's tag, say), and all null when absent.
impl<T: Column> Columns for Option<T> {
    const TABLES: usize = T::TABLES;
    const COLUMNS: usize = T::COLUMNS;

    fn layout(layout: &mut Layout, name: &str, _required: bool) {
        layout.optional(|layout| T::layout(layout, name, true));
    }

    fn encode(&self, e: &mut Encoder) -> Result<(), EncodeError> {
        match self {
            Some(value) => value.encode(e),
            None => T::encode_absent(e),
        }
    }

    fn encode_absent(e: &mut Encoder) -> Result<(), EncodeError> {
        T::encode_absent(e)
    }

    fn decode(d: &mut Decoder) -> Result<Option<Self>, DecodeError> {
        T::decode(d).map(Some)
    }

    fn decode_absent(d: &mut Decoder) -> Result<(), DecodeError> {
        T::decode_absent(d)
    }
}

impl<T: Column> Column for Option<T> {}

/// A field every build so far writes and a later one no longer has. Its column stays as it is
/// declared, required, so its table's SQL does not change; a row lacking it reads as absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MayLack<T>(pub Option<T>);

impl<T: Column> Columns for MayLack<T> {
    const TABLES: usize = T::TABLES;
    const COLUMNS: usize = {
        assert!(T::COLUMNS == 1, "a field that may be lacking is one column");
        1
    };

    fn layout(layout: &mut Layout, name: &str, required: bool) {
        T::layout(layout, name, required);
        layout.property(MAY_LACK, true.into());
    }

    fn encode(&self, e: &mut Encoder) -> Result<(), EncodeError> {
        self.0.encode(e)
    }

    fn encode_absent(e: &mut Encoder) -> Result<(), EncodeError> {
        T::encode_absent(e)
    }

    fn decode(d: &mut Decoder) -> Result<Option<Self>, DecodeError> {
        T::decode(d).map(|value| Some(MayLack(value)))
    }

    fn decode_absent(d: &mut Decoder) -> Result<(), DecodeError> {
        T::decode_absent(d)
    }
}

impl<T: Column> Column for MayLack<T> {}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};

    use super::{Columns, Element, SUPPORTED_ATTRIBUTES};
    use crate::{
        codec::{DecodeError, Decoder, EncodeError, Encoder},
        layout::Layout,
        value::{KindCode, Row, Rows, Value},
    };

    fn rows(values: Vec<Value>) -> Rows {
        Rows { tables: vec![vec![Row { key: Vec::new(), values }]], objects: Default::default() }
    }

    // Behaviour (#3320): a u64 above i64::MAX is refused with a typed error, never wrapped; a
    // negative stored value is refused on decode.
    #[test]
    fn u64_is_checked_both_ways() {
        assert_eq!(Encoder::encode(&u64::MAX), Err(EncodeError::OutOfRange { column: String::new(), value: u64::MAX }));
        let max = i64::MAX as u64;
        let encoded = Encoder::encode(&max).expect("i64::MAX fits");
        assert_eq!(Decoder::decode::<u64>(encoded), Ok(max));
        assert_eq!(Decoder::decode::<u64>(rows(vec![Value::Int(-1)])), Err(DecodeError::OutOfRange { column: String::new(), value: -1 }));
    }

    #[test]
    fn narrow_integers_and_bools_refuse_out_of_range_values() {
        assert!(matches!(Decoder::decode::<u8>(rows(vec![Value::Int(256)])), Err(DecodeError::OutOfRange { value: 256, .. })));
        assert!(matches!(Decoder::decode::<bool>(rows(vec![Value::Int(2)])), Err(DecodeError::OutOfRange { value: 2, .. })));
        assert!(matches!(Decoder::decode::<String>(rows(vec![Value::Int(2)])), Err(DecodeError::Type { expected: "text", .. })));
        assert_eq!(Decoder::decode::<String>(rows(vec![Value::Null])), Err(DecodeError::missing("")));
    }

    #[test]
    fn datetimes_store_floored_microseconds() {
        let time = DateTime::<Utc>::from_timestamp(-1, 999_999_999).expect("in range");
        let encoded = Encoder::encode(&time).expect("encode");
        assert_eq!(encoded.tables[0][0].values, [Value::Int(-1)]);
        assert_eq!(Decoder::decode::<DateTime<Utc>>(encoded), Ok(DateTime::<Utc>::from_timestamp(-1, 999_999_000).expect("in range")));
    }

    #[test]
    fn options_are_nullable_columns() {
        let mut layout = Layout::root("K", KindCode::new("k1"));
        <Option<String> as Columns>::layout(&mut layout, "note", true);
        String::layout_row(&mut layout);
        let set = layout.finish();
        assert!(set.tables[0].columns[0].nullable);
        assert_eq!(set.tables[0].columns[1].name, "value");
        assert!(!set.tables[0].columns[1].nullable);
    }

    // The diagnostic attributes must name the same closed list as the derive's refusals; both
    // spell it out because attribute arguments cannot reference a constant.
    #[test]
    fn diagnostics_and_derive_name_the_same_list() {
        let flat = SUPPORTED_ATTRIBUTES.split_whitespace().collect::<Vec<_>>().join(" ");
        let normalise = |source: &str| source.replace("\\\n", "").split_whitespace().collect::<Vec<_>>().join(" ");
        let traits = normalise(include_str!("traits.rs"));
        assert_eq!(traits.matches(&flat[flat.find("child").expect("list")..]).count(), 7, "every diagnostic names the list");
        assert!(normalise(include_str!("../../flotilla-schema-derive/src/attrs.rs")).contains(&flat));
    }
}
