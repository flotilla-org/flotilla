//! Fields of a forge's JSON reply, for types that hold only what is read from it.
use std::{borrow::Cow, fmt, marker::PhantomData, ops::Deref};

use serde::{
    de::{
        value::{BorrowedStrDeserializer, MapAccessDeserializer, SeqAccessDeserializer},
        Error, IgnoredAny, IntoDeserializer, MapAccess, SeqAccess, Visitor,
    },
    Deserialize, Deserializer,
};

/// One field, whatever the forge put there: a value of another type is that field's loss and not
/// the whole reply's. A struct of these takes `#[serde(default)]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Field<T> {
    Absent,
    Null,
    /// Of another type than the one read here.
    Other,
    Value(T),
}

impl<T> Default for Field<T> {
    fn default() -> Self {
        Self::Absent
    }
}

impl<T> Field<T> {
    pub fn get(&self) -> Option<&T> {
        match self {
            Self::Value(value) => Some(value),
            _ => None,
        }
    }

    pub fn into_value(self) -> Option<T> {
        match self {
            Self::Value(value) => Some(value),
            _ => None,
        }
    }

    /// The field, leaving it absent.
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    pub fn is_present(&self) -> bool {
        !matches!(self, Self::Absent)
    }
}

impl<T: Deref> Field<T> {
    pub fn as_deref(&self) -> Option<&T::Target> {
        self.get().map(Deref::deref)
    }
}

impl<T> Field<Vec<Field<T>>> {
    /// The values of a list, without its nulls; none where there is no list.
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &T> {
        self.get().into_iter().flatten().filter_map(Field::get)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Field<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(FieldVisitor(PhantomData))
    }
}

struct FieldVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> FieldVisitor<T> {
    fn scalar<E: Error, D: Deserializer<'de, Error = E>>(value: D) -> Result<Field<T>, E> {
        Ok(T::deserialize(value).map_or(Field::Other, Field::Value))
    }
}

impl<'de, T: Deserialize<'de>> Visitor<'de> for FieldVisitor<T> {
    type Value = Field<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }
    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        Ok(Field::Null)
    }
    fn visit_bool<E: Error>(self, value: bool) -> Result<Self::Value, E> {
        Self::scalar(value.into_deserializer())
    }
    fn visit_i64<E: Error>(self, value: i64) -> Result<Self::Value, E> {
        Self::scalar(value.into_deserializer())
    }
    fn visit_u64<E: Error>(self, value: u64) -> Result<Self::Value, E> {
        Self::scalar(value.into_deserializer())
    }
    fn visit_f64<E: Error>(self, value: f64) -> Result<Self::Value, E> {
        Self::scalar(value.into_deserializer())
    }
    fn visit_borrowed_str<E: Error>(self, value: &'de str) -> Result<Self::Value, E> {
        Self::scalar(BorrowedStrDeserializer::new(value))
    }
    fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
        Self::scalar(value.into_deserializer())
    }
    // A type that wants no list or map refuses it before reading any of it, and what is left is
    // read past here. Broken JSON fails again there, and so fails the whole reply.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let field = Self::scalar(SeqAccessDeserializer::new(&mut seq))?;
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(field)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let field = Self::scalar(MapAccessDeserializer::new(&mut map))?;
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(field)
    }
}

/// A string, borrowed from the reply unless it is written there with escapes. A field of it takes
/// `#[serde(borrow)]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text<'a>(pub Cow<'a, str>);

impl Deref for Text<'_> {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<Text<'_>> for String {
    fn from(text: Text<'_>) -> Self {
        text.0.into_owned()
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for Text<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TextVisitor;
        impl<'de> Visitor<'de> for TextVisitor {
            type Value = Text<'de>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a string")
            }
            fn visit_borrowed_str<E: Error>(self, value: &'de str) -> Result<Self::Value, E> {
                Ok(Text(Cow::Borrowed(value)))
            }
            fn visit_str<E: Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(Text(Cow::Owned(value.to_owned())))
            }
            fn visit_string<E: Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(Text(Cow::Owned(value)))
            }
        }
        deserializer.deserialize_str(TextVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq, Deserialize)]
    #[serde(default)]
    struct Item<'a> {
        #[serde(borrow)]
        title: Field<Text<'a>>,
        number: Field<i64>,
        labels: Field<Vec<Field<String>>>,
        head: Field<Box<Item<'a>>>,
    }

    // Behaviour: every kind of JSON value in every kind of field leaves the fields after it
    // readable, and says whether it was absent, null, of another type or a value.
    #[test]
    fn a_field_of_another_type_is_lost_alone() {
        let values =
            ["null", "true", "-3", "4", "1.5", "\"text\"", "\"a\\nb\"", "[]", "[\"a\", null, {\"b\": [1]}]", "{\"title\": {\"c\": []}}"];
        for name in ["title", "number", "labels", "head"] {
            for value in values {
                let raw = format!("[{{\"{name}\": {value}, \"unread\": {value}, \"after\": 1}}, {{\"number\": 7}}]");
                let items: Vec<Field<Item>> = serde_json::from_str(&raw).expect("JSON");
                assert_eq!(items[1].get().expect("item").number, Field::Value(7), "{raw}");
                let item = items[0].get().expect("item");
                let present = [item.title.is_present(), item.number.is_present(), item.labels.is_present(), item.head.is_present()];
                assert_eq!(present.iter().filter(|present| **present).count(), 1, "{raw}");
                assert_eq!(item.title.is_null() || item.number.is_null() || item.labels.is_null() || item.head.is_null(), value == "null");
            }
        }
    }

    #[test]
    fn text_is_borrowed_unless_it_is_escaped() {
        let item: Item = serde_json::from_str(r#"{"title": "plain", "labels": ["a", null, 3, "b"]}"#).expect("JSON");
        assert!(matches!(item.title, Field::Value(Text(Cow::Borrowed("plain")))));
        assert_eq!(item.labels.values().collect::<Vec<_>>(), ["a", "b"]);
        let escaped: Item = serde_json::from_str(r#"{"title": "two\nlines"}"#).expect("JSON");
        assert_eq!(escaped.title.as_deref(), Some("two\nlines"));
    }

    #[test]
    fn broken_json_is_not_a_field_of_another_type() {
        for raw in ["{\"title\": [1, }", "{\"head\": {\"title\": \"cut", "{\"labels\": [\"a\" \"b\"]}", "{\"number\": {\"a\" 1}}"] {
            assert!(serde_json::from_str::<Item>(raw).is_err(), "{raw}");
        }
    }
}
