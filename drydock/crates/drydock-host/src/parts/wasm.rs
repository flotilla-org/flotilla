//! The calls' WebAssembly form, over wasmtime.
use super::reach::Reach;
use drydock_part::{Answer, Cross, Gone, Program as _, wasm_host};
use futures::future::BoxFuture;
use rigging_part_wasm::{Body, Copy, Engine, Exports, Part, State, lift, lower};
use std::time::Duration;
use wasmtime::{
    Result, Store,
    component::{Accessor, Component, HasSelf, Instance},
};

type Held = State<Reach>;
/// A copy, for drydock-part's calls.
#[derive(Clone)]
pub struct WasmCopy(pub Copy<Reach, Provider>);
wasm_host!(Held, WasmCopy);
use exports::drydock::provider::part::Guest;

impl Exports<Reach> for Provider {
    fn bind(store: &mut Store<Held>, instance: &Instance) -> Result<Self> {
        Provider::new(store, instance)
    }
    async fn cancel(&self, accessor: &Accessor<Held>, call: u64) -> Result<()> {
        self.drydock_provider_part().call_cancel(accessor, call).await
    }
}
pub fn link(engine: &Engine, component: &Component) -> std::result::Result<Part<Reach>, String> {
    Part::new(engine, component, |linker| Provider::add_to_linker::<_, HasSelf<Held>>(linker, |state| state))
}
pub async fn start(part: &Part<Reach>, reach: Reach, limit: Duration) -> std::result::Result<WasmCopy, Gone> {
    let name = reach.name().to_owned();
    part.start(reach, limit, move |line| tracing::info!(provider = %name, "{line}")).await.map(WasmCopy)
}

/// Answers a call of the copy's.
///
/// Boxed because rustc cannot see that the caller's future is `Send` with `A` inside this one's type.
fn imported<'a, T: Send + 'static, A: Cross, R: Cross>(
    accessor: &'a Accessor<T, HasSelf<Held>>,
    arguments: A::As<Body>,
    call: impl FnOnce(&Reach, A) -> Answer<R> + Send + 'a,
) -> BoxFuture<'a, Result<R::As<Body>>> {
    Box::pin(async move {
        let answer = accessor.with(|mut store| {
            let (reach, fate) = (store.get().data.clone(), store.get().fate.clone());
            let arguments = A::back::<Body, wasmtime::Error>(arguments, &mut |body| lift(&mut store, body, &fate))?;
            Result::<_>::Ok(call(&reach, arguments))
        })?;
        let answer = answer.await?;
        accessor.with(|mut store| answer.out::<Body, _>(&mut |reader| lower(&mut store, reader)))
    })
}
/// Calls the copy.
fn exported<A: Cross, R: Cross>(
    copy: &WasmCopy,
    arguments: A,
    call: impl for<'a> FnOnce(&'a Guest, &'a Accessor<Held>, u64, A::As<Body>) -> BoxFuture<'a, Result<R::As<Body>>> + Send + 'static,
) -> Answer<R> {
    let copy = copy.clone();
    Box::pin(async move {
        let (answer, open) = copy
            .0
            .call(|accessor, provider, number| {
                Box::pin(async move {
                    let arguments = accessor.with(|mut store| arguments.out::<Body, _>(&mut |reader| lower(&mut store, reader)))?;
                    let answer = call(provider.drydock_provider_part(), accessor, number, arguments).await?;
                    accessor.with(|mut store| {
                        let fate = store.data_mut().fate.clone();
                        R::back::<Body, _>(answer, &mut |body| lift(&mut store, body, &fate))
                    })
                })
            })
            .await?;
        // An answer has one stream at most, which holds its call open.
        let mut open = Some(open);
        let held = answer.out::<drydock_part::Reader, Gone>(&mut |reader| Ok(open.take().expect("one stream").hold(reader)))?;
        if let Some(open) = open {
            open.done();
        }
        R::back(held, &mut Ok)
    })
}
