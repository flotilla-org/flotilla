//! [`Fleet`] as a page calls it: times are milliseconds, and what is to be
//! done crosses as plain objects.
use std::time::Duration;

use binnacle_format::Timestamp;
use binnacle_surface::{Call, Socket};
use binnacle_wasm::{WebDescribed, WebGrid};
use serde::Serialize;
use tsify::{Ts, Tsify};
use wasm_bindgen::prelude::*;
use wheelhouse_tables::Subject;

use crate::fleet::{Fleet, Standing};
use crate::inbox::InboxView;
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
    Fetch {
        call: f64,
        method: &'static str,
        path: String,
        body: Option<String>,
    },
}

#[wasm_bindgen]
pub struct Page {
    fleet: Fleet,
    frame: Vec<u8>,
}

fn at(ms: f64) -> Duration {
    Duration::from_millis(ms.max(0.0) as u64)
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
        Page { fleet: Fleet::new(utc_offset, random, seed), frame: Vec::new() }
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
            None => match self.fleet.hub.calls.poll_call() {
                Some(Call { number, method, path, body }) => {
                    let body = body.map(|body| String::from_utf8_lossy(&body).into_owned());
                    Carry::Fetch { call: number as f64, method, path, body }
                }
                None => return Ok(None),
            },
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
        self.fleet.hub.due().map(|due| due.as_secs_f64() * 1000.0)
    }

    /// How the reading stands, where that is not as last given.
    pub fn standing(&mut self) -> Result<Option<Ts<Standing>>, JsError> {
        Ok(self.fleet.restanding().map(|standing| standing.into_ts()).transpose()?)
    }

    /// The inbox at `date` (ms since the epoch), where it reads otherwise
    /// than it did.
    pub fn inbox(&mut self, now: f64, date: f64) -> Result<Option<Ts<InboxView>>, JsError> {
        let date = Timestamp::from_unix_nanos(date as i128 * 1_000_000);
        Ok(self.fleet.inbox(at(now), date).map(|view| view.into_ts()).transpose()?)
    }

    #[wasm_bindgen(js_name = inboxTab)]
    pub fn inbox_tab(&mut self, index: usize) {
        if let Some(inbox) = self.fleet.inbox_mut() {
            inbox.set_tab(index);
        }
    }

    #[wasm_bindgen(js_name = inboxChoose)]
    pub fn inbox_choose(&mut self, key: &str) {
        if let Some(inbox) = self.fleet.inbox_mut() {
            inbox.choose(key);
        }
    }

    /// Runs an act of the item chosen, with a text for each of its fields:
    /// why it can't be sent as it is, or `undefined` once it is on its way.
    #[wasm_bindgen(js_name = inboxRun)]
    pub fn inbox_run(&mut self, act: usize, given: Vec<String>) -> Option<String> {
        self.fleet.inbox_mut()?.run(act, &given).err()
    }

    /// The page shows another table.
    #[wasm_bindgen(js_name = openRows)]
    pub fn open_rows(&mut self, now: f64) {
        self.fleet.open_rows(at(now));
    }

    /// Serves the table shown: what binnacle's `exchange` carries.
    pub fn exchange(&mut self, table: &mut WebDescribed, grid: &mut WebGrid, now: f64) -> JsValue {
        self.fleet.exchange(table, grid, at(now))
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
