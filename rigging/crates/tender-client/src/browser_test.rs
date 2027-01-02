//! A [`Machine`] where there is no Tokio runtime and no thread but one: wasm,
//! driven by the browser's own promises. Its stream is a `MessageChannel`, which
//! can't leave its thread, as a web page's socket can't.

use std::{io, time::Duration};

use async_trait::async_trait;
use js_sys::{Function, Uint8Array};
use rigging_stream::ByteStream;
use tender_protocol::{Challenge, Frames, Request, Response, decode, encode};
use tender_types::{Availability, Label, Publication, PublicationId};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, duplex, split},
    sync::{mpsc, oneshot},
};
use wasm_bindgen::{JsCast, JsValue, closure::Closure, prelude::wasm_bindgen};
use wasm_bindgen_futures::spawn_local;
use wasm_bindgen_test::wasm_bindgen_test;

use crate::{Dialed, Dialer, Key, Machine, NoAnswer, NoStream, Platform, Reason, Tender, Unanswered};

#[wasm_bindgen]
extern "C" {
    type MessageChannel;
    #[wasm_bindgen(constructor)]
    fn new() -> MessageChannel;
    #[wasm_bindgen(method, getter)]
    fn port1(this: &MessageChannel) -> MessagePort;
    #[wasm_bindgen(method, getter)]
    fn port2(this: &MessageChannel) -> MessagePort;

    type MessagePort;
    #[wasm_bindgen(method, js_name = postMessage)]
    fn post(this: &MessagePort, message: &JsValue);
    #[wasm_bindgen(method, setter)]
    fn set_onmessage(this: &MessagePort, heard: &Function);
    #[wasm_bindgen(method)]
    fn close(this: &MessagePort);

    type MessageEvent;
    #[wasm_bindgen(method, getter)]
    fn data(this: &MessageEvent) -> JsValue;

    #[wasm_bindgen(js_name = setTimeout)]
    fn set_timeout(then: &JsValue, milliseconds: f64) -> JsValue;
    #[wasm_bindgen(js_namespace = crypto, js_name = getRandomValues)]
    fn random_values(bytes: &Uint8Array) -> Uint8Array;
}

/// A stream that may be sent, pumped here to and from `port`, which may not.
/// A message with no bytes ends it.
fn over(port: MessagePort) -> ByteStream {
    let (near, far) = duplex(1024);
    let (heard, mut messages) = mpsc::unbounded_channel();
    let on_message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
        let _ = heard.send(event.data().unchecked_into::<Uint8Array>().to_vec());
    });
    port.set_onmessage(on_message.as_ref().unchecked_ref());
    let (mut read, mut write) = split(far);
    spawn_local(async move {
        let inward = async {
            while let Some(bytes) = messages.recv().await.filter(|bytes| !bytes.is_empty()) {
                if write.write_all(&bytes).await.is_err() {
                    return;
                }
            }
            let _ = write.shutdown().await;
        };
        let outward = async {
            let mut bytes = [0; 512];
            loop {
                let count = read.read(&mut bytes).await.unwrap_or(0);
                port.post(&Uint8Array::from(&bytes[..count]));
                if count == 0 {
                    return;
                }
            }
        };
        tokio::join!(inward, outward);
        drop(on_message);
        port.close();
    });
    Box::new(near)
}

struct Page {
    silent: bool,
}

#[async_trait]
impl Dialer for Page {
    async fn dial(&self) -> Result<Dialed, NoStream> {
        let channel = MessageChannel::new();
        let (here, there) = (over(channel.port1()), over(channel.port2()));
        if self.silent {
            spawn_local(hold(there));
        } else {
            spawn_local(host(there));
        }
        Ok(Dialed::new(here))
    }
}

/// Takes what comes, and answers nothing.
async fn hold(mut stream: ByteStream) {
    while stream.read(&mut [0; 512]).await.is_ok_and(|count| count > 0) {}
}

struct Browser {
    /// Stands for the ten seconds the protocol allows.
    hurried: bool,
}

#[async_trait]
impl Platform for Browser {
    async fn sleep(&self, time: Duration) {
        let (tell, told) = oneshot::channel::<()>();
        let milliseconds = if self.hurried { 20.0 } else { time.as_secs_f64() * 1000.0 };
        set_timeout(&Closure::once_into_js(move || drop(tell)), milliseconds);
        let _ = told.await;
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        let mut bytes = [0; 32];
        random_values(&Uint8Array::new_with_length(32)).copy_to(&mut bytes);
        Ok(bytes)
    }
}

async fn frame(stream: &mut ByteStream) -> Vec<u8> {
    let mut frames = Frames::default();
    loop {
        let mut bytes = vec![0; frames.wants()];
        stream.read_exact(&mut bytes).await.expect("a frame");
        if let Some(body) = frames.take(&bytes).expect("a frame") {
            return body;
        }
    }
}

fn service() -> PublicationId {
    PublicationId::new("vessel/8", "service")
}

fn published() -> Publication {
    Publication {
        id: service(),
        label: Label("raw".into()),
        display: String::new(),
        publisher: Key::from_secret([1; 32]).fingerprint(),
        audience: [Key::from_secret([2; 32]).fingerprint()].into(),
        generation: 1,
        availability: Availability::Available,
        unnamed: None,
    }
}

/// A machine that offers one service, which says back what it is sent.
async fn host(mut stream: ByteStream) {
    let greeting = frame(&mut stream).await;
    let (answer, challenge) = Challenge::new(&Key::from_secret([1; 32]), [9; 32], &greeting).expect("answer");
    stream.write_all(&answer).await.expect("written");
    challenge.verify(&frame(&mut stream).await).expect("the caller's key");
    let list = || Response::Publications(vec![published()]);
    let answer = match decode(&frame(&mut stream).await).expect("a request") {
        Request::Browse | Request::Watch => list(),
        Request::Connect(id) if id == service() => Response::Open,
        _ => Response::Error(tender_protocol::Error::UnknownPublication),
    };
    stream.write_all(&encode(&answer).expect("an answer")).await.expect("written");
    if matches!(answer, Response::Open) {
        let mut bytes = [0; 300];
        while let Ok(count @ 1..) = stream.read(&mut bytes).await {
            stream.write_all(&bytes[..count]).await.expect("said back");
        }
    }
}

fn machine(silent: bool) -> Tender {
    let host = Key::from_secret([1; 32]).fingerprint();
    Tender::over(Machine::new(Key::from_secret([2; 32]), host, Page { silent }, Browser { hurried: silent }))
}

#[wasm_bindgen_test]
async fn it_lists_watches_and_opens() {
    let tender = machine(false);
    let listed = tender.list().await.expect("listed");
    assert_eq!(listed[0].publication, service());

    let mut watch = tender.watch();
    assert_eq!(watch.next().await, Some(Ok(listed)));
    assert!(matches!(watch.next().await, Some(Err(Unanswered::NoAnswer(NoAnswer::Ended { .. })))));
    assert_eq!(watch.next().await, None);

    let mut stream = tender.publication(service()).connect().await.expect("opens").stream;
    let sent: Vec<u8> = (0..5000).map(|index| (index % 251) as u8).collect();
    let (mut read, mut write) = split(&mut stream);
    let mut came = vec![0; sent.len()];
    let (written, read) = tokio::join!(write.write_all(&sent), read.read_exact(&mut came));
    written.expect("written");
    read.expect("read");
    assert_eq!(came, sent);

    let missing = tender.publication(PublicationId::new("vessel/8", "missing")).connect().await;
    assert_eq!(missing.err().expect("refused").reason, Reason::NotPublished);
}

#[wasm_bindgen_test]
async fn the_programs_clock_ends_a_silent_open() {
    assert_eq!(machine(true).list().await, Err(Unanswered::NoAnswer(NoAnswer::TooLate)));
}

/// A browser's WebSocket as far as [`BrowserPlatform`] uses it, to a hub that says everything
/// back. A 9 has it close the connection.
#[cfg(feature = "browser")]
const SOCKETS: &str = "
globalThis.sockets = [];
globalThis.WebSocket = class {
  constructor(url) {
    this.said = [];
    globalThis.sockets.push(this);
    setTimeout(() => url.includes('nobody') ? this.onclose?.({}) : this.onopen?.({}));
  }
  send(message) {
    const bytes = message.slice();
    this.said.push(bytes[0]);
    setTimeout(() => bytes[0] === 9 ? this.onclose?.({}) : this.onmessage?.({ data: this.binaryType === 'arraybuffer' ? bytes.buffer : '' }));
  }
  close() { this.said.push('closed'); }
};";

#[cfg(feature = "browser")]
#[wasm_bindgen_test]
async fn a_browsers_socket_carries_whole_messages_and_closes_when_dropped() {
    use futures_util::{SinkExt, StreamExt};

    use crate::hub::{BrowserPlatform, HubPlatform};

    js_sys::eval(SOCKETS).expect("understood");
    let said = || js_sys::eval("sockets.map((socket) => socket.said.join()).join(' ')").expect("understood").as_string();
    let browser = BrowserPlatform;
    assert!(browser.web_socket("wss://nobody.example").await.is_err());

    let mut socket = browser.web_socket("wss://hub.example").await.expect("open");
    for message in [vec![1; 3], vec![2; 70_000]] {
        socket.send(message).await.expect("sent");
    }
    assert_eq!(socket.next().await.expect("open").expect("a message"), [1; 3]);
    assert_eq!(socket.next().await.expect("open").expect("a message"), [2; 70_000]);
    socket.send(vec![9]).await.expect("sent");
    assert!(!matches!(socket.next().await, Some(Ok(_))), "the hub closed it");

    let mut dropped = browser.web_socket("wss://hub.example").await.expect("open");
    dropped.send(vec![3]).await.expect("sent");
    drop(dropped);
    browser.sleep(Duration::from_millis(20)).await;
    assert_eq!(said().as_deref(), Some("closed 1,2,9,closed 3,closed"), "what it took is sent first");
    assert_ne!(browser.random().expect("random"), browser.random().expect("random"));
}
