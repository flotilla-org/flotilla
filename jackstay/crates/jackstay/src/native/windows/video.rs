//! A Windows video track: D3D11 frames with their CPU mirror, or CPU frames
//! only, offered and served as v3 track forms
//! (docs/design/native-video-tracks.md).

use std::sync::Mutex;

use super::{
    AdapterInfo,
    publisher::D3d11Publisher,
    setup::{D3d11Producer, SetupError, serve_d3d11_with_doorbell},
};
use crate::{
    acquisition::{
        mirror::CpuMirror,
        socket::SocketError,
        video::{ServeError, Video},
    },
    audio::VideoBell,
    handshake::{
        Form,
        video::{Descriptor, Format, Offered},
    },
    local::Stream,
};

/// What a video track publishes into: a D3D11 arena and the CPU mirror that
/// serves `cpu` consumers from it, or a CPU arena alone. Clones share both.
#[derive(Clone)]
pub struct VideoPublication {
    d3d11: Option<(D3d11Producer, AdapterInfo)>,
    cpu: CpuMirror,
}

impl VideoPublication {
    /// D3D11 frames, mirrored into `cpu` while CPU consumers are served.
    #[must_use]
    pub fn d3d11(producer: D3d11Producer, cpu: CpuMirror) -> Self {
        let adapter = producer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .backend()
            .device()
            .adapter()
            .clone();
        Self {
            d3d11: Some((producer, adapter)),
            cpu,
        }
    }

    /// CPU frames only.
    #[must_use]
    pub fn cpu_only(cpu: CpuMirror) -> Self {
        Self { d3d11: None, cpu }
    }

    /// The D3D11 arena and its adapter, if frames are D3D11 textures.
    #[must_use]
    pub fn d3d11_producer(&self) -> Option<(&D3d11Producer, &AdapterInfo)> {
        self.d3d11.as_ref().map(|(producer, adapter)| (producer, adapter))
    }

    /// The CPU arena: the mirror, or the only arena.
    #[must_use]
    pub fn cpu(&self) -> &CpuMirror {
        &self.cpu
    }

    /// The video track's descriptor: `d3d11` on this adapter first where
    /// frames are textures, then `cpu`.
    #[must_use]
    pub fn descriptor(&self) -> Descriptor {
        let d3d11 = self.d3d11.as_ref().map(|(_, adapter)| Offered {
            formats: vec![Format::Bgra8],
            adapter: Some(adapter.luid.to_bytes()),
            ..Offered::new(Form::D3d11)
        });
        let cpu = Offered {
            formats: vec![Format::Bgra8],
            ..Offered::new(Form::Cpu)
        };
        Descriptor {
            forms: d3d11.into_iter().chain([cpu]).collect(),
        }
    }

    /// Serve the admitted form's setup on the video track's media stream
    /// until EOF: D3D11 setup for `d3d11`, CPU setup (counted as mirror
    /// demand) for `cpu`. `bell` is `handshake::Accepted::video_bell`.
    pub fn serve(&self, media: Stream, form: Form, bell: Option<VideoBell>) -> Result<(), SetupError> {
        match (form, &self.d3d11) {
            (Form::D3d11, Some((producer, _))) => serve_d3d11_with_doorbell(media, std::sync::Arc::clone(producer), bell),
            (Form::Cpu, _) => Ok(self.cpu.serve(media, bell)?),
            _ => Err(SocketError::Protocol("video form not published").into()),
        }
    }
}

impl Video for VideoPublication {
    fn descriptor(&self) -> Descriptor {
        VideoPublication::descriptor(self)
    }

    fn serve(&self, media: Stream, form: Form, bell: Option<VideoBell>) -> Result<(), ServeError> {
        Ok(VideoPublication::serve(self, media, form, bell)?)
    }
}

/// A borrowed-publish source's video track. Serving takes the lock only to
/// clone the publication.
impl Video for Mutex<D3d11Publisher> {
    fn descriptor(&self) -> Descriptor {
        lock(self).video().descriptor()
    }

    fn serve(&self, media: Stream, form: Form, bell: Option<VideoBell>) -> Result<(), ServeError> {
        let video = lock(self).video();
        Ok(video.serve(media, form, bell)?)
    }

    fn prime(&self) -> Result<(), ServeError> {
        Ok(lock(self).prime()?)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
