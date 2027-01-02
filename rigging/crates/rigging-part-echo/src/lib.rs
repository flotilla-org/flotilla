//! The part that `rigging-part`'s own tests load. Its feature `second` is another version of it.
pub const INTERFACE: &str = "native table 1, echo 1";
pub const WASM_INTERFACE: &str = "echo 1";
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

#[cfg(target_family = "wasm")]
mod wasm {
    use super::*;
    use exports::rigging::echo::part::{Body, Guest};
    use rigging::echo::program;
    use rigging_part_wasm::guest;

    wit_bindgen::generate!({ world: "echo", generate_all });
    rigging_part::interface!(WASM_INTERFACE);

    fn lower(reader: rigging_part::Reader) -> Body {
        let (bytes, stream) = wit_stream::new();
        let (ended, end) = wit_future::new(|| Err("cancelled".into()));
        guest::lower(reader, (bytes, ended));
        (stream, end)
    }
    struct Tell;
    impl Drop for Tell {
        fn drop(&mut self) {
            // Not of the call, which has ended.
            wit_bindgen::spawn_local(program::cancelled());
        }
    }
    struct Echo;
    impl Guest for Echo {
        async fn version(_: u64) -> u8 {
            VERSION
        }
        async fn echo(call: u64, input: Body) -> Body {
            guest::call(call, async { lower(guest::lift(input)) }).await.expect("only a dropped call is cancelled")
        }
        async fn ask(_: u64, text: String, input: Body) -> (String, Body) {
            (program::ask(text).await, program::back(input).await)
        }
        async fn panic(_: u64) {
            panic!("asked to");
        }
        #[expect(clippy::empty_loop, reason = "what it is for")]
        async fn spin(_: u64) {
            loop {}
        }
        async fn wait(call: u64) {
            guest::call(call, async {
                let _tell = Tell;
                std::future::pending().await
            })
            .await
            .unwrap_or_default()
        }
        async fn cancel(call: u64) {
            guest::cancel(call);
        }
    }
    export!(Echo);
}
