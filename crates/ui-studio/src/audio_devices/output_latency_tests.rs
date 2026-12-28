//! The Audio Devices Output latency line (ADR 0072 section 5.1) is drawn beside the Calibration line
//! while an output is open, from the newest heard record the host read.

use super::*;
use transit_audio_backend as ab;
use transit_playback::heard::{HeardPublication, HeardRecord};

/// The Audio Devices window open over a fake native ASIO output (a scripted driver, which declares
/// no output provenance), with a scripted approximate heard record.
fn open_rig(ppp: f32) -> T {
    let driver = ab::fake::FakeBackend::new(ab::Format::new(48_000, 2, ab::SampleFormat::F32))
        .named("ASIO", "Focusrite USB ASIO")
        .with_capture(2, true)
        .with_fixed_buffer(256);
    let again = driver.clone();
    let mut t = asio_rig(&driver, move |session, cfg| transit_playback::Player::open_fake_native_asio(session, cfg, &again).unwrap());
    t.app.audio_devices.machine = Some((Vec::new(), std::sync::Arc::new(|_: Option<String>| None)));
    t.ctx.set_pixels_per_point(ppp);
    script(&t, true);
    t.open_window();
    t.frames(2);
    t
}

/// The newest heard record from now on: 5.3 ms of output delay, through the session's own map.
fn script(t: &T, approximate: bool) {
    let player = t.app.player.as_ref().unwrap();
    let plan = player.heard_newest_plan_for_test().expect("the open output has a plan");
    let record = HeardRecord { approximate, plan, output_delay_ns: Some(5_300_000), ..HeardRecord::NONE };
    let map = std::sync::Arc::new(t.app.engine.session().tempo.clone());
    player.script_heard_for_test(HeardPublication { record, ..HeardPublication::none() }, Some(map));
}

/// The window shows the "not reported" form, and the estimating status under it, at each scale.
/// Base: no Output latency row (`output_latency` absent). Negative control:
/// `output_latency::text` returning `None` always: the row is missing.
#[test]
fn the_output_latency_line_is_drawn_while_an_output_is_open() {
    for ppp in [1.0f32, 1.5, 2.0] {
        let t = open_rig(ppp);
        let line = t.layout()["output_latency"].as_str().map(str::to_owned).unwrap_or_else(|| panic!("ppp {ppp}: no Output latency line"));
        assert!(line.starts_with("Output latency 0.0 ms plug-in delay compensation; this audio system does not report"), "ppp {ppp}: {line}");
        assert_eq!(t.layout()["output_latency_status"], crate::audio_devices::output_latency::ESTIMATING, "ppp {ppp}");
        let rect_of = |value: &str| {
            let row = t.layout()["controls"].as_array().unwrap().iter().find(|c| c["value"] == value).cloned();
            let rect = row.unwrap_or_else(|| panic!("ppp {ppp}: {value} is a control"))["rect"].clone();
            [0, 1, 2, 3].map(|i| rect[i].as_f64().unwrap())
        };
        let (line, status) = (rect_of("output_latency"), rect_of("output_latency_status"));
        assert!(line[2] > line[0] && status[2] > status[0], "ppp {ppp}: both are painted: {line:?}, {status:?}");
        assert!(status[1] >= line[3], "ppp {ppp}: the status is on its own row: {line:?}, {status:?}");
    }
}

/// Closing the window ends the hold: opened again on settled timing it does not say estimating.
/// Negative control: the hold kept over the close.
#[test]
fn a_reopened_window_does_not_show_a_held_status() {
    let mut t = open_rig(1.0);
    script(&t, false);
    t.frames(2);
    assert_eq!(t.layout()["output_latency_status"], crate::audio_devices::output_latency::ESTIMATING, "held");
    t.app.audio_devices.open = false;
    t.frames(1);
    t.open_window();
    t.frames(2);
    assert!(t.layout()["output_latency"].is_string(), "the line is drawn again");
    assert!(t.layout()["output_latency_status"].is_null(), "nothing is held over");
}

/// The settled and estimating states and the compensation switch change one row's text and move
/// nothing: every control of the window keeps its place (#968). Base: the clause wrapped the line,
/// and the Sample rate row and all below it moved. Negative control: the status row drawn only
/// when it has text.
#[test]
fn the_status_moves_nothing_in_the_window() {
    for ppp in [1.0f32, 1.5, 2.0] {
        let mut t = open_rig(ppp);
        let mut seen = Vec::new();
        for (approximate, on, status) in [
            (false, true, None),
            (true, true, Some(crate::audio_devices::output_latency::ESTIMATING)),
            (true, false, Some(crate::audio_devices::output_latency::COMPENSATION_OFF)),
            (false, true, None),
        ] {
            script(&t, approximate);
            t.app.engine.session_mut().edit.delay_compensation = on;
            // Past the frames the estimating status is held for once timing settles (#968).
            t.frames(crate::audio_devices::output_latency::SETTLED_FRAMES as usize + 2);
            let layout = t.layout();
            assert_eq!(layout["output_latency_status"].as_str(), status, "ppp {ppp}");
            let places: Vec<(String, serde_json::Value)> = layout["controls"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["value"] != "output_latency_status")
                .map(|c| (c["value"].as_str().unwrap().to_owned(), c["rect"].clone()))
                .collect();
            assert!(places.iter().any(|(v, _)| v == "rate"), "ppp {ppp}: the rows under the line are drawn");
            seen.push(places);
        }
        for later in &seen[1..] {
            assert_eq!(later, &seen[0], "ppp {ppp}");
        }
    }
}
