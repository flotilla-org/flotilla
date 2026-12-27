//! A frame as its viewer sees it, whichever way it came.

#[repr(u32)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PixelFormat {
    #[default]
    Unknown = 0,
    Bgra8Unorm = 1,
    Rgba8Unorm = 2,
}

impl PixelFormat {
    #[must_use]
    pub const fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Bgra8Unorm,
            2 => Self::Rgba8Unorm,
            _ => Self::Unknown,
        }
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ColorSpace {
    #[default]
    Unknown = 0,
    Srgb = 1,
}

impl ColorSpace {
    #[must_use]
    pub const fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Srgb,
            _ => Self::Unknown,
        }
    }
}

#[repr(u32)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DamageKind {
    #[default]
    Unknown = 0,
    FullFrame = 1,
    None = 2,
    InlineRects = 3,
    SidecarRects = 4,
}

impl DamageKind {
    #[must_use]
    pub const fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::FullFrame,
            2 => Self::None,
            3 => Self::InlineRects,
            4 => Self::SidecarRects,
            _ => Self::Unknown,
        }
    }
}

/// What changed since the frame numbered `base_sequence`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Damage {
    pub kind: DamageKind,
    pub base_sequence: u64,
}

/// When a frame's pixels may be read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Readiness {
    /// Already.
    #[default]
    Ready,
    /// By work submitted later on the queue the source also used.
    QueueOrder,
    /// Once the frame's readiness signal has reached this value.
    Signal(u64),
}

impl Readiness {
    /// The value to wait for on the frame's signal; 0 when there is no wait.
    #[must_use]
    pub const fn value(self) -> u64 {
        match self {
            Self::Signal(value) => value,
            Self::Ready | Self::QueueOrder => 0,
        }
    }
}

/// What a viewer needs to know of a frame, the same for every way it can
/// arrive. Where its bytes or its texture live is the transport's affair.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub pixel_format: PixelFormat,
    pub color_space: ColorSpace,
    /// Changes with the size, the format or the images' allocation.
    pub generation: u64,
    /// The source's count of its frames.
    pub sequence: u64,
    /// The moment the frame shows, in host time.
    pub source_time_ns: u64,
    pub readiness: Readiness,
    pub damage: Damage,
}
