//! A Drydock provider as a file that drydock-host loads, native or WebAssembly.
//!
//! wit/provider.wit describes the calls and streams, and the build script writes the code that
//! connects them. Records cross as JSON. A provider's own code knows none of this: a crate that
//! makes a file of one is [`part!`] and nothing else.
mod cross;
mod frames;
#[cfg(target_family = "wasm")]
#[doc(hidden)]
pub mod guest;
#[cfg(test)]
#[path = "../build/hash.rs"]
mod hash;
#[cfg(not(target_family = "wasm"))]
pub mod native;
mod provided;
mod reached;
pub mod records;
pub use cross::Cross;
pub use drydock_provider::Module;
pub use frames::carry;
use futures::future::BoxFuture;
pub use provided::Provided;
pub use reached::{Crossing, Reached, crossed};
#[doc(hidden)]
pub use rigging_part;
pub use rigging_part::{Gone, Reader};
use std::sync::Arc;

#[allow(clippy::type_complexity, reason = "the types are the WIT's")]
mod calls {
    include!(concat!(env!("OUT_DIR"), "/calls.rs"));
}
pub use calls::*;
include!(concat!(env!("OUT_DIR"), "/host.rs"));

/// A call's answer, or why its copy has gone.
pub type Answer<T> = BoxFuture<'static, Result<T, Gone>>;

/// The module that a provider file holds.
pub trait Holds: 'static {
    /// Its name in settings.
    const NAME: &str;
    fn module() -> Arc<dyn Module>;
}

/// Makes this `cdylib` crate a file that holds `$module`, a [`Module`] value, as `$name`.
#[macro_export]
macro_rules! part {
    ($name:expr, $module:expr) => {
        struct Held;
        impl $crate::Holds for Held {
            const NAME: &str = $name;
            fn module() -> ::std::sync::Arc<dyn $crate::Module> {
                ::std::sync::Arc::new($module)
            }
        }
        #[cfg(not(target_family = "wasm"))]
        $crate::rigging_part::native_part!($crate::NATIVE_INTERFACE, $crate::native::provided::<Held>);
        #[cfg(target_family = "wasm")]
        const _: () = {
            $crate::rigging_part::interface!($crate::INTERFACE);
            type Exported = $crate::guest::Component<Held>;
    $crate::guest::export!(Exported with_types_in $crate::guest);
        };
    };
}

/// A provider file writes its log to standard error, as drydock-host does.
fn log(filter: &str) {
    use tracing_subscriber::{filter::Targets, fmt, layer::SubscriberExt, util::SubscriberInitExt};
    let written = fmt::layer().with_ansi(false).with_writer(std::io::stderr);
    let filter: Targets = filter.parse().unwrap_or_else(|_| Targets::new().with_default(tracing_subscriber::filter::LevelFilter::INFO));
    #[cfg(target_family = "wasm")]
    let written = written.without_time();
    // Already set by an earlier copy of the same library.
    let _ = tracing_subscriber::registry().with(filter).with(written).try_init();
}
