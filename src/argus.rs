//! Captures frames from a Jetson camera with nvarguscamerasrc.
//!
//! The pipeline is nvarguscamerasrc, then nvvidconv, then an appsink that
//! hands frames to camerad. At startup camerad logs the same pipeline as a
//! gst-launch-1.0 command.
//!
//! nvvidconv moves each frame from NVMM (GPU) memory into ordinary memory,
//! where camerad copies it into shared memory for publishing. The appsink
//! keeps only the newest frame, so a slow publish never backs up the camera.
//!
//! nvarguscamerasrc talks to `nvargus-daemon`, which must be running.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app::AppSink;
use gstreamer_video::{VideoCapsBuilder, VideoFormat, VideoFrameExt, VideoFrameRef, VideoInfo};
use tracing::{info, warn};

use crate::clock;
use crate::layout::{FrameLayout, Plane};

/// How long the camera may take to start.
const START_TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(10);

/// What to ask the camera for. Argus picks the sensor mode that matches the
/// size and frame rate.
#[derive(Clone, Copy, Debug)]
pub struct ArgusConfig {
    /// Which camera connector, as nvarguscamerasrc numbers them.
    pub sensor_id: u32,
    pub width: u32,
    pub height: u32,
    pub frame_rate: u32,
}

pub struct ArgusCamera {
    pipeline: gst::Pipeline,
    sink: AppSink,
    layout: FrameLayout,
    /// Whether the missing-timestamp warning has been logged, so it is
    /// logged once rather than for every frame.
    warned_no_timestamp: bool,
}

impl ArgusCamera {
    pub fn open(config: &ArgusConfig) -> Result<Self> {
        gst::init().context("initializing GStreamer")?;

        let ArgusConfig {
            sensor_id,
            width,
            height,
            frame_rate,
        } = *config;
        let (w, h) = (to_i32(width)?, to_i32(height)?);

        // The same pipeline in gst-launch-1.0 syntax, for testing the camera
        // on the board without camerad.
        info!(
            "pipeline: gst-launch-1.0 nvarguscamerasrc sensor-id={sensor_id} \
             ! 'video/x-raw(memory:NVMM),format=NV12,width={width},height={height},framerate={frame_rate}/1' \
             ! nvvidconv ! 'video/x-raw,format=NV12,width={width},height={height}' ! fakesink"
        );

        let make = |factory: &str| {
            gst::ElementFactory::make(factory)
                .build()
                .with_context(|| format!("creating {factory} (is this a Jetson?)"))
        };
        let source = make("nvarguscamerasrc")?;
        // From a string, so it converts to whichever integer type the element
        // declares.
        source.set_property_from_str("sensor-id", &sensor_id.to_string());
        let convert = make("nvvidconv")?;

        // What the camera produces, in GPU (NVMM) memory.
        let camera_caps = VideoCapsBuilder::new()
            .features(["memory:NVMM"])
            .format(VideoFormat::Nv12)
            .width(w)
            .height(h)
            .framerate(gst::Fraction::new(to_i32(frame_rate)?, 1))
            .build();
        // What nvvidconv hands camerad, in ordinary memory.
        let frame_caps = VideoCapsBuilder::new()
            .format(VideoFormat::Nv12)
            .width(w)
            .height(h)
            .build();
        let sink = AppSink::builder()
            .caps(&frame_caps)
            // Hold only the newest frame, and hand it over as soon as it
            // arrives rather than at its presentation time.
            .max_buffers(1)
            .drop(true)
            .sync(false)
            .build();

        let pipeline = gst::Pipeline::new();
        pipeline.add_many([&source, &convert, sink.upcast_ref()])?;
        source
            .link_filtered(&convert, &camera_caps)
            .with_context(|| format!("camera cannot produce {camera_caps}"))?;
        convert
            .link(&sink)
            .context("linking nvvidconv to the appsink")?;

        // Capture times are computed from the pipeline clock, so it must be
        // CLOCK_MONOTONIC to compare with other processes.
        let clock = gst::SystemClock::obtain();
        clock.set_property("clock-type", gst::ClockType::Monotonic);
        pipeline.use_clock(Some(&clock));

        // The published stride: GStreamer's standard one for this size.
        let info = VideoInfo::builder(VideoFormat::Nv12, width, height)
            .build()
            .context("describing NV12 frames")?;
        let layout = FrameLayout {
            stride: info.stride()[0] as u32,
            ..FrameLayout::nv12(width, height, 1)?
        };

        // Built before starting, so that if starting fails, Drop still stops
        // the pipeline and releases the camera.
        let camera = Self {
            pipeline,
            sink,
            layout,
            warned_no_timestamp: false,
        };
        camera.start()?;
        Ok(camera)
    }

    /// Starts the pipeline and waits until the camera is running, so errors
    /// such as a missing camera or a stopped nvargus-daemon show up here.
    fn start(&self) -> Result<()> {
        let starting = self
            .pipeline
            .set_state(gst::State::Playing)
            .context("starting the camera pipeline");
        // A live source starts in the background, so wait for the result.
        let (started, _, _) = self.pipeline.state(START_TIMEOUT);
        // The bus says why it failed.
        self.check_bus()?;
        starting?;
        match started {
            Ok(gst::StateChangeSuccess::Async) => {
                bail!("camera did not start within {} s", START_TIMEOUT.seconds())
            }
            Ok(_) => Ok(()),
            Err(_) => bail!("camera failed to start"),
        }
    }

    /// Layout of the frames [`Frame::copy_into`] writes.
    pub fn layout(&self) -> FrameLayout {
        self.layout
    }

    /// Waits up to `timeout` for the next frame. Returns None if none came.
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame>> {
        let Some(sample) = self
            .sink
            .try_pull_sample(gst::ClockTime::from_nseconds(timeout.as_nanos() as u64))
        else {
            self.check_bus()?;
            if self.sink.is_eos() {
                bail!("camera stream ended");
            }
            return Ok(None);
        };

        let capture_time_ns = match self.capture_time(&sample) {
            Some(time) => time.nseconds(),
            None => {
                if !self.warned_no_timestamp {
                    warn!("camera frame has no timestamp; using its arrival time instead");
                    self.warned_no_timestamp = true;
                }
                clock::monotonic_ns()
            }
        };
        Ok(Some(Frame {
            sample,
            layout: self.layout,
            capture_time_ns,
        }))
    }

    /// When the source captured the frame, on the pipeline clock
    /// (CLOCK_MONOTONIC).
    ///
    /// The source stamps each buffer with a PTS. The segment turns the PTS
    /// into running time, which counts from the moment the pipeline started
    /// playing, and adding the base time (the clock reading at that moment)
    /// gives the clock reading at capture.
    fn capture_time(&self, sample: &gst::Sample) -> Option<gst::ClockTime> {
        let pts = sample.buffer()?.pts()?;
        let segment = sample.segment()?.downcast_ref::<gst::ClockTime>()?;
        let running_time = segment.to_running_time(pts)?;
        Some(self.pipeline.base_time()? + running_time)
    }

    fn check_bus(&self) -> Result<()> {
        let Some(bus) = self.pipeline.bus() else {
            return Ok(());
        };
        while let Some(message) =
            bus.pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos])
        {
            match message.view() {
                gst::MessageView::Error(err) => bail!(
                    "camera pipeline error from {}: {} ({})",
                    err.src().map(|s| s.path_string()).unwrap_or_default(),
                    err.error(),
                    err.debug().unwrap_or_default()
                ),
                gst::MessageView::Eos(_) => bail!("camera stream ended"),
                _ => {}
            }
        }
        Ok(())
    }
}

impl Drop for ArgusCamera {
    fn drop(&mut self) {
        // Releases the camera so nvargus-daemon can hand it to the next run.
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// GStreamer caps take sizes as i32.
fn to_i32(value: u32) -> Result<i32> {
    i32::try_from(value).with_context(|| format!("{value} is too large"))
}

/// A captured frame, held until it is copied out.
pub struct Frame {
    sample: gst::Sample,
    layout: FrameLayout,
    capture_time_ns: u64,
}

impl Frame {
    /// When the frame was captured, in CLOCK_MONOTONIC nanoseconds.
    pub fn capture_time_ns(&self) -> u64 {
        self.capture_time_ns
    }

    /// Copies the pixels into `dst` in the camera's [`FrameLayout`].
    pub fn copy_into(&self, dst: &mut [u8]) -> Result<()> {
        let buffer = self.sample.buffer().context("sample has no buffer")?;
        // The format nvvidconv and the appsink agreed on, including any row
        // padding, rather than the one camerad asked for.
        let caps = self.sample.caps().context("sample has no caps")?;
        let info = VideoInfo::from_caps(caps).context("reading the frame format")?;
        ensure!(
            (info.width(), info.height()) == (self.layout.width, self.layout.height),
            "camera sent {}x{} frames, expected {}x{}",
            info.width(),
            info.height(),
            self.layout.width,
            self.layout.height
        );
        let frame = VideoFrameRef::from_buffer_ref_readable(buffer, &info)
            .map_err(|_| anyhow!("mapping camera frame"))?;
        let strides = frame.plane_stride();
        let plane = |i: u32| -> Result<Plane<'_>> {
            Ok(Plane {
                data: frame.plane_data(i)?,
                stride: strides[i as usize] as usize,
            })
        };
        self.layout.copy_planes(&[plane(0)?, plane(1)?], dst)
    }
}
