//! The Audio Devices Output latency line (ADR 0072 section 5.1) is drawn beside the Calibration line
//! while an output is open, from the newest heard record the host read.

use super::*;
use transit_audio_backend as ab;
use transit_playback::heard::{HeardPublication, HeardRecord};

/// A fake native ASIO output (a scripted driver, which declares no output provenance) with a
/// scripted approximate heard record: the window shows the "not reported" form with
/// "(estimating ...)", at each scale. Base: no Output latency row (`output_latency` absent).
/// Negative control: `output_latency::text` returning `None` always: the row is missing.
#[test]
fn the_output_latency_line_is_drawn_while_an_output_is_open() {
    for ppp in [1.0f32, 1.5, 2.0] {
        let driver = ab::fake::FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32))
            .named("ASIO", "Focusrite USB ASIO")
            .with_capture(2, true)
            .with_fixed_buffer(256);
        let again = driver.clone();
        let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
        t.app.audio_devices.machine = Some((Vec::new(), std::sync::Arc::new(|_: Option<String>| None)));
        t.ctx.set_pixels_per_point(ppp);
        let record = HeardRecord { approximate: true, output_delay_ns: Some(5_300_000), ..HeardRecord::NONE };
        t.app.player.as_ref().unwrap().script_heard_for_test(HeardPublication { record, ..HeardPublication::none() }, None);
        t.open_window();
        t.frames(2);
        let line = t.layout()["output_latency"].as_str().map(str::to_owned).unwrap_or_else(|| panic!("ppp {ppp}: no Output latency line"));
        assert!(line.starts_with("Output latency 0.0 ms plug-in delay compensation; this audio system does not report"), "ppp {ppp}: {line}");
        assert!(line.ends_with("(estimating: audio timing not settled)"), "ppp {ppp}: {line}");
        let row = t.layout()["controls"].as_array().unwrap().iter().find(|c| c["value"] == "output_latency").cloned();
        let rect = row.unwrap_or_else(|| panic!("ppp {ppp}: the line is a control"))["rect"].clone();
        let w = rect[2].as_f64().unwrap() - rect[0].as_f64().unwrap();
        assert!(w > 0.0, "ppp {ppp}: the line is painted: {rect}");
    }
}
