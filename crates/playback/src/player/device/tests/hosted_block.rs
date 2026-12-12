//! A device open sets the hosted block from the buffer the driver runs (not the one asked for) and
//! the device's rate: what hosted instances made for this Player are prepared for.
use super::*;
use crate::player::hosted_block;

fn open_at(device_rate: u32, buffer: u32) -> Player {
    let format = ab::Format::new(device_rate, 2, ab::SampleFormat::F32);
    let fake = ab::fake::FakeBackend::new(format).named("ASIO", "Fixed Buffer ASIO").with_fixed_buffer(buffer);
    open_asio(&fake, &asio_config())
}

/// On the base every open prepared hosted plug-ins for 512 frames, whatever the buffer.
#[test]
fn the_hosted_block_follows_the_buffer_the_driver_runs() {
    for (buffer, want) in [(64, 64), (128, 128), (256, 256), (512, 512), (1024, 512), (2048, 512)] {
        let player = open_at(48_000, buffer);
        assert_eq!(player.device_buffer, Some(buffer));
        assert_eq!(player.hosted_block(), Some(want), "{buffer} frames");
    }
}

/// A device at another rate than the session's 48 kHz: the converter's reach of a callback.
#[test]
fn at_another_device_rate_the_hosted_block_is_the_converter_reach() {
    let player = open_at(44_100, 128);
    assert_eq!(player.hosted_block(), Some(hosted_block::bound(128, 48_000, 44_100, 512)));
    assert_eq!(player.hosted_block(), Some(157));
}
