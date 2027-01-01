//! The CPU mirror of a native publication (docs/design/native-video-tracks.md).
//!
//! A producer that publishes native frames (D3D11 textures, IOSurfaces,
//! dmabufs) also serves consumers that selected the `cpu` form: another
//! adapter, `jackstay-net`, a CPU viewer. They share one CPU arena, the
//! mirror. Frames are copied into it only while a CPU consumer is being
//! served, so a publication with only native consumers copies nothing.
//!
//! Only the copy out of native memory is per platform: a staging copy and
//! map on D3D11, a blit on Metal, a buffer copy on Vulkan. The mirror's demand,
//! its sizing, sequencing and drop accounting are here, shared by all of them.
//! A CPU-only publication is a mirror that is always wanted.

use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use super::arena::{ArenaError, ArenaProducer, FrameDescriptor, PublishOutcome, ReconfigurationStatus};
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use super::socket::{SocketError, serve_cpu_with_doorbell};
use crate::{
    audio::VideoBell,
    model::{ColorSpace, DamageKind, FrameSyncKind, PayloadKind, PixelFormat},
};

/// A CPU arena a native publication fills while CPU consumers are served.
/// Clones share the arena and its demand.
#[derive(Clone)]
pub struct CpuMirror {
    shared: Arc<Shared>,
}

struct Shared {
    producer: Arc<Mutex<ArenaProducer>>,
    /// CPU consumers being served.
    demand: AtomicUsize,
    /// A CPU-only publication: every frame is copied.
    always: bool,
    /// Demand rose from zero: the newest frame should be copied once even if
    /// the content does not change.
    prime: AtomicBool,
    /// Told when `prime` is set, so the copier reacts at once.
    on_prime: Mutex<Option<PrimeHook>>,
}

type PrimeHook = Arc<dyn Fn() + Send + Sync>;

impl CpuMirror {
    /// Mirror into `producer` while CPU consumers are served.
    #[must_use]
    pub fn new(producer: Arc<Mutex<ArenaProducer>>) -> Self {
        Self::with(producer, false)
    }

    /// A CPU-only publication, copied whether or not anyone is served.
    #[must_use]
    pub fn always(producer: Arc<Mutex<ArenaProducer>>) -> Self {
        Self::with(producer, true)
    }

    fn with(producer: Arc<Mutex<ArenaProducer>>, always: bool) -> Self {
        Self {
            shared: Arc::new(Shared {
                producer,
                demand: AtomicUsize::new(0),
                always,
                prime: AtomicBool::new(false),
                on_prime: Mutex::new(None),
            }),
        }
    }

    /// The CPU arena, to attach a local consumer or stop it.
    #[must_use]
    pub fn producer(&self) -> &Arc<Mutex<ArenaProducer>> {
        &self.shared.producer
    }

    /// Whether frames should be copied now.
    #[must_use]
    pub fn wanted(&self) -> bool {
        self.shared.always || self.shared.demand.load(Ordering::Acquire) > 0
    }

    /// Whether the newest frame should be copied although no new frame has
    /// arrived, because a CPU consumer has just begun. True once per rise.
    #[must_use]
    pub fn take_prime(&self) -> bool {
        self.shared.prime.swap(false, Ordering::AcqRel)
    }

    /// Call `hook` each time demand rises from zero, after the prime is
    /// recorded: whoever copies into the mirror wakes to take it. The hook
    /// runs on the thread that took the demand, so it must not need a lock
    /// that thread may hold. Replaces an earlier hook.
    pub fn on_prime(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.shared.on_prime.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(hook));
    }

    /// Count a CPU consumer as served until the guard drops. Hosts that run
    /// their own CPU setup loop hold one for its duration.
    #[must_use]
    pub fn demand(&self) -> Demand {
        if self.shared.demand.fetch_add(1, Ordering::AcqRel) == 0 && !self.shared.always {
            self.shared.prime.store(true, Ordering::Release);
            let hook = self.shared.on_prime.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        Demand(Arc::clone(&self.shared))
    }

    /// Serve CPU setup on an admitted video track's media stream, counting
    /// the consumer as demand while it is served.
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    pub fn serve(&self, media: crate::local::Stream, bell: Option<VideoBell>) -> Result<(), SocketError> {
        let _demand = self.demand();
        serve_cpu_with_doorbell(media, Arc::clone(&self.shared.producer), bell)
    }
}

/// One CPU consumer counted as mirror demand; see [`CpuMirror::demand`].
pub struct Demand(Arc<Shared>);

impl Drop for Demand {
    fn drop(&mut self) {
        self.0.demand.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The CPU arena a mirror needs for one frame size and format.
fn frame_bytes(size: (u32, u32), format: PixelFormat) -> Option<usize> {
    let bytes = match format {
        PixelFormat::Bgra8Unorm | PixelFormat::Rgba8Unorm => 4,
        _ => return None,
    };
    (size.0 as usize).checked_mul(size.1 as usize)?.checked_mul(bytes)
}

/// Writes copied frames into a [`CpuMirror`]: sizes its arena, reuses row
/// buffers and keeps the sequence and drop counts. The platform copy fills
/// each buffer between [`Self::buffer`] and [`Self::publish`]. Tightly packed
/// rows of `width * 4` bytes, in the writer's pixel format.
pub struct MirrorWriter {
    mirror: CpuMirror,
    format: PixelFormat,
    color_space: ColorSpace,
    size: (u32, u32),
    /// A replacement arena waiting for consumers to install it.
    pending: Option<(u32, u32)>,
    buffers: Vec<Vec<u8>>,
    sequence: u64,
    dropped: u64,
    pending_drops: u32,
}

impl MirrorWriter {
    /// A writer for a mirror whose arena currently holds `size` frames.
    #[must_use]
    pub fn new(mirror: CpuMirror, size: (u32, u32), format: PixelFormat, color_space: ColorSpace) -> Self {
        Self {
            mirror,
            format,
            color_space,
            size,
            pending: None,
            buffers: Vec::new(),
            sequence: 0,
            dropped: 0,
            pending_drops: 0,
        }
    }

    #[must_use]
    pub fn mirror(&self) -> &CpuMirror {
        &self.mirror
    }

    /// The arena's frame size.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Whether frames should be copied now; see [`CpuMirror::wanted`].
    #[must_use]
    pub fn wanted(&self) -> bool {
        self.mirror.wanted()
    }

    /// Bring the arena to `size`; true once frames of that size can publish.
    /// A replacement paused for capacity completes before a newer size is
    /// proposed.
    pub fn ready_for(&mut self, size: (u32, u32)) -> Result<bool, ArenaError> {
        let mut producer = lock(&self.mirror.shared.producer);
        loop {
            if let Some(target) = self.pending {
                if !matches!(producer.advance_reconfiguration()?, ReconfigurationStatus::Ready { .. }) {
                    return Ok(false);
                }
                self.size = target;
                self.pending = None;
            }
            if self.size == size {
                return Ok(true);
            }
            let bytes = frame_bytes(size, self.format).ok_or(ArenaError::Configuration("mirror frame size or format"))?;
            match producer.reconfigure_cpu(bytes)? {
                ReconfigurationStatus::Ready { .. } => self.size = size,
                _ => {
                    self.pending = Some(size);
                    return Ok(false);
                }
            }
        }
    }

    /// A row buffer for a `size` frame, reused across frames. Only growth is
    /// zero-filled. Return it through [`Self::publish`] or [`Self::recycle`].
    pub fn buffer(&mut self, size: (u32, u32)) -> Result<Vec<u8>, ArenaError> {
        let bytes = frame_bytes(size, self.format).ok_or(ArenaError::Configuration("mirror frame size or format"))?;
        let mut buffer = self.buffers.pop().unwrap_or_default();
        buffer.resize(bytes, 0);
        Ok(buffer)
    }

    /// Keep a buffer whose copy failed or was abandoned.
    pub fn recycle(&mut self, buffer: Vec<u8>) {
        self.buffers.push(buffer);
    }

    /// Count a frame that was not copied, for the next frame's drop counts.
    pub fn drop_frame(&mut self) {
        self.dropped += 1;
        self.pending_drops = self.pending_drops.saturating_add(1);
    }

    /// Publish a filled `size` buffer and keep it for reuse. A frame of
    /// another size than the arena's (it was resized while this one was
    /// copied) is dropped. True when published.
    pub fn publish(&mut self, size: (u32, u32), timestamp_ns: u64, buffer: Vec<u8>) -> Result<bool, ArenaError> {
        let result = if size != self.size || self.pending.is_some() {
            self.drop_frame();
            Ok(false)
        } else {
            self.sequence += 1;
            let descriptor = FrameDescriptor {
                sequence: self.sequence,
                timestamp_ns,
                width: size.0,
                height: size.1,
                stride: size.0 * 4,
                pixel_format: self.format as u32,
                color_space: self.color_space as u32,
                payload_kind: PayloadKind::CpuShm as u32,
                sync_kind: FrameSyncKind::CpuCopyComplete as u32,
                damage_kind: DamageKind::FullFrame as u32,
                damage_base_sequence: self.sequence,
                dropped_before_publish: self.pending_drops,
                producer_drop_count: self.dropped,
                ..FrameDescriptor::default()
            };
            let outcome = lock(&self.mirror.shared.producer).publish(descriptor, &buffer);
            match outcome {
                Ok(PublishOutcome::Published { .. }) => {
                    self.pending_drops = 0;
                    Ok(true)
                }
                Ok(PublishOutcome::Dropped) => {
                    self.drop_frame();
                    Ok(false)
                }
                Err(error) => Err(error),
            }
        };
        self.buffers.push(buffer);
        result
    }

    /// Stop the mirror's arena with its publication.
    pub fn stop(&self) {
        lock(&self.mirror.shared.producer).stop();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::acquisition::arena::{AcquireOutcome, ArenaConfig, ArenaConsumer};

    fn config(payload_capacity: usize) -> ArenaConfig {
        ArenaConfig {
            resource_capacity: 4,
            retained_history: 1,
            producer_reserve: 1,
            payload_capacity,
            memory_budget: 1 << 20,
            max_incarnations: 4,
            drain_timeout: Duration::from_secs(1),
        }
    }

    fn mirror(size: (u32, u32), always: bool) -> MirrorWriter {
        let producer = Arc::new(Mutex::new(
            ArenaProducer::new(config(size.0 as usize * size.1 as usize * 4)).unwrap(),
        ));
        let mirror = if always {
            CpuMirror::always(producer)
        } else {
            CpuMirror::new(producer)
        };
        MirrorWriter::new(mirror, size, PixelFormat::Bgra8Unorm, ColorSpace::Srgb)
    }

    #[test]
    fn demand_wants_copies_and_primes_once_per_rise() {
        let writer = mirror((1, 1), false);
        let mirror = writer.mirror().clone();
        assert!(!mirror.wanted());
        assert!(!mirror.take_prime());
        let first = mirror.demand();
        let second = mirror.demand();
        assert!(mirror.wanted());
        assert!(mirror.take_prime(), "the first consumer primes");
        assert!(!mirror.take_prime(), "once");
        drop(first);
        assert!(mirror.wanted(), "one consumer remains");
        drop(second);
        assert!(!mirror.wanted());
        let _again = mirror.demand();
        assert!(mirror.take_prime(), "a new rise primes again");
    }

    #[test]
    fn a_rise_from_zero_calls_the_prime_hook() {
        let writer = mirror((1, 1), false);
        let mirror = writer.mirror().clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        mirror.on_prime(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        });
        let first = mirror.demand();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(mirror.take_prime(), "the prime is recorded before the hook runs");
        let second = mirror.demand();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "only a rise from zero");
        drop((first, second));
        let _again = mirror.demand();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let always = super::CpuMirror::always(Arc::clone(writer.mirror().producer()));
        always.on_prime(|| panic!("a CPU-only mirror never primes"));
        let _demand = always.demand();
    }

    #[test]
    fn a_cpu_only_mirror_is_always_wanted_and_never_primes() {
        let writer = mirror((1, 1), true);
        assert!(writer.wanted());
        let _demand = writer.mirror().demand();
        assert!(!writer.mirror().take_prime());
    }

    #[test]
    fn published_frames_carry_sequence_size_and_preceding_drops() {
        let mut writer = mirror((2, 1), false);
        let consumer = ArenaConsumer::from_grant(lock(writer.mirror().producer()).attach(1).unwrap()).unwrap();
        writer.drop_frame();
        let mut buffer = writer.buffer((2, 1)).unwrap();
        buffer.copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(writer.publish((2, 1), 77, buffer).unwrap());
        let AcquireOutcome::Frame(frame) = consumer.acquire_latest(0).unwrap() else {
            panic!("no frame")
        };
        let descriptor = frame.descriptor();
        assert_eq!(
            (descriptor.sequence, descriptor.timestamp_ns, descriptor.width, descriptor.stride),
            (1, 77, 2, 8)
        );
        assert_eq!((descriptor.dropped_before_publish, descriptor.producer_drop_count), (1, 1));
        assert_eq!(descriptor.payload_kind, PayloadKind::CpuShm as u32);
        assert_eq!(frame.bytes(), &[1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_resize_reconfigures_and_drops_frames_of_the_old_size() {
        let mut writer = mirror((1, 1), false);
        // No consumer to install it: the replacement is ready at once.
        assert!(writer.ready_for((2, 2)).unwrap());
        assert_eq!(writer.size(), (2, 2));
        let stale = writer.buffer((1, 1)).unwrap();
        assert!(!writer.publish((1, 1), 1, stale).unwrap());
        let fresh = writer.buffer((2, 2)).unwrap();
        assert_eq!(fresh.len(), 16);
        assert!(writer.publish((2, 2), 2, fresh).unwrap());
    }
}
