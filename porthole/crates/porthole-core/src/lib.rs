#![forbid(unsafe_code)]

pub mod adapter;
pub mod agent_policy;
pub mod attach_pipeline;
pub mod attention;
pub mod content_rect;
pub mod display;
pub mod element;
pub mod element_pipeline;
pub mod error;
pub mod handle;
pub mod in_memory;
pub mod input;
pub mod input_pipeline;
pub mod key_names;
pub mod launch;
pub mod permission;
pub mod placement;
pub mod replace_pipeline;
pub mod search;
pub mod surface;
pub mod wait;
pub mod wait_pipeline;

pub use attention::{AttentionInfo, CursorPos};
pub use content_rect::{ContentRectInfo, Descent};
pub use display::{DisplayId, DisplayInfo, Rect as DisplayRect};
pub use error::{ErrorCode, PortholeError};
pub use input::{ClickButton, ClickSpec, CoordUnits, KeyEvent, Modifier, PointerMoveSpec, ScrollSpec};
pub use permission::SystemPermissionStatus;
pub use placement::{Anchor, DisplayTarget, GeometrySnapshot, PlacementOutcome, PlacementSpec};
pub use search::{Candidate, SearchQuery};
pub use surface::{PlatformSurfaceRef, SurfaceId, SurfaceInfo, SurfaceKind, SurfaceState};
pub use wait::{DEFAULT_WAIT_TIMEOUT, LastObserved, WAIT_SAMPLE_INTERVAL, WaitCondition, WaitOutcome, WaitTimeout};
