//! Borrowed publish on D3D11: a source hands over a texture it only
//! borrows ([`D3d11CapturedFrame`]); Jackstay copies its region into a free
//! pool slot, signals the fence and rings the doorbell, and copies it into the
//! CPU mirror while CPU consumers are served
//! (docs/design/native-video-tracks.md). `WgcCapture` publishes through the
//! same pieces, mapping its mirror copies outside its own lock.

use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use ::windows::Win32::Graphics::{
    Direct3D11::{
        D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_FLAG_DO_NOT_WAIT, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_STAGING, ID3D11Texture2D,
    },
    Dxgi::DXGI_ERROR_WAS_STILL_DRAWING,
};

use super::{
    D3d11CapturedFrame, D3d11Device, D3d11FrameBackend, D3d11Slot, Rendered,
    capture::{CaptureArena, Publication, PublicationMode, PublicationPreference},
    failure,
    setup::D3d11Producer,
    video::VideoPublication,
};
use crate::{
    acquisition::{
        arena::{ArenaConfig, ArenaError, ArenaProducer, PublishOutcome, ReconfigurationStatus},
        mirror::{CpuMirror, MirrorWriter},
    },
    error::Result,
    model::{ColorSpace, PixelFormat},
    native::{NativeStreamParams, arena::NativeArenaProducer},
};

/// How long a mirror copy may take to reach the CPU.
pub(super) const MAP_TIMEOUT: Duration = Duration::from_secs(5);

/// CPU publication: the only arena, or a D3D11 publication's mirror.
pub(super) struct Cpu {
    pub(super) writer: MirrorWriter,
    /// Free staging textures of the newest frame size. A readback in flight
    /// owns one (and a row buffer), so overlapping frames never share them.
    pub(super) staging: Vec<(u32, u32, ID3D11Texture2D)>,
    /// A mirror's newest published timestamp: an older copy is never
    /// published after a newer one. (A CPU-only publication uses the
    /// engine's.)
    pub(super) last_timestamp: u64,
    /// A mirror's copy of the newest published frame was dropped (its arena
    /// was being replaced, or had no free slot): [`Publisher::prime`] copies
    /// the newest D3D11 frame until one publishes, since a static source
    /// sends no other.
    pub(super) missed: bool,
}

pub(super) enum Publisher {
    /// D3D11 frames, copied into `mirror` while CPU consumers are served.
    D3d11 {
        producer: D3d11Producer,
        mirror: Box<Cpu>,
    },
    Cpu(Box<Cpu>),
}

pub(super) fn stream_params(size: (u32, u32)) -> NativeStreamParams {
    NativeStreamParams {
        width: size.0,
        height: size.1,
        pixel_format: PixelFormat::Bgra8Unorm,
        color_space: ColorSpace::Srgb,
        modifier: 0,
    }
}

/// A CPU frame whose copy into a staging texture is queued. It is mapped
/// without the capture lock, then published by [`Cpu::finish`].
pub(super) struct Readback {
    staging: (u32, u32, ID3D11Texture2D),
    buffer: Vec<u8>,
    pub(super) timestamp_ns: u64,
}

impl Readback {
    /// Wait for the queued copy (holding the device context only per poll)
    /// and copy its rows into the reused buffer.
    pub(super) fn map(&mut self, device: &D3d11Device, timeout: Duration) -> Result<()> {
        let (width, height, staging) = &self.staging;
        let row = *width as usize * 4;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            {
                let context = device.context();
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                // SAFETY: the staging texture belongs to this device; the
                // context is locked; DO_NOT_WAIT never blocks on the GPU.
                match unsafe { context.Map(staging, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut mapped)) } {
                    Ok(()) => {
                        for (y, target) in self.buffer.chunks_exact_mut(row).take(*height as usize).enumerate() {
                            // SAFETY: the mapping holds `height` rows of `RowPitch >= row` bytes.
                            target.copy_from_slice(unsafe {
                                std::slice::from_raw_parts(mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize), row)
                            });
                        }
                        // SAFETY: mapped above on this locked context.
                        unsafe { context.Unmap(staging, 0) };
                        return Ok(());
                    }
                    Err(error) if error.code() == DXGI_ERROR_WAS_STILL_DRAWING => {}
                    Err(error) => return Err(failure("cpu-map", error)),
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(failure("cpu-map", "the staging copy did not complete"));
            }
            std::thread::sleep(Duration::from_micros(250));
        }
    }
}

pub(super) enum Staged {
    Published,
    Dropped,
    Readback(Readback),
}

impl Publisher {
    pub(super) fn new(
        device: &Arc<D3d11Device>,
        arena: &CaptureArena,
        preference: PublicationPreference,
        size: (u32, u32),
    ) -> Result<(Self, PublicationMode)> {
        let arena = *arena;
        let config = |payload_capacity| ArenaConfig {
            resource_capacity: arena.resource_capacity,
            retained_history: arena.retained_history,
            producer_reserve: arena.producer_reserve,
            payload_capacity,
            memory_budget: arena.memory_budget,
            max_incarnations: arena.max_incarnations,
            drain_timeout: arena.drain_timeout,
        };
        let cpu_reason = match preference {
            PublicationPreference::Cpu => Some("CPU publication requested".to_owned()),
            PublicationPreference::D3d11 => device
                .probe_shared_fences()
                .err()
                .map(|error| format!("shared ID3D11Fence unavailable on adapter {}: {error}", device.luid())),
        };
        let cpu = |mirror: CpuMirror, size| {
            Box::new(Cpu {
                writer: MirrorWriter::new(mirror, size, PixelFormat::Bgra8Unorm, ColorSpace::Srgb),
                staging: Vec::new(),
                last_timestamp: 0,
                missed: false,
            })
        };
        if let Some(reason) = cpu_reason {
            let producer = ArenaProducer::new(config(size.0 as usize * size.1 as usize * 4)).map_err(arena_failure)?;
            return Ok((
                Self::Cpu(cpu(CpuMirror::always(Arc::new(Mutex::new(producer))), size)),
                PublicationMode::Cpu {
                    adapter: device.adapter().clone(),
                    reason,
                },
            ));
        }
        let producer =
            NativeArenaProducer::new(D3d11FrameBackend::new(Arc::clone(device)), stream_params(size), config(0)).map_err(arena_failure)?;
        // The mirror holds one pixel until a CPU consumer is served: it is
        // sized to frames only on demand.
        let mirror = ArenaProducer::new(config(4)).map_err(arena_failure)?;
        Ok((
            Self::D3d11 {
                producer: Arc::new(Mutex::new(producer)),
                mirror: cpu(CpuMirror::new(Arc::new(Mutex::new(mirror))), (1, 1)),
            },
            PublicationMode::D3d11 {
                adapter: device.adapter().clone(),
            },
        ))
    }

    pub(super) fn publication(&self) -> Publication {
        match self {
            Self::D3d11 { producer, .. } => Publication::D3d11(Arc::clone(producer)),
            Self::Cpu(cpu) => Publication::Cpu(Arc::clone(cpu.writer.mirror().producer())),
        }
    }

    pub(super) fn video(&self) -> VideoPublication {
        match self {
            Self::D3d11 { producer, mirror } => VideoPublication::d3d11(Arc::clone(producer), mirror.writer.mirror().clone()),
            Self::Cpu(cpu) => VideoPublication::cpu_only(cpu.writer.mirror().clone()),
        }
    }

    pub(super) fn size(&self) -> (u32, u32) {
        match self {
            Self::D3d11 { producer, .. } => {
                let producer = lock(producer);
                (producer.params().width, producer.params().height)
            }
            Self::Cpu(cpu) => cpu.writer.size(),
        }
    }

    pub(super) fn stop(&self) {
        match self {
            Self::D3d11 { producer, mirror } => {
                lock(producer).stop();
                mirror.writer.stop();
            }
            Self::Cpu(cpu) => cpu.writer.stop(),
        }
    }

    /// The CPU publication: a CPU-only arena or the D3D11 arena's mirror.
    pub(super) fn cpu_mut(&mut self) -> &mut Cpu {
        match self {
            Self::D3d11 { mirror, .. } => mirror,
            Self::Cpu(cpu) => cpu,
        }
    }

    /// Bring the arena to `size`; true once frames of that size can publish.
    /// A replacement paused for capacity completes before a newer size is
    /// proposed.
    pub(super) fn ready_for(&mut self, size: (u32, u32)) -> std::result::Result<bool, ArenaError> {
        match self {
            Self::D3d11 { producer, .. } => {
                let mut producer = lock(producer);
                loop {
                    if producer.reconfiguration_pending()
                        && !matches!(producer.advance_reconfiguration()?, ReconfigurationStatus::Ready { .. })
                    {
                        return Ok(false);
                    }
                    if (producer.params().width, producer.params().height) == size {
                        return Ok(true);
                    }
                    if !matches!(producer.reconfigure(stream_params(size))?, ReconfigurationStatus::Ready { .. }) {
                        return Ok(false);
                    }
                }
            }
            Self::Cpu(cpu) => cpu.writer.ready_for(size),
        }
    }

    /// Publish a D3D11 frame, or queue a CPU frame's staging copy.
    pub(super) fn stage(&mut self, device: &D3d11Device, frame: &D3d11CapturedFrame, timestamp_ns: u64) -> Result<Staged> {
        if !self.ready_for(frame.size()).map_err(arena_failure)? {
            if let Self::Cpu(cpu) = self {
                cpu.writer.drop_frame();
            }
            return Ok(Staged::Dropped);
        }
        match self {
            Self::D3d11 { producer, .. } => Ok(match lock(producer).publish(frame, timestamp_ns).map_err(arena_failure)? {
                PublishOutcome::Published { .. } => Staged::Published,
                PublishOutcome::Dropped => Staged::Dropped,
            }),
            Self::Cpu(cpu) => cpu.queue(device, frame, timestamp_ns).map(Staged::Readback),
        }
    }

    /// Queue a D3D11 publication's mirror copy of `frame`, while CPU
    /// consumers are served. Queued after the D3D11 copy, on the same context.
    pub(super) fn mirror(&mut self, device: &D3d11Device, frame: &D3d11CapturedFrame, timestamp_ns: u64) -> Result<Option<Readback>> {
        let Self::D3d11 { mirror, .. } = self else {
            return Ok(None);
        };
        if !mirror.writer.wanted() {
            return Ok(None);
        }
        if !mirror.writer.ready_for(frame.size()).map_err(arena_failure)? {
            mirror.writer.drop_frame();
            mirror.missed = true;
            return Ok(None);
        }
        mirror.queue(device, frame, timestamp_ns).map(Some)
    }

    /// Copy `frame` into the mirror now, mapping on this thread, while CPU
    /// consumers are served.
    pub(super) fn mirror_now(&mut self, device: &D3d11Device, frame: &D3d11CapturedFrame, timestamp_ns: u64) -> Result<()> {
        let Some(mut readback) = self.mirror(device, frame, timestamp_ns)? else {
            return Ok(());
        };
        let mapped = readback.map(device, MAP_TIMEOUT);
        self.cpu_mut().finish_mirror(readback, mapped)
    }

    /// Copy the newest published frame into the mirror when a CPU consumer
    /// has just begun, or while the mirror's last copy was dropped: the
    /// content may not change again.
    pub(super) fn prime(&mut self, device: &D3d11Device) -> Result<()> {
        let Self::D3d11 { mirror, .. } = self else {
            return Ok(());
        };
        let primed = mirror.writer.mirror().take_prime();
        if !mirror.writer.wanted() {
            // Nobody to catch up: the next consumer primes.
            mirror.missed = false;
            return Ok(());
        }
        if !primed && !mirror.missed {
            return Ok(());
        }
        self.mirror_latest(device)
    }

    /// Copy the newest published D3D11 frame into the mirror, while CPU
    /// consumers are served.
    fn mirror_latest(&mut self, device: &D3d11Device) -> Result<()> {
        let Self::D3d11 { producer, .. } = self else {
            return Ok(());
        };
        let latest = lock(producer)
            .latest()
            .and_then(|(pool, frame)| pool.texture(frame.slot_id).map(|texture| (texture.clone(), frame.timestamp_ns)));
        let Some((texture, timestamp_ns)) = latest else {
            return Ok(());
        };
        self.mirror_now(device, &D3d11CapturedFrame::new(texture), timestamp_ns)
    }

    /// The D3D11 arena a renderer can draw into; none on a CPU publication.
    fn slots(&self) -> Option<&D3d11Producer> {
        match self {
            Self::D3d11 { producer, .. } => Some(producer),
            Self::Cpu(_) => None,
        }
    }
}

impl Cpu {
    pub(super) fn queue(&mut self, device: &D3d11Device, frame: &D3d11CapturedFrame, timestamp_ns: u64) -> Result<Readback> {
        let (width, height) = frame.size();
        // Only the current size is kept: a resize frees the others, so
        // interactive resizing does not pile up staging textures.
        self.staging.retain(|(w, h, _)| (*w, *h) == (width, height));
        let staging = match self.staging.iter().position(|(w, h, _)| (*w, *h) == (width, height)) {
            Some(index) => self.staging.swap_remove(index),
            None => {
                let desc = D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..super::texture_desc(width, height, super::dxgi_format(PixelFormat::Bgra8Unorm)?, false)
                };
                let mut staging = None;
                // SAFETY: description and out pointer are live locals.
                unsafe { device.raw().CreateTexture2D(&desc, None, Some(&mut staging)) }.map_err(|error| failure("cpu-staging", error))?;
                (width, height, staging.ok_or_else(|| failure("cpu-staging", "no texture"))?)
            }
        };
        let region = D3D11_BOX {
            left: frame.left,
            top: frame.top,
            front: 0,
            right: frame.left + width,
            bottom: frame.top + height,
            back: 1,
        };
        {
            let context = device.context();
            // SAFETY: both textures belong to this device; the context is locked.
            unsafe {
                context.CopySubresourceRegion(&staging.2, 0, 0, 0, 0, &frame.texture, 0, Some(&region));
                context.Flush();
            }
        }
        let buffer = self.writer.buffer((width, height)).map_err(arena_failure)?;
        Ok(Readback {
            staging,
            buffer,
            timestamp_ns,
        })
    }

    /// Publish a mapped readback and keep its staging texture and buffer.
    pub(super) fn finish(&mut self, readback: Readback) -> Result<Staged> {
        let Readback {
            staging,
            buffer,
            timestamp_ns,
        } = readback;
        let size = (staging.0, staging.1);
        self.staging.push(staging);
        Ok(match self.writer.publish(size, timestamp_ns, buffer).map_err(arena_failure)? {
            true => Staged::Published,
            false => Staged::Dropped,
        })
    }

    /// Publish a mapped mirror copy unless a newer one got there first.
    pub(super) fn finish_mirror(&mut self, readback: Readback, mapped: Result<()>) -> Result<()> {
        let timestamp_ns = readback.timestamp_ns;
        match mapped {
            Err(error) => {
                self.abandon(readback);
                Err(error)
            }
            Ok(()) if timestamp_ns != 0 && timestamp_ns <= self.last_timestamp => {
                // The mirror already holds this frame or a newer one. A newer
                // frame that D3D11 dropped is its deferral's to copy.
                self.abandon(readback);
                self.missed = false;
                Ok(())
            }
            Ok(()) => {
                let published = matches!(self.finish(readback)?, Staged::Published);
                if published {
                    self.last_timestamp = timestamp_ns;
                }
                self.missed = !published;
                Ok(())
            }
        }
    }

    /// Keep the staging texture and buffer of a readback not published.
    pub(super) fn abandon(&mut self, readback: Readback) {
        self.staging.push(readback.staging);
        self.writer.recycle(readback.buffer);
    }
}

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(super) fn arena_failure(error: ArenaError) -> crate::CaptureTransferError {
    match error {
        ArenaError::Storage(error) => error,
        error => failure("capture-arena", error),
    }
}

/// What became of one borrowed frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Published {
    Published,
    /// Not published: no free slot, a replacement pending for a new size, or
    /// an older timestamp than the last frame's.
    Dropped,
}

/// Borrowed publish from a source that owns its D3D11 device: a texture
/// renderer (WebView2, CEF) or a capture. Frames go into a D3D11 arena served
/// as `d3d11`, and into its CPU mirror while `cpu` consumers are served; or
/// into a CPU arena alone where the device cannot share fences, or CPU
/// publication was asked for ([`Self::mode`] says which).
///
/// Serve it as a video track through [`crate::acquisition::video::Video`]
/// (implemented on `Mutex<D3d11Publisher>`) or [`Self::video`]. On device
/// loss, publish fails and [`D3d11Device::removed_reason`] says why: the
/// source makes a new device and publisher and announces the new descriptor
/// (in `jackstay-producer`, `Source::replace_video`).
pub struct D3d11Publisher {
    device: Arc<D3d11Device>,
    publisher: Publisher,
    mode: PublicationMode,
    last_timestamp: u64,
}

impl D3d11Publisher {
    /// A publisher for frames of `size` on `device`. Its arenas follow
    /// `arena`; a different frame size reconfigures them.
    pub fn new(device: Arc<D3d11Device>, arena: &CaptureArena, preference: PublicationPreference, size: (u32, u32)) -> Result<Self> {
        let (publisher, mode) = Publisher::new(&device, arena, preference, size)?;
        Ok(Self {
            device,
            publisher,
            mode,
            last_timestamp: 0,
        })
    }

    /// The device frames must belong to, and that renderers draw on.
    #[must_use]
    pub fn device(&self) -> &Arc<D3d11Device> {
        &self.device
    }

    /// Where frames are published, and why CPU if so.
    #[must_use]
    pub fn mode(&self) -> &PublicationMode {
        &self.mode
    }

    /// The video track to offer and serve: `d3d11` and `cpu`, or `cpu` only.
    #[must_use]
    pub fn video(&self) -> VideoPublication {
        self.publisher.video()
    }

    /// Publish `frame`, a texture on the publisher's device borrowed only until
    /// this returns. Its region is copied into a free slot, the fence is
    /// signalled and the doorbell rung; while CPU consumers are served (or
    /// on a CPU-only publisher) the region is also read back and published
    /// before this returns. A new region size reconfigures the arena and
    /// drops frames until the replacement is ready.
    pub fn publish(&mut self, frame: &D3d11CapturedFrame, timestamp_ns: u64) -> Result<Published> {
        if timestamp_ns != 0 && timestamp_ns <= self.last_timestamp {
            return Ok(Published::Dropped);
        }
        let staged = match self.publisher.stage(&self.device, frame, timestamp_ns)? {
            Staged::Readback(mut readback) => {
                let mapped = readback.map(&self.device, MAP_TIMEOUT);
                let cpu = self.publisher.cpu_mut();
                match mapped {
                    Ok(()) => cpu.finish(readback)?,
                    Err(error) => {
                        cpu.abandon(readback);
                        return Err(error);
                    }
                }
            }
            staged => staged,
        };
        self.publisher.mirror_now(&self.device, frame, timestamp_ns)?;
        Ok(match staged {
            Staged::Published => {
                self.last_timestamp = timestamp_ns;
                Published::Published
            }
            _ => Published::Dropped,
        })
    }

    /// Lend `render` a free slot of `size` for a whole frame (an adopted
    /// slot), publish it, and copy it into the CPU mirror while CPU
    /// consumers are served. A new size reconfigures the arena and drops
    /// frames until the replacement is ready; the closure then does not run.
    /// A CPU-only publisher ([`Self::mode`]) has no shared slots and fails:
    /// render into a texture of the source's own and [`Self::publish`] it.
    ///
    /// # Safety
    /// As for [`NativeArenaProducer::render_into`]: a full-frame write,
    /// submitted before `render` returns, ordered before the readiness value
    /// as its [`Rendered`] says.
    pub unsafe fn render(
        &mut self,
        size: (u32, u32),
        timestamp_ns: u64,
        render: impl FnOnce(D3d11Slot<'_>) -> Result<Rendered>,
    ) -> Result<Published> {
        // Refused before anything else: a CPU publication is left as it was.
        let Some(producer) = self.publisher.slots().map(Arc::clone) else {
            return Err(failure(
                "render-slot",
                "CPU publication has no shared slots: render into a texture of your own and publish it",
            ));
        };
        if timestamp_ns != 0 && timestamp_ns <= self.last_timestamp {
            return Ok(Published::Dropped);
        }
        if !self.publisher.ready_for(size).map_err(arena_failure)? {
            return Ok(Published::Dropped);
        }
        // SAFETY: the caller meets render_into's contract.
        let outcome = unsafe { lock(&producer).render_into(timestamp_ns, render) }.map_err(arena_failure)?;
        Ok(match outcome {
            PublishOutcome::Published { .. } => {
                self.publisher.mirror_latest(&self.device)?;
                self.last_timestamp = timestamp_ns;
                Published::Published
            }
            PublishOutcome::Dropped => Published::Dropped,
        })
    }

    /// If a CPU consumer has just begun, or the mirror's last copy was
    /// dropped (its arena was being replaced), copy the newest published
    /// frame into the mirror, so a source whose content stays still still
    /// reaches it. Call between frames; `jackstay-producer` does each pump
    /// turn.
    pub fn prime(&mut self) -> Result<()> {
        self.publisher.prime(&self.device)
    }

    /// Stop publishing: consumers see closure once their leases retire.
    pub fn stop(&self) {
        self.publisher.stop();
    }
}

impl Drop for D3d11Publisher {
    fn drop(&mut self) {
        self.publisher.stop();
    }
}
