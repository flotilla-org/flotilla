//! The verb route's types as a command holds them. `rigging-verbs` depends on no crate of ours, so
//! its types cannot derive `Shaped`; these say the same on the wire and turn into them. A field
//! added there does not compile here until it is carried.
use rigging_verbs::wire;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct Invocation {
    pub invocation: String,
    pub subjects: Vec<String>,
    #[serde(default)]
    pub params: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct Invoked {
    pub invocation: String,
    pub outcomes: Vec<Outcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub renamed: Vec<Renamed>,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct Renamed {
    pub kind: String,
    pub name: String,
    pub now: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Done,
    NotApplicable,
    Refused,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, flotilla_schema::Shaped)]
#[shape(serde)]
pub struct Outcome {
    pub subject: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

/// Each type from the other, field by field.
macro_rules! both_ways {
    ($name:ident { $($field:ident $(: $convert:expr)?),* }) => {
        both_ways!(@one wire::$name, $name { $($field $(: $convert)?),* });
        both_ways!(@one $name, wire::$name { $($field $(: $convert)?),* });
    };
    (@one $from:path, $to:path { $($field:ident $(: $convert:expr)?),* }) => {
        impl From<$from> for $to {
            fn from(value: $from) -> Self {
                let $from { $($field),* } = value;
                $($(let $field = $convert($field);)?)*
                Self { $($field),* }
            }
        }
    };
}
both_ways!(Invocation { invocation, subjects, params });
both_ways!(Invoked { invocation, outcomes: each, renamed: each });
both_ways!(Renamed { kind, name, now });
both_ways!(Outcome { subject, status: Into::into, condition, reason, error, result, detail });

fn each<A, B: From<A>>(all: Vec<A>) -> Vec<B> {
    all.into_iter().map(B::from).collect()
}

macro_rules! statuses {
    ($($name:ident),*) => {
        impl From<wire::Status> for Status {
            fn from(status: wire::Status) -> Self {
                match status { $(wire::Status::$name => Self::$name),* }
            }
        }
        impl From<Status> for wire::Status {
            fn from(status: Status) -> Self {
                match status { $(Status::$name => Self::$name),* }
            }
        }
    };
}
statuses!(Done, NotApplicable, Refused, Failed);

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use serde::{de::DeserializeOwned, Serialize};
    use serde_json::json;

    use super::*;

    // Contract: a command's form of a verb's type and the route's own are the same on the wire, and
    // make the same of each field left out, null or of another type.
    #[test]
    fn a_command_holds_what_the_verb_route_says() {
        fn same<Ours, Theirs>(value: Value)
        where
            Ours: Serialize + DeserializeOwned + From<Theirs> + PartialEq + Debug,
            Theirs: Serialize + DeserializeOwned + From<Ours> + PartialEq + Debug,
        {
            let compare = |value: &Value| {
                let (ours, theirs) = (Ours::deserialize(value), Theirs::deserialize(value));
                assert_eq!(ours.is_ok(), theirs.is_ok(), "{value}");
                let (Ok(ours), Ok(theirs)) = (ours, theirs) else { return false };
                assert_eq!(serde_json::to_string(&ours).expect("ours"), serde_json::to_string(&theirs).expect("theirs"));
                let turned = Theirs::from(ours);
                assert_eq!(turned, theirs);
                assert_eq!(Ours::from(theirs), Ours::deserialize(value).expect("read before"));
                true
            };
            assert!(compare(&value), "{value}");
            for name in value.as_object().expect("a record").keys().map(String::as_str).chain(["unknown"]) {
                for given in [None, Some(Value::Null), Some(json!(true)), Some(json!([1]))] {
                    let mut value = value.clone();
                    let fields = value.as_object_mut().expect("a record");
                    fields.remove(name);
                    fields.extend(given.map(|given| (name.to_owned(), given)));
                    compare(&value);
                }
            }
        }
        let outcome = |status: &str| json!({"subject": "host:feta", "status": status, "condition": "c", "reason": "r", "error": "e", "result": {"a": [1]}, "detail": {"code": "x"}});
        for status in ["done", "not_applicable", "refused", "failed"] {
            same::<Outcome, wire::Outcome>(outcome(status));
        }
        same::<Outcome, wire::Outcome>(json!({"subject": "", "status": "done"}));
        same::<Invoked, wire::Invoked>(json!({"invocation": "i", "outcomes": [outcome("done"), {"subject": "s", "status": "failed"}]}));
        same::<Invocation, wire::Invocation>(json!({"invocation": "i", "subjects": ["host:feta"], "params": {"to": "x"}}));
    }
}
