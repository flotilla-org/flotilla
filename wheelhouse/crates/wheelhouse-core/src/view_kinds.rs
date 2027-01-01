//! What each kind of View is called and marked with, the agent document it
//! shows, and what it sets a workspace's variables from and is narrowed by
//! (data/views.kdl).
use std::sync::LazyLock;

use kdl::{KdlDocument, KdlNode};

use crate::variables::VariableType;

#[derive(Debug, PartialEq, Eq)]
pub struct ViewKind {
    pub name: String,
    /// What a View of it with no name of its own is called.
    pub title: Option<String>,
    /// A symbolic name, as a subject's `presentation.icon` is.
    pub icon: Option<String>,
    /// The state document of an agent's thread it shows.
    pub document: Option<String>,
    /// Whether a template slot can be one.
    pub slot: bool,
    pub sets: Vec<Output>,
    pub narrowed_by: Vec<VariableType>,
}

/// Something a person does in a View that sets a variable.
#[derive(Debug, PartialEq, Eq)]
pub struct Output {
    pub name: String,
    pub holds: VariableType,
}

static KINDS: LazyLock<Vec<ViewKind>> = LazyLock::new(|| parse(include_str!("../../../data/views.kdl")).expect("data/views.kdl is valid"));

pub fn view_kind(name: &str) -> Option<&'static ViewKind> {
    KINDS.iter().find(|kind| kind.name == name)
}

/// The kind that shows an agent thread's state document `key`.
pub fn document_kind(key: &str) -> Option<&'static ViewKind> {
    KINDS.iter().find(|kind| kind.document.as_deref() == Some(key))
}

fn parse(text: &str) -> Option<Vec<ViewKind>> {
    let document: KdlDocument = text.parse().ok()?;
    document.nodes().iter().map(parse_kind).collect()
}

fn parse_kind(node: &KdlNode) -> Option<ViewKind> {
    let argument = |node: &KdlNode| node.get(0)?.value().as_string().map(str::to_owned);
    let text = |key: &str| node.get(key).map(|entry| entry.value().as_string().map(str::to_owned));
    let optional = |key: &str| text(key).map_or(Some(None), |value| value.map(Some));
    let mut kind = ViewKind {
        name: argument(node)?,
        title: optional("title")?,
        icon: optional("icon")?,
        document: optional("document")?,
        slot: node.get("slot").map_or(Some(false), |entry| entry.value().as_bool())?,
        sets: Vec::new(),
        narrowed_by: Vec::new(),
    };
    for child in node.children().map(KdlDocument::nodes).unwrap_or_default() {
        match child.name().value() {
            "sets" => {
                let holds = VariableType::parse(child.get("type")?.value().as_string()?)?;
                kind.sets.push(Output { name: argument(child)?, holds });
            }
            "narrowed-by" => kind.narrowed_by.push(VariableType::parse(&argument(child)?)?),
            _ => return None,
        }
    }
    Some(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_say_what_they_set_and_are_narrowed_by() {
        let kinds = parse(
            r#"view "map" title="Map" icon="map" slot=true { sets "area" type="condition"; sets "mark" type="item"; narrowed-by "time-range"; }"#,
        )
        .unwrap();
        let output = |name: &str, holds| Output { name: name.into(), holds };
        assert_eq!(
            kinds,
            [ViewKind {
                name: "map".into(),
                title: Some("Map".into()),
                icon: Some("map".into()),
                document: None,
                slot: true,
                sets: vec![output("area", VariableType::Condition), output("mark", VariableType::Item)],
                narrowed_by: vec![VariableType::TimeRange],
            }]
        );
        assert_eq!(parse(r#"view "map" title="Map" icon="map" { sets "area" type="places"; }"#), None);
        assert_eq!(parse(r#"view "map" icon=3"#), None);
        assert_eq!(parse(r#"view "map" slot="yes""#), None);
    }
}
