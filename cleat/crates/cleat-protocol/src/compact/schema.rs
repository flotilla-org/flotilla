//! Just enough of CDDL (RFC 8610) to check messages against `compact.cddl`.

use std::{collections::HashMap, fmt};

use serde::{
    de::{MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer,
};

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Text(String),
    Bytes(usize),
    List(Vec<Value>),
    Map(Vec<(String, Value)>),
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AnyValue;
        impl<'de> Visitor<'de> for AnyValue {
            type Value = Value;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a value")
            }
            fn visit_unit<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_none<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_some<D: Deserializer<'de>>(self, value: D) -> Result<Value, D::Error> {
                Value::deserialize(value)
            }
            fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
                Ok(Value::Bool(value))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
                Ok(Value::Int(value.into()))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
                Ok(Value::Int(value.into()))
            }
            fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
                Ok(Value::Float(value))
            }
            fn visit_str<E>(self, value: &str) -> Result<Value, E> {
                Ok(Value::Text(value.into()))
            }
            fn visit_bytes<E>(self, value: &[u8]) -> Result<Value, E> {
                Ok(Value::Bytes(value.len()))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
                let mut list = Vec::new();
                while let Some(value) = seq.next_element()? {
                    list.push(value);
                }
                Ok(Value::List(list))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Value::Map(entries))
            }
        }
        deserializer.deserialize_any(AnyValue)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Occurs {
    Once,
    Maybe,
    Any,
    Some,
}

#[derive(Debug)]
enum Type {
    Either(Vec<Type>),
    Name(String),
    Text(String),
    List(Vec<(Occurs, Type)>),
    Map(Vec<(Occurs, String, Type)>),
}

pub struct Schema(HashMap<String, Type>);

struct Parser(std::iter::Peekable<std::vec::IntoIter<String>>);

/// Names, text in its quotes, and single marks.
fn tokens(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim_start();
        while let Some(first) = rest.chars().next().filter(|first| *first != ';') {
            let len = if first == '"' {
                rest[1..].find('"').expect("the text ends on its line") + 2
            } else {
                rest.find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len()).max(1)
            };
            tokens.push(rest[..len].into());
            rest = rest[len..].trim_start();
        }
    }
    tokens
}

impl Parser {
    fn next(&mut self) -> String {
        self.0.next().expect("the schema goes on")
    }

    fn take(&mut self, mark: &str) -> bool {
        self.0.next_if(|token| token == mark).is_some()
    }

    fn expect(&mut self, mark: &str) {
        assert_eq!(self.next(), mark);
    }

    fn occurs(&mut self) -> Occurs {
        [("?", Occurs::Maybe), ("*", Occurs::Any), ("+", Occurs::Some)]
            .into_iter()
            .find_map(|(mark, occurs)| self.take(mark).then_some(occurs))
            .unwrap_or(Occurs::Once)
    }

    fn either(&mut self) -> Type {
        let mut types = vec![self.one()];
        while self.take("/") {
            types.push(self.one());
        }
        Type::Either(types)
    }

    fn one(&mut self) -> Type {
        if self.take("[") {
            let mut items = Vec::new();
            while !self.take("]") {
                items.push((self.occurs(), self.either()));
                self.take(",");
            }
            return Type::List(items);
        }
        if self.take("{") {
            let mut entries = Vec::new();
            while !self.take("}") {
                let (occurs, key) = (self.occurs(), self.next());
                self.expect(":");
                entries.push((occurs, key, self.either()));
                self.take(",");
            }
            return Type::Map(entries);
        }
        let token = self.next();
        match token.strip_prefix('"') {
            Some(text) => Type::Text(text.trim_end_matches('"').into()),
            None => Type::Name(token),
        }
    }
}

impl Schema {
    pub fn parse(text: &str) -> Self {
        let mut parser = Parser(tokens(text).into_iter().peekable());
        let mut rules = HashMap::new();
        while let Some(name) = parser.0.next() {
            parser.expect("=");
            let rule = parser.either();
            assert!(rules.insert(name.clone(), rule).is_none(), "{name} is defined twice");
        }
        Self(rules)
    }

    pub fn check(&self, rule: &str, value: &Value) -> Result<(), String> {
        self.name(rule, value)
    }

    /// The `type`s of the messages that `rule` is a choice of.
    pub fn types(&self, rule: &str) -> Vec<String> {
        let Type::Either(messages) = &self.0[rule] else { panic!("{rule} is not a choice") };
        let kind = |message: &Type| {
            let Type::Name(name) = message else { panic!("{rule} has a message without a name") };
            let Type::Either(one) = &self.0[name] else { unreachable!("every rule is a choice") };
            let [Type::Map(entries)] = &one[..] else { panic!("{name} is not a map") };
            let (_, _, Type::Either(kind)) = &entries[0] else { unreachable!("every entry is a choice") };
            let [Type::Text(kind)] = &kind[..] else { panic!("{name} does not start with its type") };
            kind.clone()
        };
        messages.iter().map(kind).collect()
    }

    fn name(&self, name: &str, value: &Value) -> Result<(), String> {
        let fits = match name {
            "any" => true,
            "null" => *value == Value::Null,
            "bool" => matches!(value, Value::Bool(_)),
            "false" => *value == Value::Bool(false),
            "uint" => matches!(value, Value::Int(number) if *number >= 0),
            "int" => matches!(value, Value::Int(_)),
            "float" => matches!(value, Value::Float(_)),
            "tstr" => matches!(value, Value::Text(_)),
            "bstr" => matches!(value, Value::Bytes(_)),
            _ => {
                let rule = self.0.get(name).unwrap_or_else(|| panic!("no rule is called {name}"));
                return self.fits(rule, value).map_err(|err| format!("{name}: {err}"));
            }
        };
        fits.then_some(()).ok_or_else(|| format!("{value:?} is not {name}"))
    }

    fn fits(&self, of: &Type, value: &Value) -> Result<(), String> {
        match (of, value) {
            (Type::Either(types), _) => {
                let mut errors = Vec::new();
                for of in types {
                    match self.fits(of, value) {
                        Ok(()) => return Ok(()),
                        Err(err) => errors.push(err),
                    }
                }
                Err(errors.join("; or "))
            }
            (Type::Name(name), _) => self.name(name, value),
            (Type::Text(text), Value::Text(value)) if text == value => Ok(()),
            (Type::List(items), Value::List(values)) => {
                let mut values = values.iter().peekable();
                for (occurs, of) in items {
                    match occurs {
                        Occurs::Once => self.fits(of, values.next().ok_or("a list ends early")?)?,
                        Occurs::Maybe => values.next().map_or(Ok(()), |value| self.fits(of, value))?,
                        Occurs::Any | Occurs::Some => {
                            if *occurs == Occurs::Some && values.peek().is_none() {
                                return Err("a list is empty".into());
                            }
                            values.by_ref().try_for_each(|value| self.fits(of, value))?;
                        }
                    }
                }
                values.next().map_or(Ok(()), |value| Err(format!("{value:?} is one too many")))
            }
            (Type::Map(entries), Value::Map(values)) => {
                for (occurs, key, of) in entries {
                    match values.iter().find(|(name, _)| name == key) {
                        Some((_, value)) => self.fits(of, value).map_err(|err| format!("{key}: {err}"))?,
                        None if *occurs == Occurs::Maybe => {}
                        None => return Err(format!("{key} is missing")),
                    }
                }
                // Stricter than a reader: what is written must be in the schema.
                match values.iter().find(|(name, _)| !entries.iter().any(|(_, key, _)| key == name)) {
                    Some((name, _)) => Err(format!("{name} is not in the schema")),
                    None => Ok(()),
                }
            }
            _ => Err(format!("{value:?} is not {of:?}")),
        }
    }
}
