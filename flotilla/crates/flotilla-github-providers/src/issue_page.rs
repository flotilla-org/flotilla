//! A page of issues, holding of each only what an [`Issue`](flotilla_protocol::Issue) is made from.
use std::{collections::BTreeMap, fmt};

use chrono::{DateTime, Utc};
use flotilla_issue_tracker::match_fields;
use flotilla_provider_runtime::reply_field::{Field, Text};
use serde::{
    de::{value::MapAccessDeserializer, DeserializeSeed, Error, IgnoredAny, IntoDeserializer, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::{Map, Value};

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct RestIssue<'a> {
    pub(crate) number: Field<i64>,
    #[serde(borrow)]
    pub(crate) title: Field<Text<'a>>,
    #[serde(borrow)]
    pub(crate) body: Field<Text<'a>>,
    #[serde(borrow)]
    pub(crate) state: Field<Text<'a>>,
    #[serde(borrow)]
    pub(crate) labels: Field<Vec<Field<Label<'a>>>>,
    #[serde(borrow)]
    pub(crate) assignees: Field<Vec<Field<Assignee<'a>>>>,
    #[serde(borrow)]
    updated_at: Field<Text<'a>>,
    /// Present where the issue is a pull request.
    pub(crate) pull_request: Field<IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Label<'a> {
    #[serde(borrow)]
    pub(crate) name: Field<Text<'a>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Assignee<'a> {
    #[serde(borrow)]
    pub(crate) login: Field<Text<'a>>,
}

impl RestIssue<'_> {
    pub(crate) fn updated_at(&self) -> Option<DateTime<Utc>> {
        self.updated_at.as_deref()?.parse().ok()
    }
}

#[derive(Default)]
pub(crate) struct IssuePage<'a> {
    /// The issues that match. None where the reply has no list of them.
    pub(crate) items: Option<Vec<RestIssue<'a>>>,
    pub(crate) total_count: Field<u32>,
}

type Selectors = BTreeMap<String, Vec<String>>;

/// Reads a list of issues, or a search's reply around one, keeping those whose fields match.
pub(crate) fn read_page<'a>(body: &'a str, selectors: &Selectors) -> Result<IssuePage<'a>, String> {
    let mut deserializer = serde_json::Deserializer::from_str(body);
    let page = PageSeed(selectors).deserialize(&mut deserializer).map_err(|error| error.to_string())?;
    deserializer.end().map_err(|error| error.to_string())?;
    Ok(page)
}

struct PageSeed<'q>(&'q Selectors);

impl<'de> DeserializeSeed<'de> for PageSeed<'_> {
    type Value = IssuePage<'de>;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for PageSeed<'_> {
    type Value = IssuePage<'de>;
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a list of issues")
    }
    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        Ok(IssuePage::default())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let mut items = Vec::new();
        while let Some(issue) = seq.next_element_seed(IssueSeed(self.0))? {
            items.extend(issue);
        }
        Ok(IssuePage { items: Some(items), total_count: Field::Absent })
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut page = IssuePage::default();
        while let Some(key) = map.next_key::<Text>()? {
            match &*key {
                "items" => page.items = map.next_value_seed(PageSeed(self.0))?.items,
                "total_count" => page.total_count = map.next_value()?,
                _ => drop(map.next_value::<IgnoredAny>()?),
            }
        }
        Ok(page)
    }
}

/// Reads one issue; none where it does not match.
struct IssueSeed<'q>(&'q Selectors);

impl<'de> DeserializeSeed<'de> for IssueSeed<'_> {
    type Value = Option<RestIssue<'de>>;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for IssueSeed<'_> {
    type Value = Option<RestIssue<'de>>;
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an issue")
    }
    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        let mut selected = Map::new();
        let fields = Selecting { map, selectors: self.0, field: None, selected: &mut selected };
        let issue = RestIssue::deserialize(MapAccessDeserializer::new(fields))?;
        Ok(match_fields::matches(&Value::Object(selected), self.0).then_some(issue))
    }
}

/// An issue's fields on their way to a [`RestIssue`], with a copy taken of those a selector names,
/// which may be any GitHub has.
struct Selecting<'q, M> {
    map: M,
    selectors: &'q Selectors,
    /// The field being read, if a selector names it.
    field: Option<String>,
    selected: &'q mut Map<String, Value>,
}

impl<'de, M: MapAccess<'de>> MapAccess<'de> for Selecting<'_, M> {
    type Error = M::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error> {
        let Some(key) = self.map.next_key::<Text>()? else { return Ok(None) };
        self.field = self.selectors.contains_key(&*key).then(|| key.to_string());
        seed.deserialize((*key).into_deserializer()).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Self::Error> {
        let Some(field) = self.field.take() else { return self.map.next_value_seed(seed) };
        let value: Value = self.map.next_value()?;
        let read = seed.deserialize(value.clone()).map_err(Error::custom)?;
        self.selected.insert(field, value);
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: a selector may name a field that is read, or any other the reply has, and what is
    // read of the issues that match is the same as without it.
    #[test]
    fn a_selector_reads_any_field_and_changes_no_other() {
        let list = r#"[{"number": 1, "title": "One", "labels": [{"name": "bug"}], "milestone": {"title": "Next"}, "unread": {"a": [1]}},
            {"number": 2, "title": "Two", "labels": [{"name": "docs"}], "milestone": null}, null]"#;
        let search = format!(r#"{{"total_count": 9, "incomplete_results": false, "items": {list}}}"#);
        for (field, value, matching) in
            [("labels", "bug", vec![1]), ("milestone", "Next", vec![1]), ("title", "Two", vec![2]), ("absent", "x", vec![])]
        {
            let selectors = Selectors::from([(field.into(), vec![value.into()])]);
            for body in [list, &search] {
                let read = |selectors| read_page(body, selectors).expect("page").items.expect("issues");
                let selected = read(&selectors);
                assert_eq!(selected.iter().filter_map(|issue| issue.number.get().copied()).collect::<Vec<_>>(), matching, "{field}");
                let every = read(&Selectors::new());
                for issue in &selected {
                    let same = every.iter().find(|other| other.number == issue.number).expect("the issue unselected");
                    assert_eq!(issue.title, same.title);
                    assert_eq!(
                        issue.labels.values().map(|label| &label.name).collect::<Vec<_>>(),
                        same.labels.values().map(|label| &label.name).collect::<Vec<_>>()
                    );
                }
            }
        }
        assert_eq!(read_page(&search, &Selectors::new()).expect("page").total_count, Field::Value(9));
        assert!(read_page(r#"{"message": "no"}"#, &Selectors::new()).expect("an object").items.is_none());
        assert!(read_page("[{}] trailing", &Selectors::new()).is_err());
    }
}
