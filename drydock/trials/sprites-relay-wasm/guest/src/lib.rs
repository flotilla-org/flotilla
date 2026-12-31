//! The glue between the component's streams and the provider's Rust types.
use futures::{
    SinkExt, StreamExt,
    channel::mpsc,
    future::{AbortHandle, Abortable, BoxFuture},
};
use relay::{DialError, Host, Message, Socket};
use std::{collections::BTreeMap, io, sync::Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wit_bindgen::{StreamReader, StreamResult, spawn_local};

wit_bindgen::generate!({ path: "../wit", world: "provider" });
use drydock::relay_trial::websocket;

/// Not a thread_local: each export call has its own.
static RUNNING: Mutex<BTreeMap<u64, Vec<AbortHandle>>> = Mutex::new(BTreeMap::new());

struct Component(u64);
impl Component {
    /// Runs `task` until it ends or the operation is cancelled.
    fn run(&self, task: impl Future<Output = ()> + 'static) {
        let (abort, registration) = AbortHandle::new_pair();
        RUNNING.lock().unwrap().entry(self.0).or_default().push(abort);
        spawn_local(async move {
            let _ = Abortable::new(task, registration).await;
        });
    }
}
#[async_trait::async_trait]
impl Host for Component {
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        let op = self.0;
        self.run(async move {
            task.await;
            RUNNING.lock().unwrap().remove(&op);
        });
    }
    async fn dial(&self, url: &str, headers: Vec<(String, String)>) -> Result<Socket, DialError> {
        let (url, op) = (url.to_owned(), Component(self.0));
        let (answer, dialled) = futures::channel::oneshot::channel();
        // The import's future is not Send, and the provider's must be.
        self.run(async move {
            let _ = answer.send(op.open(url, headers).await);
        });
        dialled.await.unwrap_or_else(|_| Err(DialError::Io("cancelled".into())))
    }
}
impl Component {
    async fn open(&self, url: String, headers: Vec<(String, String)>) -> Result<Socket, DialError> {
        let (mut writer, outgoing) = wit_stream::new::<websocket::Message>();
        let mut incoming = websocket::open(url, headers, outgoing).await.map_err(|error| match error {
            websocket::DialError::Refused(r) => DialError::Refused { status: r.status, body: r.body },
            websocket::DialError::Io(reason) => DialError::Io(reason),
        })?;
        let (mut received, messages) = mpsc::channel::<io::Result<Message>>(1);
        let (send, mut sending) = mpsc::channel::<Message>(1);
        self.run(async move {
            while let Some(message) = incoming.next().await {
                let message = match message {
                    websocket::Message::Binary(bytes) => Ok(Message::Binary(bytes)),
                    websocket::Message::Text(text) => Ok(Message::Text(text)),
                    websocket::Message::Close => Ok(Message::Close),
                    websocket::Message::Failed(reason) => Err(io::Error::other(reason)),
                };
                if received.send(message).await.is_err() {
                    break;
                }
            }
        });
        self.run(async move {
            while let Some(message) = sending.next().await {
                let message = match message {
                    Message::Binary(bytes) => websocket::Message::Binary(bytes),
                    Message::Text(text) => websocket::Message::Text(text),
                    Message::Close => websocket::Message::Close,
                };
                if writer.write_one(message).await.is_some() {
                    break;
                }
            }
        });
        Ok(Box::pin(Joined { messages, send }))
    }
}
/// The two channels as one socket.
struct Joined {
    messages: mpsc::Receiver<io::Result<Message>>,
    send: mpsc::Sender<Message>,
}
impl futures::Stream for Joined {
    type Item = io::Result<Message>;
    fn poll_next(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<Self::Item>> {
        self.messages.poll_next_unpin(cx)
    }
}
impl futures::Sink<Message> for Joined {
    type Error = io::Error;
    fn poll_ready(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        self.send.poll_ready_unpin(cx).map_err(io::Error::other)
    }
    fn start_send(mut self: std::pin::Pin<&mut Self>, item: Message) -> io::Result<()> {
        self.send.start_send_unpin(item).map_err(io::Error::other)
    }
    fn poll_flush(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        self.send.poll_flush_unpin(cx).map_err(io::Error::other)
    }
    fn poll_close(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<io::Result<()>> {
        self.send.poll_close_unpin(cx).map_err(io::Error::other)
    }
}

impl Guest for Component {
    async fn relay(op: u64, url: String, credential: String, mut input: StreamReader<u8>) -> Result<StreamReader<u8>, String> {
        let host = Component(op);
        let stream = relay::relay(&host, &url, &credential).await;
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                RUNNING.lock().unwrap().remove(&op);
                return Err(error);
            }
        };
        let (mut read, mut write) = tokio::io::split(stream);
        host.run(async move {
            let mut buffer = Vec::with_capacity(64 << 10);
            loop {
                let (result, mut bytes) = input.read(buffer).await;
                if !bytes.is_empty() && write.write_all(&bytes).await.is_err() {
                    break;
                }
                if result != StreamResult::Complete(bytes.len()) {
                    let _ = write.shutdown().await;
                    break;
                }
                bytes.clear();
                buffer = bytes;
            }
        });
        let (mut writer, output) = wit_stream::new::<u8>();
        host.run(async move {
            let mut bytes = Vec::with_capacity(64 << 10);
            while let Ok(1..) = read.read_buf(&mut bytes).await {
                bytes = writer.write_all(bytes).await;
                if !bytes.is_empty() {
                    break;
                }
            }
        });
        Ok(output)
    }
    async fn cancel(op: u64) {
        for task in RUNNING.lock().unwrap().remove(&op).unwrap_or_default() {
            task.abort();
        }
    }
    async fn running() -> u32 {
        RUNNING.lock().unwrap().len() as u32
    }
}
export!(Component);
