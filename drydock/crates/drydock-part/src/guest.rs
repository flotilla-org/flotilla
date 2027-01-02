//! The calls' WebAssembly form in a provider file.
use crate::{Answer, Cross, Holds, Part as _, Provided};
use futures::channel::oneshot;
use rigging_part::Gone;
use rigging_part_wasm::guest;
use std::{
    convert::Infallible,
    marker::PhantomData,
    sync::{Arc, OnceLock},
};

wit_bindgen::generate!({ path: "wit", world: "provider", generate_all, pub_export_macro: true, default_bindings_module: "drydock_part::guest" });
use drydock::provider::program;
use exports::drydock::provider::part::Body;

/// The component's calls, answered by the provider `M` holds.
pub struct Component<M>(PhantomData<M>);
/// drydock-host's calls.
struct Imports;

fn out<T: Cross>(value: T) -> T::As<Body> {
    let Ok(value) = value.out::<Body, Infallible>(&mut |reader| {
        let (bytes, stream) = wit_stream::new();
        let (ended, end) = wit_future::new(|| Err("cancelled".into()));
        guest::lower(reader, (bytes, ended));
        Ok((stream, end))
    });
    value
}
fn back<T: Cross>(value: T::As<Body>) -> T {
    let Ok(value) = T::back::<Body, Infallible>(value, &mut |body| Ok(guest::lift(body)));
    value
}
/// Answers a call; none if it is cancelled.
async fn run<M: Holds, A: Cross, R: Cross>(
    call: u64,
    arguments: A::As<Body>,
    answer: impl FnOnce(&Arc<Provided>, A) -> Answer<R>,
) -> Option<R::As<Body>> {
    // An instance is one copy. Not a `thread_local!`, of which each call has its own.
    static PROVIDED: OnceLock<Arc<Provided>> = OnceLock::new();
    let provided = PROVIDED.get_or_init(|| Arc::new(Provided::new::<M>(Arc::new(Imports))));
    guest::call(call, async {
        let answer = answer(provided, back(arguments)).await;
        out(answer.expect("a provider's own answer"))
    })
    .await
}
/// Calls drydock-host. The import's own future is not Send, and a provider's must be.
fn import<A: Cross, R: Cross, F>(arguments: A, call: impl FnOnce(A::As<Body>) -> F + 'static) -> Answer<R>
where
    F: Future<Output = R::As<Body>>,
{
    let (mut answer, answered) = oneshot::channel();
    guest::spawn(async move {
        let called = async { back::<R>(call(out(arguments)).await) };
        let value = tokio::select! {
            value = called => value,
            () = answer.cancellation() => return,
        };
        let _ = answer.send(value);
    });
    Box::pin(async { answered.await.map_err(|_| Gone("the call was cancelled".into())) })
}
include!(concat!(env!("OUT_DIR"), "/guest.rs"));
