//! Everything a Wheelhouse page runs in wasm, as one module: the sidebar core
//! (docs/design/change-stream.md), a fleet's tables on one connection
//! ([`Page`]), binnacle's grid and a crew's conversation. The TypeScript types are generated from
//! `types` and the views' own.
use tsify::{Ts, Tsify};
use wasm_bindgen::prelude::*;
use wheelhouse_core::{
    sidebar::LevelMenuItem as CoreLevelMenuItem, stream::SubscriptionId, MetadataPatch, PlacementKey, Sidebar, WorkspaceId,
};

/// binnacle's own exports, which binnacle/web finds in this module.
pub use binnacle_wasm;
/// Fearnought's, which fearnought/web's component is given.
pub use fearnought_wasm::Conversation;

pub mod arrangement;
pub mod conversation;
pub mod fleet;
pub mod hub;
pub mod inbox;
pub mod message;
mod page;
mod settings;
pub mod types;
pub use page::Page;
pub use settings::Settings;
use types::{Delta, Intent, LevelMenuItem, Receipt, View};

#[cfg(test)]
mod tests;

#[wasm_bindgen]
pub struct Core {
    sidebar: Sidebar,
    /// The level menu levelMenu last read.
    level_menu: Vec<CoreLevelMenuItem>,
}

fn error(message: impl ToString) -> JsError {
    JsError::new(&message.to_string())
}

/// Facts from a stream's JSON lines, one metadata patch a line.
pub fn patches(jsonl: &str) -> Result<Vec<MetadataPatch>, String> {
    jsonl.lines().filter(|line| !line.trim().is_empty()).map(|line| serde_json::from_str(line).map_err(|e| e.to_string())).collect()
}

#[wasm_bindgen]
impl Core {
    /// A sidebar configured with a template catalog (KDL).
    #[wasm_bindgen(constructor)]
    pub fn new(config_kdl: &str) -> Result<Core, JsError> {
        Ok(Self { sidebar: Sidebar::new(config_kdl).map_err(error)?, level_menu: vec![] })
    }

    /// Apply a batch of patches from `provider` (a subscription ID), as JSON
    /// lines. Time is monotonic milliseconds, supplied by the page.
    pub fn apply(&mut self, now_ms: f64, provider: &str, jsonl: &str) -> Result<(), JsError> {
        self.sidebar.apply(now_ms as u64, provider, patches(jsonl).map_err(error)?).map_err(error)
    }

    pub fn tick(&mut self, now_ms: f64) {
        self.sidebar.tick(now_ms as u64);
    }

    /// Mark a provider's facts stale (its connection dropped) or fresh.
    pub fn set_provider_stale(&mut self, provider: &str, stale: bool) {
        self.sidebar.set_provider_stale(provider, stale);
    }

    /// Follow the sidebar's changes; the first poll gives everything.
    pub fn subscribe(&mut self) -> u32 {
        self.sidebar.subscribe().0 as u32
    }

    pub fn unsubscribe(&mut self, subscription: u32) -> bool {
        self.sidebar.unsubscribe(SubscriptionId(subscription.into()))
    }

    /// Whether a poll may have something; it builds nothing. False means
    /// only that there is nothing to deliver: an unknown subscription (never
    /// given, or unsubscribed) throws.
    #[wasm_bindgen(js_name = changedSince)]
    pub fn changed_since(&self, subscription: u32) -> Result<bool, JsError> {
        self.sidebar.changed_since(SubscriptionId(subscription.into())).map_err(error)
    }

    /// What changed since this subscription's last delta, or nothing when
    /// there is nothing to deliver. An unknown subscription (never given, or
    /// unsubscribed) throws.
    pub fn poll(&mut self, subscription: u32) -> Result<Option<Ts<Delta>>, JsError> {
        let delta = self.sidebar.poll(SubscriptionId(subscription.into())).map_err(error)?;
        Ok(delta.as_ref().map(|delta| Delta::from(delta).into_ts()).transpose()?)
    }

    /// Apply an intent. Its effects are the page's to carry out.
    #[wasm_bindgen(js_name = applyIntent)]
    pub fn apply_intent(&mut self, intent: Ts<Intent>) -> Result<Ts<Receipt>, JsError> {
        let intent = intent.to_rust()?.read().map_err(error)?;
        Ok(Receipt::from(self.sidebar.apply_intent(intent)).into_ts()?)
    }

    /// The view menu of the level under the node with `key` (a key a delta
    /// gave; empty: the top level): Show filters, then orders.
    /// Its items stay choosable until the next call.
    #[wasm_bindgen(js_name = levelMenu)]
    pub fn level_menu(&mut self, key: &str) -> Result<Vec<Ts<LevelMenuItem>>, JsError> {
        let key = if key.is_empty() {
            PlacementKey::default()
        } else {
            PlacementKey::decode(key).ok_or_else(|| error("malformed placement key"))?
        };
        self.level_menu = self.sidebar.level_menu(&key);
        self.level_menu.iter().map(|item| Ok(LevelMenuItem::from(item).into_ts()?)).collect()
    }

    /// Choose item `index` of the menu levelMenu last read, as applyIntent
    /// would its intent.
    #[wasm_bindgen(js_name = chooseLevelMenu)]
    pub fn choose_level_menu(&mut self, index: usize) -> Result<Ts<Receipt>, JsError> {
        let intent = self.level_menu.get(index).ok_or_else(|| error("no such level menu item"))?.intent.clone();
        Ok(Receipt::from(self.sidebar.apply_intent(intent)).into_ts()?)
    }

    /// Complete a FOCUS or MATERIALIZE effect's request: with the new
    /// workspace's ID for a materialization, none for a focus, or an error.
    pub fn complete(&mut self, request: f64, workspace_id: Option<String>, error_message: Option<String>) -> Result<bool, JsError> {
        let result = match error_message {
            Some(message) => Err(message),
            None => Ok(workspace_id.map(|id| id.parse::<WorkspaceId>()).transpose().map_err(error)?),
        };
        Ok(self.sidebar.complete(request as u64, result))
    }

    /// The whole model as a fresh snapshot gives it: what following the
    /// deltas must have built.
    pub fn view(&self) -> Result<Ts<View>, JsError> {
        Ok(View::from(&wheelhouse_core::stream::StreamView::of(self.sidebar.snapshot_shared())).into_ts()?)
    }
}

/// Applies an arrangement edit to a document by the core's rules (#516):
/// the edited document and what the edit did. `hidden` are the tabs a
/// settle passes over.
#[wasm_bindgen(js_name = applyArrangementEdit)]
pub fn apply_arrangement_edit(
    doc: Ts<arrangement::EditDoc>,
    edit: Ts<arrangement::ArrangementEdit>,
    hidden: Vec<String>,
) -> Result<Ts<arrangement::EditResult>, JsError> {
    Ok(arrangement::apply_edit(&doc.to_rust()?, &edit.to_rust()?, &hidden).into_ts()?)
}
