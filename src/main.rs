use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use clap::Parser;
use tracing::{info, warn};
use zenoh::Wait;

use camerad::argus::{ArgusCamera, ArgusConfig};
use camerad::publisher::{FramePublisher, Outcome};
use camerad::{FULL_FRAME_KEY, POOL_FRAMES, clock};

/// How long to wait for a frame before warning that the camera is silent.
const FRAME_TIMEOUT: Duration = Duration::from_secs(1);

/// Every option can also be set with the environment variable shown in
/// `--help`, which suits systemd units and container deployments.
#[derive(Debug, Parser)]
#[command(
    version,
    about = "Captures frames from a Jetson camera and publishes them on Zenoh"
)]
struct Args {
    /// Camera connector, as nvarguscamerasrc numbers them.
    #[arg(long, env = "CAMERAD_SENSOR_ID", default_value_t = 0)]
    sensor_id: u32,

    /// Frame width in pixels.
    #[arg(long, env = "CAMERAD_WIDTH", default_value_t = 1280)]
    width: u32,

    /// Frame height in pixels.
    #[arg(long, env = "CAMERAD_HEIGHT", default_value_t = 720)]
    height: u32,

    /// Frames per second.
    #[arg(long, env = "CAMERAD_FRAME_RATE", default_value_t = 30)]
    frame_rate: u32,

    /// Zenoh namespace put in front of every key, for example `robot1` to
    /// publish on `robot1/camera/frame/full`.
    #[arg(long, env = "CAMERAD_NAMESPACE")]
    namespace: Option<String>,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = Args::parse();

    // Stop cleanly, releasing the camera, on Ctrl-C and on SIGTERM from
    // systemd. SIGTERM needs the ctrlc crate's "termination" feature.
    let running = Arc::new(AtomicBool::new(true));
    {
        let running = running.clone();
        ctrlc::set_handler(move || running.store(false, Ordering::Relaxed))
            .context("installing signal handler")?;
    }

    let mut camera = ArgusCamera::open(&ArgusConfig {
        sensor_id: args.sensor_id,
        width: args.width,
        height: args.height,
        frame_rate: args.frame_rate,
    })?;
    let layout = camera.layout();

    // Zenoh's default peer config finds the other services on this machine.
    let mut config = zenoh::Config::default();
    if let Some(namespace) = &args.namespace {
        config
            .insert_json5("namespace", &format!("{namespace:?}"))
            .map_err(|e| anyhow!("setting Zenoh namespace {namespace:?}: {e}"))?;
    }
    let session = zenoh::open(config)
        .wait()
        .map_err(|e| anyhow!("opening Zenoh session: {e}"))?;

    // Random per run, so frames can be told apart after a restart resets the
    // sequence.
    let session_id: u64 = rand::random();
    let publisher = FramePublisher::new(
        &session,
        FULL_FRAME_KEY,
        layout,
        args.frame_rate,
        POOL_FRAMES,
        session_id,
    )?;
    info!(
        key = FULL_FRAME_KEY,
        namespace = args.namespace.as_deref().unwrap_or(""),
        session_id = format!("{session_id:016x}"),
        sensor_id = args.sensor_id,
        width = layout.width,
        height = layout.height,
        frame_rate = args.frame_rate,
        stride = layout.stride,
        bytes = layout.size(),
        "publishing"
    );

    let mut stats = Stats::new();
    // One sequence number per frame received from the camera, so a skipped
    // frame leaves a gap.
    let mut sequence: u64 = 0;
    while running.load(Ordering::Relaxed) {
        let Some(frame) = camera.next_frame(FRAME_TIMEOUT)? else {
            warn!(timeout = ?FRAME_TIMEOUT, "no frame from the camera");
            continue;
        };
        stats.add_delay(clock::monotonic_ns().saturating_sub(frame.capture_time_ns()));
        match publisher.publish(sequence, frame.capture_time_ns(), |dst| {
            frame.copy_into(dst)
        })? {
            Outcome::Published => stats.published += 1,
            Outcome::PoolFull => {
                stats.skipped += 1;
                warn!(sequence, "frame pool full, skipping frame");
            }
        }
        sequence += 1;
        stats.maybe_log();
    }

    info!("shutting down");
    drop(camera);
    session
        .close()
        .wait()
        .map_err(|e| anyhow!("closing Zenoh session: {e}"))?;
    Ok(())
}

/// Logs the publish rate every few seconds, and how long frames take to reach
/// camerad after capture.
struct Stats {
    since: Instant,
    published: u64,
    skipped: u64,
    frames: u64,
    total_delay_ns: u64,
    max_delay_ns: u64,
}

impl Stats {
    const INTERVAL: Duration = Duration::from_secs(5);

    fn new() -> Self {
        Self {
            since: Instant::now(),
            published: 0,
            skipped: 0,
            frames: 0,
            total_delay_ns: 0,
            max_delay_ns: 0,
        }
    }

    /// Records the time from capture to the frame reaching camerad.
    fn add_delay(&mut self, delay_ns: u64) {
        self.frames += 1;
        self.total_delay_ns += delay_ns;
        self.max_delay_ns = self.max_delay_ns.max(delay_ns);
    }

    fn maybe_log(&mut self) {
        let elapsed = self.since.elapsed();
        if elapsed < Self::INTERVAL {
            return;
        }
        info!(
            fps = format!("{:.1}", self.published as f64 / elapsed.as_secs_f64()),
            published = self.published,
            skipped = self.skipped,
            // A steady few milliseconds means the timestamp is close to the
            // real capture; much more means it was stamped late.
            mean_delay_ms = format!("{:.1}", ms(self.total_delay_ns / self.frames.max(1))),
            max_delay_ms = format!("{:.1}", ms(self.max_delay_ns)),
            "frames"
        );
        *self = Self::new();
    }
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}
