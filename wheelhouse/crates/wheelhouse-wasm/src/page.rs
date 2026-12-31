//! [`Fleet`] as a page calls it: times are milliseconds, and what is to be
//! done crosses as plain objects.
use std::time::Duration;

use binnacle_described::address_kind;
use binnacle_format::Timestamp;
use binnacle_surface::{Call, Socket};
use binnacle_wasm::{WebDescribed, WebGrid};
use serde::Serialize;
use tsify::{Ts, Tsify};
use wasm_bindgen::prelude::*;
use wheelhouse_tables::{has_crew, Subject};

use crate::conversation::{ConversationView, Follow};
use crate::fleet::{Fleet, Leads, Standing, NAMESPACE};
use crate::inbox::InboxView;
use crate::message::MessageView;
use crate::{error, Core};

/// What the page does next to carry the bytes.
#[derive(Debug, Clone, Serialize, Tsify)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum Carry {
    /// Open the surface socket, closing any other.
    Open {
        socket: f64,
        protocol: &'static str,
    },
    /// Send the frame `takeFrame` gives.
    Send {
        socket: f64,
    },
    Close {
        socket: f64,
    },
    /// Give up a fetch, whose answer no longer counts.
    Abort {
        call: f64,
    },
    Fetch {
        call: f64,
        method: &'static str,
        path: String,
        body: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Opens {
    Message,
    Conversation,
    Row,
}

/// What a table is read within.
#[derive(Debug, Clone, Serialize, Tsify)]
pub struct Within {
    pub namespace: &'static str,
    pub wheres: Vec<String>,
}

#[wasm_bindgen]
pub struct Page {
    fleet: Fleet,
    frame: Vec<u8>,
    /// The Layout the table shown starts in, until it is taken.
    layout: Option<Vec<u8>>,
}

fn at(ms: f64) -> Duration {
    Duration::from_millis(ms.max(0.0) as u64)
}

fn timestamp(ms: f64) -> Timestamp {
    Timestamp::from_unix_nanos(ms as i128 * 1_000_000)
}

/// Fit for naming runs and spreading waits, not for secrets.
fn random() -> [u8; 16] {
    let mut bytes = [0; 16];
    for four in bytes.chunks_mut(4) {
        four.copy_from_slice(&((js_sys::Math::random() * 4_294_967_296.0) as u32).to_le_bytes());
    }
    bytes
}

#[wasm_bindgen]
impl Page {
    /// Its dates are drawn `utc_offset` seconds east of UTC.
    #[wasm_bindgen(constructor)]
    pub fn new(utc_offset: i32) -> Page {
        let seed = u128::from_le_bytes(random()) as u64;
        Page { fleet: Fleet::new(utc_offset, random, seed), frame: Vec::new(), layout: None }
    }

    pub fn opened(&mut self, socket: f64, now: f64) {
        self.fleet.hub.surface.opened(socket as u64, at(now));
    }

    pub fn received(&mut self, socket: f64, frame: &[u8], now: f64) {
        self.fleet.hub.surface.received(socket as u64, frame, at(now));
    }

    pub fn closed(&mut self, socket: f64, why: &str, now: f64) {
        self.fleet.hub.surface.closed(socket as u64, why, at(now));
    }

    pub fn answered(&mut self, call: f64, status: u16, body: Vec<u8>, now: f64) {
        self.fleet.hub.calls.answered(call as u64, status, body, at(now));
    }

    pub fn lost(&mut self, call: f64, why: &str, now: f64) {
        self.fleet.hub.calls.lost(call as u64, why, at(now));
    }

    /// The next thing to carry, until there is none: after each `pump`.
    pub fn carry(&mut self) -> Result<Option<Ts<Carry>>, JsError> {
        let carry = match self.fleet.hub.surface.poll_socket() {
            Some(Socket::Open(socket)) => Carry::Open { socket: socket as f64, protocol: binnacle_surface::PROTOCOL },
            Some(Socket::Send(socket, frame)) => {
                self.frame = frame;
                Carry::Send { socket: socket as f64 }
            }
            Some(Socket::Close(socket)) => Carry::Close { socket: socket as f64 },
            None => {
                let calls = &mut self.fleet.hub.calls;
                if let Some(number) = calls.poll_dropped() {
                    Carry::Abort { call: number as f64 }
                } else if let Some(Call { number, method, path, body }) = calls.poll_call() {
                    let body = body.map(|body| String::from_utf8_lossy(&body).into_owned());
                    Carry::Fetch { call: number as f64, method, path, body }
                } else {
                    return Ok(None);
                }
            }
        };
        Ok(Some(carry.into_ts()?))
    }

    #[wasm_bindgen(js_name = takeFrame)]
    pub fn take_frame(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.frame)
    }

    /// Takes in what came and does what is due, for `core`'s sidebar.
    pub fn pump(&mut self, core: &mut Core, now: f64) -> Result<(), JsError> {
        self.fleet.pump(&mut core.sidebar, at(now)).map_err(error)
    }

    /// When to pump again if nothing comes, or `undefined`.
    pub fn due(&self) -> Option<f64> {
        self.fleet.due().map(|due| due.as_secs_f64() * 1000.0)
    }

    /// How the reading stands, where that is not as last given.
    pub fn standing(&mut self) -> Result<Option<Ts<Standing>>, JsError> {
        Ok(self.fleet.restanding().map(|standing| standing.into_ts()).transpose()?)
    }

    /// Asks again for what flotillad refused.
    pub fn retry(&mut self) {
        self.fleet.retry();
    }

    /// The inbox at `date` (ms since the epoch), where it reads otherwise
    /// than it did.
    pub fn inbox(&mut self, now: f64, date: f64) -> Result<Option<Ts<InboxView>>, JsError> {
        Ok(self.fleet.inbox(at(now), timestamp(date)).map(|view| view.into_ts()).transpose()?)
    }

    #[wasm_bindgen(js_name = inboxTab)]
    pub fn inbox_tab(&mut self, index: usize) {
        if let Some(inbox) = self.fleet.inbox_mut() {
            inbox.set_tab(index);
        }
    }

    /// The page shows the message at `address`, with the conversation it
    /// belongs to.
    pub fn read(&mut self, address: &str, now: f64) {
        self.fleet.read(address, at(now));
    }

    /// The message shown at `date` (ms since the epoch), where it reads
    /// otherwise than it did. `conversation` then has whose it is.
    pub fn message(&mut self, now: f64, date: f64) -> Result<Option<Ts<MessageView>>, JsError> {
        Ok(self.fleet.message(at(now), timestamp(date)).map(|view| view.into_ts()).transpose()?)
    }

    /// Runs an act of the message shown, with a text for each of its fields:
    /// why it can't be sent as it is, or `undefined` once it is on its way.
    pub fn act(&mut self, act: usize, given: Vec<String>) -> Option<String> {
        self.fleet.act(act, &given).err()
    }

    /// The page shows the subject at `address`, or none: the sidebar has it as
    /// open from the next `pump`.
    pub fn show(&mut self, address: Option<String>) {
        self.fleet.show(address.as_deref());
    }

    /// What the subject at `address` opens as.
    pub fn opens(&self, address: &str) -> Result<Ts<Opens>, JsError> {
        let opens = match address_kind(address) {
            Some("message") => Opens::Message,
            _ if has_crew(address) => Opens::Conversation,
            _ => Opens::Row,
        };
        Ok(opens.into_ts()?)
    }

    /// The page shows the conversation of the convoy or session at `address`,
    /// or none.
    pub fn converse(&mut self, address: Option<String>, now: f64) {
        self.fleet.converse(address.as_deref(), at(now));
    }

    /// The conversation shown, where it reads otherwise than it did.
    pub fn conversation(&mut self, now: f64) -> Result<Option<Ts<ConversationView>>, JsError> {
        Ok(self.fleet.conversation(at(now)).map(|view| view.into_ts()).transpose()?)
    }

    /// The conversation stream to ask for now, after `conversation`.
    pub fn follow(&mut self, now: f64) -> Result<Option<Ts<Follow>>, JsError> {
        Ok(self.fleet.poll_stream(at(now)).map(|follow| follow.into_ts()).transpose()?)
    }

    /// Conversation stream `stream` is served from here on.
    #[wasm_bindgen(js_name = streamOpened)]
    pub fn stream_opened(&mut self, stream: f64, now: f64) {
        if let Some(conversation) = self.fleet.conversation_mut() {
            conversation.opened(stream as u64, at(now));
        }
    }

    /// The server refused it, with `status` and `body`.
    #[wasm_bindgen(js_name = streamRefused)]
    pub fn stream_refused(&mut self, stream: f64, status: u16, body: &str, now: f64) {
        if let Some(conversation) = self.fleet.conversation_mut() {
            conversation.refused(stream as u64, status, body, at(now));
        }
    }

    /// It ended after the line `last`, or was lost for the reason `why`.
    #[wasm_bindgen(js_name = streamEnded)]
    pub fn stream_ended(&mut self, stream: f64, why: Option<String>, last: &str, now: f64) {
        if let Some(conversation) = self.fleet.conversation_mut() {
            conversation.ended(stream as u64, why.as_deref(), last, at(now));
        }
    }

    /// Asks again for a conversation that couldn't be read.
    #[wasm_bindgen(js_name = streamRetry)]
    pub fn stream_retry(&mut self, now: f64) {
        if let Some(conversation) = self.fleet.conversation_mut() {
            conversation.retry(at(now));
        }
    }

    /// Asks for the conversation shown from its newest part, as the page has
    /// dropped what it had of it.
    #[wasm_bindgen(js_name = streamReopen)]
    pub fn stream_reopen(&mut self, now: f64) {
        if let Some(conversation) = self.fleet.conversation_mut() {
            conversation.reopen(at(now));
        }
    }

    /// Sends the one whose conversation is shown `text`: why it can't be
    /// sent, or `undefined` once it is on its way.
    pub fn reply(&mut self, text: &str) -> Option<String> {
        self.fleet.reply(text).err()
    }

    /// The page shows another table, or only its row of the subject at
    /// `address`: what to read it within.
    #[wasm_bindgen(js_name = openRows)]
    pub fn open_rows(&mut self, address: Option<String>, now: f64) -> Result<Ts<Within>, JsError> {
        self.layout = None;
        Ok(Within { namespace: NAMESPACE, wheres: self.fleet.open_rows(address.as_deref(), at(now)) }.into_ts()?)
    }

    /// Serves the table shown: what binnacle's `exchange` carries.
    pub fn exchange(&mut self, table: &mut WebDescribed, grid: &mut WebGrid, now: f64) -> JsValue {
        let Some(messages) = self.fleet.bring(table.source_mut(), grid.grid_mut(), at(now)) else { return JsValue::UNDEFINED };
        let took = table.take(messages);
        if let Some(layout) = self.fleet.brought(table.source_mut(), grid.grid_mut(), at(now)) {
            self.layout = Some(layout.to_json());
        }
        took
    }

    /// The Layout the table shown starts in, as JSON: once, when its columns
    /// have come.
    #[wasm_bindgen(js_name = takeLayout)]
    pub fn take_layout(&mut self) -> Option<String> {
        self.layout.take().map(|json| String::from_utf8_lossy(&json).into_owned())
    }

    /// What a cell's `text` leads to, where it is a link.
    pub fn leads(&self, text: &str) -> Result<Option<Ts<Leads>>, JsError> {
        Ok(self.fleet.leads(text).map(|leads| leads.into_ts()).transpose()?)
    }

    /// The tables flotillad lists, where they are not those last given.
    pub fn tables(&mut self) -> Option<Vec<String>> {
        self.fleet.tables().map(<[String]>::to_vec)
    }

    #[wasm_bindgen(js_name = tableOf)]
    pub fn table_of(&self, address: &str) -> Option<String> {
        self.fleet.table_of(address)
    }

    /// Carries out an `invoke-verb` effect of the sidebar's.
    pub fn run(&mut self, request: f64, verb: &str, kind: String, address: String, reason: &str) {
        self.fleet.run(request as u64, verb, Subject { kind, address }, reason);
    }
}
