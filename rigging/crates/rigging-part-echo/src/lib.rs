//! The part that `rigging-part`'s own tests load. Its feature `second` is another version of it.
pub const INTERFACE: &str = "native table 1, echo 1";
/// Answers with this file's version, the message's bytes and its streams.
pub const ECHO: u32 = 0;
pub const PANIC: u32 = 1;
/// Never answers. Once it is cancelled it calls the program's [`CANCELLED`].
pub const WAIT: u32 = 2;
/// Answers what the program answers to the same message.
pub const ASK: u32 = 3;
pub const CANCELLED: u32 = 4;
pub const VERSION: u8 = if cfg!(feature = "second") { 2 } else { 1 };

#[cfg(not(target_family = "wasm"))]
mod native {
    use super::*;
    use rigging_part::native::{Answer, Message, Peer, Serve};
    use std::sync::Arc;

    rigging_part::native_part!(INTERFACE, |program| Arc::new(Echo(program)));

    struct Echo(Peer);
    struct Tell(Peer);
    impl Drop for Tell {
        fn drop(&mut self) {
            let program = self.0.clone();
            tokio::spawn(async move { program.call(CANCELLED, Message::default()).await });
        }
    }
    impl Serve for Echo {
        fn call(&self, method: u32, mut message: Message) -> Answer {
            let program = self.0.clone();
            Box::pin(async move {
                match method {
                    ECHO => {
                        message.bytes.insert(0, VERSION);
                        message
                    }
                    PANIC => panic!("asked to"),
                    WAIT => {
                        let _tell = Tell(program);
                        std::future::pending().await
                    }
                    _ => program.call(method, message).await.unwrap_or_default(),
                }
            })
        }
    }
}
