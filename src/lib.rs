//! camerad: a camera driver that publishes frames on Zenoh. It is the only
//! process that opens the camera, and it stamps each frame with an ID and
//! capture time.

pub mod argus;
pub mod clock;
pub mod layout;
pub mod publisher;
pub mod zenoh_config;

/// Key for full-size frames. A deployment can prefix it with a Zenoh
/// namespace.
pub const FULL_FRAME_KEY: &str = "camera/frame/full";

/// Full-size frames the shared memory pool holds. A frame stays in the pool
/// until every subscriber has dropped it; when none is free, the next frame is
/// skipped.
pub const POOL_FRAMES: usize = 8;
