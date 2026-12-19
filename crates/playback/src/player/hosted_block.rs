//! The block size hosted plug-ins are told: the most frames one `process` call carries for the
//! running device configuration (VST3 `ProcessSetup.maxSamplesPerBlock`, CLAP `activate`'s
//! `max_frames_count`, an Audio Unit's maximum frames per slice).
//!
//! **Where a block comes from.** A device callback of `N` frames (the device buffer) is rendered
//! by the device-rate converter (`audio/render.rs`, `fill_inner`): whenever the next output frame's
//! reads pass the pending block, it renders a new block of `Phase::reach(m, step, cap)` frames, `m`
//! being the callback's output frames still to come (#724), clamped to the render cap. The block
//! is then cut, never lengthened, at a loop end, the song end and the count-in end
//! (`render_next`), split at tempo and meter changes (`MixEngine::render_active`), and each hosted
//! wrapper chunks what it is given to the maximum it prepared its plug-in for.
//!
//! **Equal rates.** At speed 1 the converter's position is a whole frame from the stream's start
//! (it starts at 0, a restart sets 0 and a start realigns to a whole frame), so the reach of `m`
//! output frames is exactly `m`: the largest block is the device buffer `N`.
//!
//! **Unequal rates** (`q` = session rate / device rate, speed 1). The reader reads the frames whose
//! distance from the position `x` is below `R = 16·max(1, q)` (`transit_resample::taps`), so the
//! block for the last of `m` output frames ends before `x0 + (m − 1)·q + R`, rounded up, where
//! `x0` is the position of the frame that asked for the block, counted from the block's frame 0.
//! `x0 ≤ 0`: after a restart (and on the first callback) it is 0; otherwise the frame before it was
//! fully served by the previous block, so `x0 − q + R − 1 < 0`, and `R ≥ q + 1` for every `q`. The
//! largest block is then `ceil((N − 1)·q + R)`; one frame more covers the binary64 rounding of the
//! tap test at an exact boundary. 128 frames at 48 kHz from a 44.1 kHz session: 134; from a 96 kHz
//! session: 287.
//!
//! **The cap.** The bound is also the render cap (`plan_bridge::Audio::render_cap`): the converter
//! renders more, smaller blocks whenever it would need a longer one (a speed other than 1, a phase
//! a speed change left fractional at equal rates, a callback longer than the device buffer), so no
//! block exceeds what the plug-ins were told, whatever happens. The engine's own buffers keep their
//! size ([`RenderTarget::max_block`]); the bound never exceeds it, so a device buffer larger than
//! the engine's (1,024 or 2,048 frames against 512) is rendered in blocks of the engine's size, and
//! that is what a plug-in is told.
use transit_mix::RenderTarget;

/// The most frames one hosted `process` call carries for a device running `device_buffer` frames
/// per callback at `device_rate`, rendering a session at `session_rate` in an engine whose buffers
/// hold `engine_max` frames (see the module docs): at least 1, at most `engine_max`.
#[must_use]
pub(crate) fn bound(device_buffer: u32, session_rate: u32, device_rate: u32, engine_max: usize) -> usize {
    let engine_max = engine_max.max(1);
    let n = device_buffer.max(1) as usize;
    if session_rate == device_rate || session_rate == 0 || device_rate == 0 {
        return n.min(engine_max);
    }
    let q = f64::from(session_rate) / f64::from(device_rate);
    let reach = transit_resample::reach(q.min(transit_resample::MAX_RATE));
    let end = ((n - 1) as f64 * q + reach).ceil() + 1.0;
    if end.is_finite() && end < engine_max as f64 { (end as usize).max(1) } else { engine_max }
}

/// [`bound`] for a render target: its session rate and its buffers' size.
#[must_use]
pub(crate) fn for_target(target: &RenderTarget, device_buffer: u32, device_rate: u32) -> usize {
    bound(device_buffer, target.sample_rate, device_rate, target.max_block.clamp(16, 16_384) as usize)
}

/// The INFO line of an open device: what hosted plug-ins are told and why.
#[must_use]
pub(crate) fn open_line(hosted: usize, device_buffer: u32, device_rate: u32, session_rate: u32) -> String {
    format!(
        "hosted plug-ins: at most {hosted} frames per process call (device buffer {device_buffer} frames at {device_rate} Hz, session {session_rate} Hz)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_equal_rates_the_bound_is_the_device_buffer_up_to_the_engine_maximum() {
        for (buffer, want) in [(64, 64), (128, 128), (256, 256), (512, 512), (1024, 512), (2048, 512)] {
            assert_eq!(bound(buffer, 48_000, 48_000, 512), want, "{buffer} frames");
        }
        assert_eq!(bound(0, 48_000, 48_000, 512), 1, "a buffer of no frames still allows one");
    }

    #[test]
    fn at_unequal_rates_the_bound_is_the_converter_reach_of_a_whole_callback() {
        // ceil((N - 1) q + 16 max(1, q)) + 1.
        assert_eq!(bound(128, 44_100, 48_000, 512), 134, "q 0.91875: 116.68 + 16 -> 133, + 1");
        assert_eq!(bound(128, 48_000, 44_100, 512), 157, "q 1.0884: 138.23 + 17.41 -> 156, + 1");
        assert_eq!(bound(128, 96_000, 48_000, 512), 287, "q 2: 254 + 32, + 1");
        assert_eq!(bound(256, 96_000, 48_000, 512), 512, "past the engine's buffers: the engine's maximum");
        assert_eq!(bound(64, 48_000, 96_000, 512), 49, "q 0.5: 31.5 + 16 -> 48, + 1");
    }

    #[test]
    fn the_target_form_uses_the_session_rate_and_the_engine_buffers() {
        let target = RenderTarget { device: transit_mix::DeviceGeneration(1), sample_rate: 48_000, max_block: 512, out_channels: 2, in_channels: 0 };
        assert_eq!(for_target(&target, 128, 48_000), 128);
        assert_eq!(for_target(&target, 2048, 48_000), 512);
        assert_eq!(for_target(&target, 128, 44_100), 157);
        assert_eq!(
            open_line(128, 128, 48_000, 48_000),
            "hosted plug-ins: at most 128 frames per process call (device buffer 128 frames at 48000 Hz, session 48000 Hz)"
        );
    }
}
