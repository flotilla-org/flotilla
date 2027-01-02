//! A platform the crate has no layer for yet.
use std::rc::Rc;

use crate::core::Core;
use crate::platform::Platform;
use crate::{App, Options, Unsupported, Wm};

pub(crate) fn run<A: App + 'static>(_: Options, _: impl FnOnce(&mut Wm) -> A + 'static) -> ! {
    panic!("rigging-window has no layer for this platform")
}

pub(crate) fn stepped(_: Options) -> Result<(Rc<Core>, Rc<dyn Platform>), Unsupported> {
    Err(Unsupported)
}
