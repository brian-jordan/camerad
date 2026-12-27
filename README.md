# camerad

Captures frames from a Jetson CSI camera with `nvarguscamerasrc` and publishes
them on [Zenoh](https://zenoh.io).

Frames go on `camera/frame/full` as NV12. The pixels are in shared memory, and
the attachment is a `camera.v1.FrameMetadata` from
[clover-apis](https://github.com/brian-jordan/clover-apis).

- A gap in `sequence` means a frame was dropped. `session_id` changes on every
  restart.
- Times are CLOCK_MONOTONIC nanoseconds, except `publish_wall_time_ns`.
- Rows may be padded: step through the image by `stride`, not `width`.
- Only the newest frame is kept. If subscribers are slow, frames are skipped.

## Options

Set each one as a flag or an environment variable.

| Flag | Environment | Default |
|---|---|---|
| `--sensor-id` | `CAMERAD_SENSOR_ID` | `0` |
| `--width`, `--height` | `CAMERAD_WIDTH`, `CAMERAD_HEIGHT` | `1280`, `720` |
| `--frame-rate` | `CAMERAD_FRAME_RATE` | `30` |
| `--namespace` | `CAMERAD_NAMESPACE` | none |

Use a width, height and frame rate from the sensor modes `nvarguscamerasrc`
prints when it starts. `--namespace robot1` publishes on
`robot1/camera/frame/full`.

The Jetson must run `nvargus-daemon` and have the camera enabled in its device
tree.

## Building

```sh
nix develop   # provides GStreamer; Rust comes from rustup
cargo test    # needs no camera
cargo run --release -- --width 1640 --height 1232
```

camerad builds on macOS but only captures on a Jetson.
