use crate::{
    Answer, Holds, Part, Program, Reached,
    records::{self, Facts, Start},
};
use drydock_protocol::{ProtocolError, Secret};
use drydock_provider::{ByteStream, Credentials, Module, Provider, Provisioned, Result, refused, spawn};
use futures::future::{AbortHandle, Abortable, BoxFuture, ready};
use rigging_part::Reader;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    io,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf},
    sync::oneshot,
};

/// A compiled-in provider, called as a file's is.
pub struct Provided {
    name: &'static str,
    module: Arc<dyn Module>,
    provider: OnceLock<Arc<dyn Provider>>,
    program: Arc<dyn Program>,
}
type Json = std::result::Result<String, String>;

fn json(record: &impl Serialize) -> String {
    serde_json::to_string(record).expect("a record serializes")
}
/// Both sides have the same records, so this fails only by a mistake in drydock's own code.
fn record<T: DeserializeOwned>(text: &str) -> Result<T> {
    // Not serde's reason, which may quote the record.
    serde_json::from_str(text).map_err(|_| refused("a record that crossed to the provider does not read as one"))
}
fn failed(error: ProtocolError) -> String {
    json(&error)
}
fn not_started() -> ProtocolError {
    refused("the provider was not started")
}
fn credentials(credential: Option<String>) -> Credentials {
    Credentials::new(credential.map(Secret::new))
}
fn port<T: ?Sized>(port: Option<&T>) -> Result<&T> {
    port.ok_or_else(|| refused("operation port unavailable"))
}

impl Provided {
    pub fn new<H: Holds>(program: Arc<dyn Program>) -> Self {
        Self { name: H::NAME, module: H::module(), provider: OnceLock::new(), program }
    }
    fn answer<T: Send + 'static, F>(&self, run: impl FnOnce(Arc<dyn Provider>) -> F) -> Answer<std::result::Result<T, String>>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        match self.provider.get() {
            Some(provider) => {
                let run = run(provider.clone());
                Box::pin(async { Ok(run.await.map_err(failed)) })
            }
            None => Box::pin(ready(Ok(Err(failed(not_started()))))),
        }
    }
    fn record<T: Serialize, F>(&self, run: impl FnOnce(Arc<dyn Provider>) -> F) -> Answer<Json>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        self.answer(|provider| {
            let run = run(provider);
            async { Ok(json(&run.await?)) }
        })
    }
    fn stream<F>(&self, input: Option<Reader>, run: impl FnOnce(Arc<dyn Provider>) -> F) -> Answer<std::result::Result<Reader, String>>
    where
        F: Future<Output = Result<ByteStream>> + Send + 'static,
    {
        self.answer(|provider| {
            let run = run(provider);
            async { Ok(split(run.await?, input)) }
        })
    }
}
/// `stream` as one stream each way. It is dropped with the answer.
///
/// An input that fails says that its writer has gone. The answer then ends once all that came
/// before is written, which is how drydock-host knows that it may drop the call.
fn split(stream: ByteStream, input: Option<Reader>) -> Reader {
    let (read, mut write) = tokio::io::split(stream);
    let Some(mut input) = input else { return Box::pin(read) };
    let (gone, left) = oneshot::channel();
    let writing = async move {
        let mut bytes = vec![0; 16 << 10];
        let mut open = true;
        let ended = loop {
            match input.read(&mut bytes).await {
                Ok(0) => break Ok(()),
                // Read on when the provider takes no more: its answer may go on, and the end still counts.
                Ok(count) => open = open && write.write_all(&bytes[..count]).await.is_ok(),
                Err(_) => break Err(()),
            }
            // A provider may hold what it is given until it is flushed.
            open = open && write.flush().await.is_ok();
        };
        let _ = write.shutdown().await;
        if ended.is_err() {
            let _ = gone.send(());
        }
    };
    with(Box::pin(Until { reader: Box::pin(read), left }), writing)
}
/// `reader`, ended early when `left` is sent.
struct Until {
    reader: Reader,
    left: oneshot::Receiver<()>,
}
impl AsyncRead for Until {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        // Terminated: the input ended well, and the answer ends by itself.
        if !self.left.is_terminated() && matches!(Pin::new(&mut self.left).poll(cx), Poll::Ready(Ok(()))) {
            return Poll::Ready(Ok(()));
        }
        self.reader.as_mut().poll_read(cx, buffer)
    }
}
/// `reader`, with `task` running until it ends or `reader` is dropped.
pub(crate) fn with(reader: Reader, task: impl Future<Output = ()> + Send + 'static) -> Reader {
    struct With(Reader, AbortHandle);
    impl AsyncRead for With {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            self.0.as_mut().poll_read(cx, buffer)
        }
    }
    impl Drop for With {
        fn drop(&mut self) {
            self.1.abort();
        }
    }
    let (abort, aborted) = AbortHandle::new_pair();
    spawn(async {
        let _ = Abortable::new(task, aborted).await;
    });
    Box::pin(With(reader, abort))
}
async fn facts(provider: &dyn Provider, credentials: &Credentials) -> Facts {
    provider.refresh_readiness(credentials).await;
    // Readiness first, as drydock-host reads them.
    let readiness = provider.readiness(credentials);
    let ports = provider.operations();
    Facts {
        readiness,
        capabilities: provider.capabilities(),
        ways_in: provider.ways_in(),
        rate_limits: provider.rate_limits(),
        devices: provider.devices(),
        time_limits: provider.time_limits(),
        mounts: ports.mounts.is_some(),
        events: ports.events.is_some(),
        ports: ports.into(),
    }
}
impl Provided {
    fn started(&self, start: &str) -> BoxFuture<'static, Result<Arc<dyn Provider>>> {
        let (module, name, program, start) = (self.module.clone(), self.name, self.program.clone(), record::<Start>(start));
        Box::pin(async move {
            let start = start?;
            crate::log(&start.log);
            if start.module != name {
                return Err(refused(format!("the file holds the {name} provider, not {}", start.module)));
            }
            let provider = module.configure(&start.name, &start.configuration, Arc::new(Reached(program))).await?;
            if let Some(state) = start.state {
                provider.take_over(state);
            }
            Ok(provider)
        })
    }
}

type Id = String;
type Credential = Option<String>;
/// A call whose answer is nothing, or a plain value.
type Done<T = ()> = Answer<std::result::Result<T, String>>;
type Stream = Answer<std::result::Result<Reader, String>>;
impl Part for Arc<Provided> {
    fn start(&self, start: String) -> Answer<Json> {
        let (this, starting) = (self.clone(), self.started(&start));
        Box::pin(async move {
            Ok(starting.await.map_err(failed).map(|provider| {
                // Its one caller starts a copy once.
                let _ = this.provider.set(provider);
                String::from("null")
            }))
        })
    }
    fn facts(&self, c: Credential) -> Answer<Json> {
        self.record(|p| async move { Ok(facts(&*p, &credentials(c)).await) })
    }
    fn handover(&self) -> Answer<Json> {
        self.record(|p| async move { Ok(p.handover()) })
    }
    fn prepare(&self, request: String, c: Credential) -> Answer<Json> {
        self.record(|p| async move { p.prepare(record(&request)?, &credentials(c)).await })
    }
    fn provision(&self, request: String, c: Credential) -> Answer<Json> {
        let provider = self.provider.get().cloned();
        Box::pin(async move {
            let provisioned = match (provider, record(&request)) {
                (Some(provider), Ok(request)) => provider.provision(request, &credentials(c)).await,
                (None, _) => Err(not_started().into()),
                (_, Err(error)) => Err(error.into()),
            };
            Ok(match provisioned {
                Ok(provisioned) => {
                    let created = matches!(provisioned, Provisioned::Created(_));
                    Ok(json(&records::Provided { created, environment: provisioned.into_inner() }))
                }
                Err(failure) => Err(json(&failure)),
            })
        })
    }
    fn list(&self, c: Credential) -> Answer<Json> {
        self.record(|p| async move { p.list(&credentials(c)).await })
    }
    fn inspect(&self, id: Id, c: Credential) -> Answer<Json> {
        self.record(|p| async move { p.inspect(&id, &credentials(c)).await })
    }
    fn destroy(&self, id: Id, c: Credential) -> Done {
        self.answer(|p| async move { p.destroy(&id, &credentials(c)).await })
    }
    fn reach(&self, id: Id, c: Credential) -> Answer<Json> {
        self.record(|p| async move { p.reach(&id, &credentials(c)).await })
    }
    fn relay(&self, id: Id, input: Reader, c: Credential) -> Stream {
        self.stream(Some(input), |p| async move { p.relay(&id, &credentials(c)).await })
    }
    fn exec(&self, id: Id, request: String, input: Reader, c: Credential) -> Stream {
        self.stream(Some(input), |p| async move { port(p.operations().exec)?.exec(&id, record(&request)?, &credentials(c)).await })
    }
    fn put(&self, id: Id, file: String, content: Vec<u8>, c: Credential) -> Done {
        self.answer(|p| async move { port(p.operations().files)?.put(&id, record(&file)?, content.into(), &credentials(c)).await })
    }
    fn suspend(&self, id: Id, c: Credential) -> Answer<Json> {
        self.record(|p| async move { port(p.operations().suspend_resume)?.suspend(&id, &credentials(c)).await })
    }
    fn resume(&self, id: Id, token: String, c: Credential) -> Done {
        self.answer(|p| async move { port(p.operations().suspend_resume)?.resume(&id, record(&token)?, &credentials(c)).await })
    }
    fn pause(&self, id: Id, c: Credential) -> Answer<Json> {
        self.record(|p| async move { port(p.operations().pause)?.pause(&id, &credentials(c)).await })
    }
    fn export_image(&self, id: Id, c: Credential) -> Answer<Json> {
        self.record(|p| async move { port(p.operations().export)?.export(&id, &credentials(c)).await })
    }
    fn usage(&self, period: String, c: Credential) -> Answer<Json> {
        self.record(|p| async move { port(p.operations().usage)?.usage(record(&period)?, &credentials(c)).await })
    }
    fn quota(&self, c: Credential) -> Answer<Json> {
        self.record(|p| async move { port(p.operations().quota)?.quota(&credentials(c)).await })
    }
    fn event(&self, delivery: String) -> Answer<Json> {
        self.record(|p| async move { port(p.operations().events)?.event(record(&delivery)?).await })
    }
    fn feed(&self, c: Credential) -> Stream {
        self.stream(None, |p| async move { port(p.operations().feed)?.open(&credentials(c)).await })
    }
    fn attach(&self, id: Id, mount: String, c: Credential) -> Done<bool> {
        self.answer(|p| async move { port(p.operations().mounts)?.attach(&id, record(&mount)?, &credentials(c)).await })
    }
    fn detach(&self, id: Id, target: String, c: Credential) -> Done {
        self.answer(|p| async move { port(p.operations().mounts)?.detach(&id, &target, &credentials(c)).await })
    }
    fn carry(&self, endpoint: String, input: Reader, c: Credential) -> Stream {
        self.stream(Some(input), |p| async move { port(p.operations().streams)?.open(&record(&endpoint)?, &credentials(c)).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;
    use rigging_part::pipe;

    #[tokio::test]
    async fn an_input_that_fails_is_written_out_and_then_ends_the_answer() {
        for fails in [true, false] {
            // The provider's stream holds little, so that writing waits for the vendor.
            let (stream, mut vendor) = tokio::io::duplex(16);
            let (mut writer, input) = pipe(1 << 10);
            let mut answer = split(Box::new(stream), Some(input));
            writer.write_all(&[7; 1000]).await.unwrap();
            if fails {
                writer.end(Err("the client has gone".into()));
            }
            drop(writer);
            assert!(futures::poll!(answer.read_u8().boxed()).is_pending(), "the input is not written yet");
            let mut written = vec![0; 1000];
            vendor.read_exact(&mut written).await.unwrap();
            assert_eq!(written, [7; 1000]);
            assert_eq!(vendor.read(&mut written).await.unwrap(), 0);
            if fails {
                assert_eq!(answer.read(&mut written).await.unwrap(), 0);
            } else {
                vendor.write_all(b"more").await.unwrap();
                assert_eq!(answer.read(&mut written).await.unwrap(), 4);
            }
        }
    }
}
