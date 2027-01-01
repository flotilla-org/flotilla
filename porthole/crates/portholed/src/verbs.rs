//! The verbs portholed serves: reading a surface's elements, and acting on one.
//!
//! A surface is `surface:<id>`. One of its elements is `surface:<id>/element:<which>`, where
//! `<which>` is a ref from `surface.tree` or a selector that must match exactly one,
//! percent-encoded as any address value is.
use std::{collections::BTreeSet, sync::Arc};

use async_trait::async_trait;
use porthole_core::{
    ErrorCode, SurfaceId,
    agent_policy::ActionClass,
    element::{ElementAction, ElementTarget, Stopped},
    element_pipeline::ElementPipeline,
};
use rigging_verbs_serve::{
    Address, Call, Catalog, Columns, Entry, Failure, Kind, NativeVerb, Presentation, Service, SubjectTables, Verb, VerbEffect, VerbRegistry,
};
use serde::Deserialize;
use serde_json::{Value, json};

const SURFACE: &str = "surface";
const ELEMENT: &str = "element";

pub struct Porthole;

impl Service for Porthole {
    /// The route has asked what the agent may do before a verb runs.
    type Caller = ();
    type Terms = ();
    type Address = Address;

    fn address(text: &str) -> Result<Address, String> {
        let address: Address = text.parse().map_err(|error: rigging_address::Error| error.to_string())?;
        let segments = address.segments();
        let kinds: Vec<_> = segments.iter().map(|segment| segment.kind().as_str()).collect();
        if address.about().is_some() || !matches!(kinds[..], [SURFACE] | [SURFACE, ELEMENT]) {
            return Err("an address here is surface:<id> or surface:<id>/element:<ref or encoded selector>".into());
        }
        Ok(address)
    }

    fn kind(address: &Address) -> Kind<'_> {
        address.kind()
    }
}

/// The surface an address is of or under.
pub fn surface(address: &Address) -> SurfaceId {
    SurfaceId::from(address.segments()[0].value())
}

/// What an agent must be allowed on a surface to run `entry` there. An action also answers with
/// what it found, so it asks for both at once rather than for a second approval.
pub fn needs(entry: &Entry<Porthole>) -> &'static [ActionClass] {
    match entry.declaration.effect {
        VerbEffect::Read => &[ActionClass::Observe],
        VerbEffect::Write | VerbEffect::Destructive => &[ActionClass::Observe, ActionClass::Drive],
    }
}

/// Neither kind has a table yet, so no verb may say `when` or `confirm` of a column.
struct NoTables;

impl SubjectTables for NoTables {
    fn columns(&self, kind: Kind<'static>) -> Option<Columns> {
        Some(Columns {
            table: kind.as_str().into(),
            columns: BTreeSet::new(),
            listed: BTreeSet::new(),
        })
    }

    fn check_pick(&self, _: Kind<'static>, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Verb, Deserialize)]
#[verb(name = "surface.tree", subject = "surface", effect = "read", idempotent, service = Porthole)]
struct Tree {}

#[derive(Verb, Deserialize)]
#[verb(name = "element.press", subject = "element", effect = "write", service = Porthole)]
struct Press {
    /// A selector for what should be there once it has worked, such as static_text[name='Saved'].
    expect: Option<String>,
}

#[derive(Verb, Deserialize)]
#[verb(name = "element.set", subject = "element", effect = "write", idempotent, service = Porthole)]
struct Set {
    /// The whole new value; what was there is replaced.
    #[param(text)]
    value: String,
    /// A selector for what should be there once it has worked, such as static_text[name='Saved'].
    expect: Option<String>,
}

#[derive(Verb, Deserialize)]
#[verb(name = "element.focus", subject = "element", effect = "write", idempotent, service = Porthole)]
struct Focus {
    /// A selector for what should be there once it has worked, such as static_text[name='Saved'].
    expect: Option<String>,
}

struct Trees(Arc<ElementPipeline>);

#[async_trait]
impl NativeVerb for Trees {
    type Params = Tree;

    async fn run(&self, call: Call<'_, Porthole>, _: &Tree) -> Result<Option<Value>, Failure> {
        let tree = self.0.tree(&surface(&call.subjects[0].address)).await.map_err(failure)?;
        Ok(Some(json!(tree)))
    }
}

struct Presses(Arc<ElementPipeline>);

#[async_trait]
impl NativeVerb for Presses {
    type Params = Press;

    async fn run(&self, call: Call<'_, Porthole>, params: &Press) -> Result<Option<Value>, Failure> {
        act(&self.0, call, ElementAction::Press, params.expect.as_deref()).await
    }
}

struct Sets(Arc<ElementPipeline>);

#[async_trait]
impl NativeVerb for Sets {
    type Params = Set;

    async fn run(&self, call: Call<'_, Porthole>, params: &Set) -> Result<Option<Value>, Failure> {
        let action = ElementAction::Set {
            value: params.value.clone(),
        };
        act(&self.0, call, action, params.expect.as_deref()).await
    }
}

struct Focuses(Arc<ElementPipeline>);

#[async_trait]
impl NativeVerb for Focuses {
    type Params = Focus;

    async fn run(&self, call: Call<'_, Porthole>, params: &Focus) -> Result<Option<Value>, Failure> {
        act(&self.0, call, ElementAction::Focus, params.expect.as_deref()).await
    }
}

async fn act(
    elements: &ElementPipeline,
    call: Call<'_, Porthole>,
    action: ElementAction,
    expect: Option<&str>,
) -> Result<Option<Value>, Failure> {
    let address = &call.subjects[0].address;
    let target = ElementTarget::from(address.name());
    let acted = elements.act(&surface(address), &target, &action, expect).await.map_err(failure)?;
    let mut answer = json!({ "delivery": acted.delivery });
    if let Some(state) = acted.state {
        answer["state"] = json!(state);
    }
    Ok(Some(answer))
}

/// Nothing was done in any of these; an action that may have been done is an answer, not a
/// failure. Only a fault of porthole's own is `failed`.
fn failure(stopped: Stopped) -> Failure {
    match stopped {
        Stopped::Refused(refusal) => Failure::RefusedWith {
            detail: json!(refusal),
            reason: refusal.reason,
        },
        Stopped::Failed(error) if error.code == ErrorCode::InternalError => Failure::Failed(error.message),
        Stopped::Failed(error) => {
            let mut detail = json!({ "code": error.code });
            if let Some(details) = error.details {
                detail["details"] = details;
            }
            Failure::RefusedWith {
                reason: error.message,
                detail,
            }
        }
    }
}

pub fn catalog(elements: &Arc<ElementPipeline>) -> Catalog<Porthole> {
    let mut registry = VerbRegistry::new();
    let registered = registry
        .register(Trees(elements.clone()))
        .and_then(|()| registry.register(Presses(elements.clone())))
        .and_then(|()| registry.register(Sets(elements.clone())))
        .and_then(|()| registry.register(Focuses(elements.clone())))
        .and_then(|()| {
            let help = |verb: &str, help: &str| Presentation {
                help: Some(help.into()),
                ..Presentation::new(verb)
            };
            registry.present([
                help(
                    "surface.tree",
                    "Read every element of a window: its ref, parent, role, name, value, state and place, and a selector that finds it",
                ),
                help(
                    "element.press",
                    "Press a button, tab, row, checkbox or menu item, without moving the pointer or bringing the window forward",
                ),
                help("element.set", "Replace the value of a text field or other control"),
                help(
                    "element.focus",
                    "Give an element the keyboard focus within its window; on Windows that brings the window forward",
                ),
            ])
        });
    registered.expect("each verb is registered and presented once");
    Catalog::new(registry, &NoTables).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_element_is_named_by_ref_or_by_an_encoded_selector() {
        let address = Porthole::address("surface:surf_1/element:button%5Bname%3D%27Save%20as%2F50%25%27%5D").unwrap();
        assert_eq!(address.name(), "button[name='Save as/50%']");
        assert_eq!(surface(&address).as_str(), "surf_1");
        assert_eq!(Porthole::address("surface:surf_1/element:e7").unwrap().name(), "e7");
        for wrong in [
            "surf_1",
            "surface:a/element:button[name='Save']",
            "element:e7",
            "surface:a/surface:b",
            "surface:a/element:",
            "window:a/element:e7",
        ] {
            assert!(Porthole::address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn every_verb_passes_its_load_check() {
        let adapter = Arc::new(porthole_core::in_memory::InMemoryAdapter::new());
        let elements = Arc::new(ElementPipeline::new(adapter, porthole_core::handle::HandleStore::new()));
        let catalog = catalog(&elements);
        let broken: Vec<_> = catalog.entries().filter_map(|entry| entry.broken.as_ref()).collect();
        assert!(broken.is_empty(), "{broken:?}");
    }
}
