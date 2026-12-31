//! The calls' native form: arguments and answers as postcard, and streams beside them.
use crate::{Answer, Cross, Holds, Program, Provided};
use rigging_part::native::{self, Message, Peer, Serve};
use serde::{Serialize, de::DeserializeOwned};
use std::{convert::Infallible, sync::Arc};

/// The other side, called.
pub struct Far(pub Peer);
/// This side, answering.
pub struct Near<T: ?Sized>(pub Arc<T>);

fn pack<T: Cross<As<()>: Serialize>>(value: T) -> Message {
    let mut streams = Vec::new();
    let Ok(value) = value.out::<(), Infallible>(&mut |reader| {
        streams.push(reader);
        Ok(())
    });
    Message { bytes: postcard::to_stdvec(&value).expect("what crosses serializes"), streams }
}
fn unpack<T: Cross<As<()>: DeserializeOwned>>(message: Message) -> T {
    let value = postcard::from_bytes(&message.bytes).expect("the interface is the same on both sides");
    let mut streams = message.streams.into_iter();
    let Ok(value) = T::back::<(), Infallible>(value, &mut |()| Ok(streams.next().expect("as many as were sent")));
    value
}
impl Far {
    pub(crate) fn call<A, R>(&self, method: u32, arguments: A) -> Answer<R>
    where
        A: Cross<As<()>: Serialize>,
        R: Cross<As<()>: DeserializeOwned>,
    {
        let (peer, message) = (self.0.clone(), pack(arguments));
        Box::pin(async move { Ok(unpack(peer.call(method, message).await?)) })
    }
}
pub(crate) fn serve<A, R>(message: Message, call: impl FnOnce(A) -> Answer<R>) -> native::Answer
where
    A: Cross<As<()>: DeserializeOwned>,
    R: Cross<As<()>: Serialize>,
{
    let answer = call(unpack(message));
    // Its copy has gone, so nobody waits for the answer.
    Box::pin(async { answer.await.map(pack).unwrap_or_default() })
}
/// What a library's copy answers with.
#[doc(hidden)]
pub fn provided<H: Holds>(program: Peer) -> Arc<dyn Serve> {
    let part: Arc<dyn crate::Part> = Arc::new(Arc::new(Provided::new::<H>(Arc::new(Far(program)) as Arc<dyn Program>)));
    Arc::new(Near(part))
}
