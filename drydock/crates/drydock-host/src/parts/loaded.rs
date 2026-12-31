use super::{reach::Reach as Reached, wasm};
use crate::module::*;
use async_trait::async_trait;
use drydock_part::{
    Answer, Gone, Part, Reader,
    native::{Far, Near},
    records::{self, Facts, Start},
};
use drydock_protocol::*;
use rigging_part::{Joined, native::Library, pipe};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    io,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// How much of a stream waits for its reader.
const WAITING: usize = 64 << 10;
/// How many credentials' readiness is kept: a provider has one, and a client may bring its own.
const READINESS: usize = 8;

pub enum Form {
    Native { library: Library, reach: Reached },
    Wasm { part: rigging_part_wasm::Part<Reached>, reach: Reached, limit: Duration },
}
trait Copy: Part {
    fn gone(&self) -> Option<Gone>;
}
impl Copy for Far {
    fn gone(&self) -> Option<Gone> {
        self.0.gone()
    }
}
impl Copy for wasm::WasmCopy {
    fn gone(&self) -> Option<Gone> {
        self.0.gone()
    }
}
impl Form {
    async fn start(&self) -> std::result::Result<Arc<dyn Copy>, String> {
        match self {
            Self::Native { library, reach } => {
                Ok(Arc::new(Far(library.start(Arc::new(Near(Arc::new(reach.clone()) as Arc<dyn drydock_part::Program>)))?)))
            }
            Self::Wasm { part, reach, limit } => {
                Ok(Arc::new(wasm::start(part, reach.clone(), *limit).await.map_err(|gone| gone.to_string())?))
            }
        }
    }
}

/// A configured provider that runs from a file. One copy takes its calls, and is replaced once it
/// has gone; as WebAssembly, each relay and feed has a copy of its own.
pub struct Loaded {
    name: String,
    configuration: ProviderConfiguration,
    form: Form,
    calls: tokio::sync::Mutex<Arc<dyn Copy>>,
    facts: Mutex<Facts>,
    readiness: Mutex<VecDeque<([u8; 32], Readiness)>>,
}

fn json(record: &impl Serialize) -> String {
    serde_json::to_string(record).expect("a record serializes")
}
fn record<T: DeserializeOwned>(text: &str) -> Result<T> {
    // Not serde's reason, which may quote the record.
    serde_json::from_str(text).map_err(|_| ProtocolError::Internal {
        reason: "the provider file answered with something other than its record".into(),
        provider_error: String::new(),
    })
}
fn failure(text: &str) -> ProtocolError {
    record(text).unwrap_or_else(|error| error)
}
fn credential(c: &Credentials) -> Option<String> {
    c.token().map(|token| token.expose().to_owned())
}
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
#[derive(Clone, std::marker::Copy)]
enum Call {
    Reads,
    /// Its interruption can leave something at the vendor, as drydockd's `Gate::mutates` says.
    Changes,
}
fn unfinished(call: Call, gone: Gone) -> ProtocolError {
    let unknown = if matches!(call, Call::Changes) { "; the provider outcome is unknown" } else { "" };
    ProtocolError::unavailable(format!("the provider file failed: {gone}{unknown}"), None)
}
/// Whose credential it is, without keeping it.
fn whose(c: &Credentials) -> [u8; 32] {
    let mut hash = Sha256::new();
    if let Some(token) = c.token() {
        hash.update([1]);
        hash.update(token.expose());
    }
    hash.finalize().into()
}
/// A copy with the provider started in it, or the provider's own refusal. The outer error is the file's failure.
async fn started(
    name: &str,
    configuration: &ProviderConfiguration,
    form: &Form,
    state: Option<serde_json::Value>,
) -> std::result::Result<Result<Arc<dyn Copy>>, String> {
    let copy = form.start().await?;
    let start = Start {
        module: configuration.module.clone(),
        name: name.into(),
        configuration: configuration.clone(),
        state,
        log: std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()),
    };
    match copy.start(json(&start)).await {
        Ok(Ok(_)) => Ok(Ok(copy)),
        Ok(Err(error)) => Ok(Err(failure(&error))),
        Err(gone) => Err(gone.to_string()),
    }
}
impl Loaded {
    pub async fn start(name: &str, configuration: &ProviderConfiguration, form: Form) -> Result<Self> {
        // Refused, so that drydockd leaves out this provider and not its host.
        let copy = started(name, configuration, &form, None).await.map_err(refused)??;
        let none = Credentials::default();
        let facts: Facts = match copy.facts(None).await {
            Ok(facts) => record(&facts.map_err(|error| failure(&error))?)?,
            Err(gone) => return Err(refused(gone.to_string())),
        };
        // drydock-part's interface has the calls that the providers in files make so far.
        if facts.ports.push_access || facts.ports.journal {
            return Err(refused("a provider file cannot offer push access or a journal yet"));
        }
        let readiness = Mutex::new([(whose(&none), facts.readiness.clone())].into());
        let (name, configuration) = (name.to_owned(), configuration.clone());
        Ok(Self { name, configuration, form, calls: tokio::sync::Mutex::new(copy), facts: Mutex::new(facts), readiness })
    }
    /// The copy that takes calls: a new one if the last has gone.
    async fn copy(&self) -> Result<Arc<dyn Copy>> {
        let mut copy = self.calls.lock().await;
        if let Some(gone) = copy.gone() {
            tracing::warn!(provider = %self.name, "starting the provider file again: {gone}");
            *copy = self.another(None).await?;
        }
        Ok(copy.clone())
    }
    /// The copy for one relay or feed.
    async fn own_copy(&self) -> Result<Arc<dyn Copy>> {
        let copy = self.copy().await?;
        if matches!(self.form, Form::Native { .. }) {
            return Ok(copy);
        }
        let state = finished(Call::Reads, copy.handover().await).and_then(|state| record(&state))?;
        self.another(state).await
    }
    async fn another(&self, state: Option<serde_json::Value>) -> Result<Arc<dyn Copy>> {
        let started = started(&self.name, &self.configuration, &self.form, state).await;
        started.map_err(|reason| ProtocolError::unavailable(format!("starting the provider file: {reason}"), None))?
    }
    async fn ask<T>(&self, call: Call, ask: impl FnOnce(&dyn Part) -> Answer<std::result::Result<T, String>>) -> Result<T> {
        finished(call, ask(&*self.copy().await?).await)
    }
    async fn record<T: DeserializeOwned>(
        &self,
        call: Call,
        ask: impl FnOnce(&dyn Part) -> Answer<std::result::Result<String, String>>,
    ) -> Result<T> {
        record(&self.ask(call, ask).await?)
    }
    fn facts(&self) -> MutexGuard<'_, Facts> {
        lock(&self.facts)
    }
}
fn finished<T>(call: Call, answer: std::result::Result<std::result::Result<T, String>, Gone>) -> Result<T> {
    match answer {
        Ok(answer) => answer.map_err(|error| failure(&error)),
        Err(gone) => Err(unfinished(call, gone)),
    }
}
/// A stream both ways through `ask`.
async fn both_ways(call: Call, ask: impl FnOnce(Reader) -> Answer<std::result::Result<Reader, String>>) -> Result<ByteStream> {
    let (writer, input) = pipe(WAITING);
    let reader = finished(call, ask(input).await)?;
    Ok(Box::new(Exchange { joined: Some(Joined { reader, writer }), written: false }))
}
struct Exchange {
    joined: Option<Joined>,
    /// The client has said it writes no more.
    written: bool,
}
impl Exchange {
    fn joined(self: Pin<&mut Self>) -> Pin<&mut Joined> {
        Pin::new(self.get_mut().joined.as_mut().expect("taken only by drop"))
    }
}
impl AsyncRead for Exchange {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        self.joined().poll_read(cx, buffer)
    }
}
impl AsyncWrite for Exchange {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        self.joined().poll_write(cx, bytes)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.joined().poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.written = true;
        self.joined().poll_shutdown(cx)
    }
}
impl Drop for Exchange {
    /// What the client wrote last still arrives: an input that ends in failure is written out by
    /// the copy, which then ends its answer. Dropping the answer cancels the call at once.
    fn drop(&mut self) {
        let (Some(Joined { mut reader, mut writer }), false) = (self.joined.take(), self.written) else { return };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            writer.end(Err("the client has gone".into()));
            drop(writer);
            runtime.spawn(async move { tokio::io::copy(&mut reader, &mut tokio::io::sink()).await });
        }
    }
}

#[async_trait]
impl Provider for Loaded {
    fn operations(&self) -> Operations<'_> {
        let facts = self.facts();
        let ports = facts.ports;
        Operations {
            exec: ports.exec.then_some(self),
            suspend_resume: ports.suspend_resume.then_some(self),
            pause: ports.pause.then_some(self),
            export: ports.export.then_some(self),
            usage: ports.usage.then_some(self),
            quota: ports.quota.then_some(self),
            files: ports.files.then_some(self),
            push_access: None,
            events: facts.events.then_some(self),
            feed: ports.feed.then_some(self),
            streams: ports.streams.then_some(self),
            mounts: facts.mounts.then_some(self),
            journal: None,
        }
    }
    fn capabilities(&self) -> Capabilities {
        self.facts().capabilities.clone()
    }
    fn ways_in(&self) -> Vec<WayIn> {
        self.facts().ways_in.clone()
    }
    fn readiness(&self, c: &Credentials) -> Readiness {
        let (whose, known) = (whose(c), lock(&self.readiness));
        let found = known.iter().find(|(other, _)| *other == whose).map(|(_, readiness)| readiness.clone());
        found.unwrap_or_else(|| Readiness::Unknown { reason: "the provider file has not been asked yet".into() })
    }
    async fn refresh_readiness(&self, c: &Credentials) {
        let readiness = match self.record::<Facts>(Call::Reads, |part| part.facts(credential(c))).await {
            Ok(facts) => {
                let readiness = facts.readiness.clone();
                *self.facts() = facts;
                readiness
            }
            Err(error) => Readiness::Unknown { reason: error.to_string() },
        };
        let (whose, mut known) = (whose(c), lock(&self.readiness));
        known.retain(|(other, _)| *other != whose);
        known.push_front((whose, readiness));
        known.truncate(READINESS);
    }
    fn rate_limits(&self) -> Vec<RateLimit> {
        self.facts().rate_limits.clone()
    }
    fn devices(&self) -> Vec<OfferedDevice> {
        self.facts().devices.clone()
    }
    fn time_limits(&self) -> Vec<TimeLimit> {
        self.facts().time_limits.clone()
    }
    async fn prepare(&self, request: PrepareRequest, c: &Credentials) -> Result<Prepared> {
        self.record(Call::Changes, |part| part.prepare(json(&request), credential(c))).await
    }
    async fn provision(&self, request: ProvisionRequest, c: &Credentials) -> ProvisionResult {
        let copy = self.copy().await?;
        match copy.provision(json(&request), credential(c)).await {
            Ok(Ok(provided)) => {
                let records::Provided { created, environment } = record(&provided).map_err(ProvisionFailure::unknown)?;
                Ok(Provisioned::new(created, environment))
            }
            Ok(Err(failure)) => Err(record(&failure).unwrap_or_else(ProvisionFailure::unknown)),
            Err(gone) => Err(ProvisionFailure::unknown(unfinished(Call::Changes, gone))),
        }
    }
    async fn list(&self, c: &Credentials) -> Result<Vec<Environment>> {
        self.record(Call::Reads, |part| part.list(credential(c))).await
    }
    async fn inspect(&self, id: &str, c: &Credentials) -> Result<Environment> {
        self.record(Call::Reads, |part| part.inspect(id.into(), credential(c))).await
    }
    async fn destroy(&self, id: &str, c: &Credentials) -> Result<()> {
        self.ask(Call::Changes, |part| part.destroy(id.into(), credential(c))).await
    }
    async fn reach(&self, id: &str, c: &Credentials) -> Result<drydock_protocol::Reach> {
        self.record(Call::Reads, |part| part.reach(id.into(), credential(c))).await
    }
    async fn relay(&self, id: &str, c: &Credentials) -> Result<ByteStream> {
        let copy = self.own_copy().await?;
        both_ways(Call::Reads, |input| copy.relay(id.into(), input, credential(c))).await
    }
}
#[async_trait]
impl Exec for Loaded {
    async fn exec(&self, id: &str, request: ExecRequest, c: &Credentials) -> Result<ByteStream> {
        let copy = self.copy().await?;
        both_ways(Call::Changes, |input| copy.exec(id.into(), json(&request), input, credential(c))).await
    }
}
#[async_trait]
impl GuestFiles for Loaded {
    async fn put(&self, id: &str, file: GuestFile, bytes: Bytes, c: &Credentials) -> Result<()> {
        self.ask(Call::Changes, |part| part.put(id.into(), json(&file), bytes.into(), credential(c))).await
    }
}
#[async_trait]
impl SuspendResume for Loaded {
    async fn suspend(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.record(Call::Changes, |part| part.suspend(id.into(), credential(c))).await
    }
    async fn resume(&self, id: &str, token: ResumeToken, c: &Credentials) -> Result<()> {
        self.ask(Call::Changes, |part| part.resume(id.into(), json(&token), credential(c))).await
    }
}
#[async_trait]
impl Pause for Loaded {
    async fn pause(&self, id: &str, c: &Credentials) -> Result<ResumeToken> {
        self.record(Call::Changes, |part| part.pause(id.into(), credential(c))).await
    }
}
#[async_trait]
impl ExportOperation for Loaded {
    async fn export(&self, id: &str, c: &Credentials) -> Result<Export> {
        self.record(Call::Changes, |part| part.export_image(id.into(), credential(c))).await
    }
}
#[async_trait]
impl UsageOperation for Loaded {
    async fn usage(&self, period: Period, c: &Credentials) -> Result<Usage> {
        self.record(Call::Reads, |part| part.usage(json(&period), credential(c))).await
    }
}
#[async_trait]
impl QuotaOperation for Loaded {
    async fn quota(&self, c: &Credentials) -> Result<Quota> {
        self.record(Call::Reads, |part| part.quota(credential(c))).await
    }
}
#[async_trait]
impl VendorEvents for Loaded {
    async fn event(&self, delivery: VendorDelivery) -> Result<Vec<VendorObservation>> {
        self.record(Call::Reads, |part| part.event(json(&delivery))).await
    }
}
#[async_trait]
impl VendorFeed for Loaded {
    async fn open(&self, c: &Credentials) -> Result<ByteStream> {
        let copy = self.own_copy().await?;
        let reader = finished(Call::Reads, copy.feed(credential(c)).await)?;
        // Nothing is written to a feed.
        Ok(Box::new(Joined { reader, writer: pipe(1).0 }))
    }
}
#[async_trait]
impl Mounts for Loaded {
    async fn attach(&self, id: &str, mount: Mount, c: &Credentials) -> Result<bool> {
        self.ask(Call::Changes, |part| part.attach(id.into(), json(&mount), credential(c))).await
    }
    async fn detach(&self, id: &str, target: &str, c: &Credentials) -> Result<()> {
        self.ask(Call::Changes, |part| part.detach(id.into(), target.into(), credential(c))).await
    }
}
#[async_trait]
impl Streams for Loaded {
    async fn open(&self, endpoint: &Carried, c: &Credentials) -> Result<ByteStream> {
        let copy = self.copy().await?;
        both_ways(Call::Reads, |input| copy.carry(json(endpoint), input, credential(c))).await
    }
}
