use std::{future::pending, io, time::Duration};

use async_trait::async_trait;
use futures_channel::{mpsc, oneshot};
use futures_util::{
    SinkExt, StreamExt,
    future::{Either, select},
    pin_mut,
};
use js_sys::{ArrayBuffer, Function, Uint8Array};
use wasm_bindgen::{JsCast, JsValue, closure::Closure, prelude::wasm_bindgen};
use wasm_bindgen_futures::spawn_local;

use super::{
    HubPlatform, WebSocket,
    ends::{Ends, ends},
};
use crate::Platform;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = WebSocket)]
    type Socket;
    #[wasm_bindgen(constructor, catch, js_class = "WebSocket")]
    fn new(url: &str) -> Result<Socket, JsValue>;
    #[wasm_bindgen(method, setter, js_name = binaryType)]
    fn set_binary_type(this: &Socket, kind: &str);
    #[wasm_bindgen(method, setter)]
    fn set_onopen(this: &Socket, then: Option<&Function>);
    #[wasm_bindgen(method, setter)]
    fn set_onmessage(this: &Socket, then: Option<&Function>);
    #[wasm_bindgen(method, setter)]
    fn set_onclose(this: &Socket, then: Option<&Function>);
    #[wasm_bindgen(method, catch)]
    fn send(this: &Socket, message: &Uint8Array) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn close(this: &Socket);

    type MessageEvent;
    #[wasm_bindgen(method, getter)]
    fn data(this: &MessageEvent) -> JsValue;

    #[wasm_bindgen(js_name = setTimeout)]
    fn set_timeout(then: &JsValue, milliseconds: f64) -> JsValue;
    #[wasm_bindgen(js_namespace = crypto, js_name = getRandomValues)]
    fn random_values(bytes: &Uint8Array) -> Uint8Array;
}

/// A [`HubPlatform`] over a browser's own WebSocket and clock, in a page or a
/// worker. A browser's socket can't leave its thread, so a task there holds it,
/// until the program drops what it was given.
#[derive(Clone, Copy, Debug, Default)]
pub struct BrowserPlatform;

#[async_trait]
impl Platform for BrowserPlatform {
    async fn sleep(&self, time: Duration) {
        let (tell, told) = oneshot::channel::<()>();
        set_timeout(&Closure::once_into_js(move || drop(tell)), time.as_secs_f64() * 1000.0);
        let _ = told.await;
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        let mut bytes = [0; 32];
        random_values(&Uint8Array::new_with_length(32)).copy_to(&mut bytes);
        Ok(bytes)
    }
}

#[async_trait]
impl HubPlatform for BrowserPlatform {
    async fn web_socket(&self, url: &str) -> io::Result<Box<dyn WebSocket>> {
        let (tell, told) = oneshot::channel();
        spawn_local(hold(url.to_owned(), tell));
        let near = told.await.map_err(|_| io::Error::other("the page is going"))??;
        Ok(Box::new(near))
    }
}

enum Event {
    Open,
    Message(Vec<u8>),
    /// A browser doesn't say why.
    Closed,
}

/// The socket, which tells of its events until it is dropped, and is closed then.
struct Held {
    socket: Socket,
    _told_by: [Closure<dyn FnMut(MessageEvent)>; 3],
}

impl Drop for Held {
    fn drop(&mut self) {
        self.socket.set_onopen(None);
        self.socket.set_onmessage(None);
        self.socket.set_onclose(None);
        self.socket.close();
    }
}

fn open(url: &str) -> io::Result<(Held, mpsc::UnboundedReceiver<Event>)> {
    let socket = Socket::new(url).map_err(|error| io::Error::other(format!("{error:?}")))?;
    socket.set_binary_type("arraybuffer");
    // What the hub may send before it is told that it was read is limited, so this is.
    let (tell, events) = mpsc::unbounded();
    let told_by = [|_| Event::Open, heard, |_| Event::Closed].map(|event: fn(MessageEvent) -> Event| {
        let tell = tell.clone();
        Closure::<dyn FnMut(MessageEvent)>::new(move |told| drop(tell.unbounded_send(event(told))))
    });
    let [opened, came, closed] = &told_by;
    socket.set_onopen(Some(opened.as_ref().unchecked_ref()));
    socket.set_onmessage(Some(came.as_ref().unchecked_ref()));
    socket.set_onclose(Some(closed.as_ref().unchecked_ref()));
    Ok((Held { socket, _told_by: told_by }, events))
}

/// A message's bytes; none for text, which no hub sends.
fn heard(event: MessageEvent) -> Event {
    Event::Message(event.data().dyn_into::<ArrayBuffer>().map(|bytes| Uint8Array::new(&bytes).to_vec()).unwrap_or_default())
}

async fn hold(url: String, mut tell: oneshot::Sender<io::Result<Ends>>) {
    let (held, mut events) = match open(&url) {
        Ok(opened) => opened,
        Err(error) => return drop(tell.send(Err(error))),
    };
    match select(events.next(), tell.cancellation()).await {
        Either::Left((Some(Event::Open), _)) => {}
        Either::Left(_) => return drop(tell.send(Err(io::Error::other("the hub can't be reached")))),
        Either::Right(_) => return,
    }
    let (near, mut hear, mut said) = ends();
    if tell.send(Ok(near)).is_err() {
        return;
    }
    let inward = async {
        while let Some(Event::Message(message)) = events.next().await {
            if hear.send(Ok(message)).await.is_err() {
                // The program dropped it: what it said last is still sent.
                return pending().await;
            }
        }
    };
    let outward = async {
        while let Some(message) = said.next().await {
            if held.socket.send(&Uint8Array::from(&message[..])).is_err() {
                return pending().await;
            }
        }
    };
    pin_mut!(inward, outward);
    // A browser sends what it was given before it closes.
    select(inward, outward).await;
}
