//! Publishes frames on Zenoh.
//!
//! Each frame is one Zenoh message: the pixels are the payload, in shared
//! memory, and an encoded `FrameMetadata` is the attachment. Subscribers on
//! the same board map the pixels instead of copying them.

use anyhow::{Context, Result, anyhow};
use clover_apis::camera::v1::FrameMetadata;
use prost::Message;
use zenoh::Session;
use zenoh::Wait;
use zenoh::pubsub::Publisher;
use zenoh::qos::CongestionControl;
use zenoh::shm::{GarbageCollect, PosixShmProviderBackend, ShmProvider, ShmProviderBuilder};

use crate::clock;
use crate::layout::FrameLayout;

/// What happened to a frame handed to [`FramePublisher::publish`].
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Published,
    /// Every buffer in the pool is still held by a subscriber.
    PoolFull,
}

pub struct FramePublisher {
    publisher: Publisher<'static>,
    provider: ShmProvider<PosixShmProviderBackend>,
    layout: FrameLayout,
    frame_rate: u32,
    session_id: u64,
}

impl FramePublisher {
    /// `pool_frames` is how many frames the shared memory pool holds. A frame
    /// stays in the pool until every subscriber has dropped it. `frame_rate`
    /// is the configured capture rate, sent with each frame so subscribers such
    /// as encoders can use it.
    pub fn new(
        session: &Session,
        key_expr: &str,
        layout: FrameLayout,
        frame_rate: u32,
        pool_frames: usize,
        session_id: u64,
    ) -> Result<Self> {
        let pool_size = layout.size() * pool_frames.max(1);
        let provider = ShmProviderBuilder::default_backend(pool_size)
            .wait()
            .map_err(|e| anyhow!("creating a {pool_size} byte shared memory pool: {e}"))?;
        let publisher = session
            .declare_publisher(key_expr.to_owned())
            // Keep only the newest frame: never stall the camera on a slow
            // subscriber.
            .congestion_control(CongestionControl::Drop)
            .wait()
            .map_err(|e| anyhow!("declaring publisher on {key_expr}: {e}"))?;
        Ok(Self {
            publisher,
            provider,
            layout,
            frame_rate,
            session_id,
        })
    }

    /// Publishes one frame. `fill` writes the pixels, in this publisher's
    /// layout, straight into shared memory.
    pub fn publish(
        &self,
        sequence: u64,
        capture_time_ns: u64,
        fill: impl FnOnce(&mut [u8]) -> Result<()>,
    ) -> Result<Outcome> {
        let size = self.layout.size();
        // Reclaim buffers subscribers have released, but never wait for one.
        let mut buf = match self
            .provider
            .alloc(size)
            .with_policy::<GarbageCollect>()
            .wait()
        {
            Ok(buf) => buf,
            Err(_) => return Ok(Outcome::PoolFull),
        };
        fill(&mut buf[..size]).with_context(|| format!("filling frame {sequence}"))?;

        let metadata = FrameMetadata {
            session_id: self.session_id,
            sequence,
            width: self.layout.width,
            height: self.layout.height,
            format: self.layout.format as i32,
            stride: self.layout.stride,
            capture_time_ns,
            publish_time_ns: clock::monotonic_ns(),
            publish_wall_time_ns: clock::realtime_ns(),
            frame_rate: self.frame_rate,
        };
        self.publisher
            .put(buf)
            .attachment(metadata.encode_to_vec())
            .wait()
            .map_err(|e| anyhow!("publishing frame {sequence}: {e}"))?;
        Ok(Outcome::Published)
    }
}
