//! A video track's publication as a source serves it: the forms it offers
//! and the setup of whichever form a consumer was admitted to
//! (docs/design/native-video-tracks.md). Sources and scaffolding such as
//! `jackstay-producer` hold an `Arc<dyn Video>` and stay the same on every
//! platform; each platform's native publication implements it.

use super::mirror::CpuMirror;
use crate::{
    audio::VideoBell,
    handshake::{Form, video::Descriptor},
    local::Stream,
};

/// Why serving a form ended other than at EOF.
pub type ServeError = Box<dyn std::error::Error + Send + Sync>;

/// What a video track publishes into.
pub trait Video: Send + Sync {
    /// The video track's descriptor: its forms, in preference order.
    fn descriptor(&self) -> Descriptor;

    /// Serve the admitted form's setup on the video track's media stream
    /// until EOF. `bell` is `handshake::Accepted::video_bell`.
    fn serve(&self, media: Stream, form: Form, bell: Option<VideoBell>) -> Result<(), ServeError>;

    /// Called between frames by the source's pump: if a CPU consumer has
    /// just begun, copy the newest native frame into the CPU mirror once, so
    /// a source whose content stays still still reaches it.
    fn prime(&self) -> Result<(), ServeError> {
        Ok(())
    }
}

/// CPU frames only, from the source's own CPU arena.
impl Video for CpuMirror {
    fn descriptor(&self) -> Descriptor {
        Descriptor::default()
    }

    fn serve(&self, media: Stream, form: Form, bell: Option<VideoBell>) -> Result<(), ServeError> {
        if form != Form::Cpu {
            return Err("video form not published".into());
        }
        Ok(CpuMirror::serve(self, media, bell)?)
    }
}
