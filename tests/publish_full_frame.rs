//! Publishes a frame and checks what a subscriber receives. The test writes
//! the pixels itself, so no camera is needed.

use std::time::Duration;

use camerad::layout::FrameLayout;
use camerad::publisher::{FramePublisher, Outcome};
use clover_apis::camera::v1::{FrameMetadata, PixelFormat};
use prost::Message;
use zenoh::{Config, Wait};

/// A Zenoh peer on loopback, with scouting off so the test does not find
/// other Zenoh nodes on the network.
fn peer(endpoints: &str) -> zenoh::Session {
    let mut config = Config::default();
    config
        .insert_json5(endpoints, r#"["tcp/127.0.0.1:47447"]"#)
        .unwrap();
    config
        .insert_json5("scouting/multicast/enabled", "false")
        .unwrap();
    zenoh::open(config).wait().unwrap()
}

#[test]
fn subscriber_receives_frame_with_metadata() {
    let pub_session = peer("listen/endpoints");
    let sub_session = peer("connect/endpoints");
    let subscriber = sub_session.declare_subscriber("test/frame").wait().unwrap();
    let layout = FrameLayout::nv12(64, 32, 64).unwrap();
    let publisher =
        FramePublisher::new(&pub_session, "test/frame", layout, 24, 4, 0xC0FFEE).unwrap();

    // Frames published before the subscription reaches the publisher are lost,
    // so keep publishing until one arrives.
    let sample = (0..200u64)
        .find_map(|sequence| {
            let outcome = publisher
                .publish(sequence, 1_000 + sequence, |dst| {
                    dst.fill(0x42);
                    Ok(())
                })
                .unwrap();
            assert_eq!(outcome, Outcome::Published);
            subscriber.recv_timeout(Duration::from_millis(20)).unwrap()
        })
        .expect("no frame received");

    let attachment = sample.attachment().expect("no attachment").to_bytes();
    let metadata = FrameMetadata::decode(attachment.as_ref()).unwrap();
    assert_eq!(metadata.session_id, 0xC0FFEE);
    assert_eq!(
        (metadata.width, metadata.height, metadata.stride),
        (64, 32, 64)
    );
    assert_eq!(metadata.format(), PixelFormat::Nv12);
    assert_eq!(metadata.frame_rate, 24);
    assert_eq!(metadata.capture_time_ns, 1_000 + metadata.sequence);
    assert!(metadata.publish_time_ns > 0 && metadata.publish_wall_time_ns > 0);

    assert!(
        sample.payload().as_shm().is_some(),
        "frame did not arrive through shared memory"
    );
    let payload = sample.payload().to_bytes();
    assert_eq!(payload.len(), layout.size());
    assert!(payload.iter().all(|&b| b == 0x42));
}
