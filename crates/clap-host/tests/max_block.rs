//! A hosted CLAP plug-in is activated with the block size it will be given (`max_frames_count`
//! from `prepare`), never receives more in one `process` call, and reports the latency it has at
//! that size; every activation writes an INFO line with the maximum, the rate, the mode and that
//! latency, and a longer call is split, counted and logged. The fixture's Gain in block mode (state
//! `CMD:blocks`) takes a latency of twice its maximum at each `activate`.

mod common;

use std::sync::Mutex;
use transit_dsp::Plugin;

const GAIN: &str = "clap:org.soundcraft.test.gain";

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Keep;

impl log::Log for Keep {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            LINES.lock().unwrap().push(r.args().to_string());
        }
    }
    fn flush(&self) {}
}

fn take() -> Vec<String> {
    std::mem::take(&mut *LINES.lock().unwrap())
}

fn gain_in_block_mode() -> Box<dyn Plugin> {
    let mut p = transit_clap_host::create(GAIN).expect("instantiate");
    assert!(p.load_state(b"CMD:blocks"), "block mode");
    p
}

/// One test: the logger and the instances' main thread are this one.
#[test]
fn the_maximum_is_told_the_latency_follows_and_a_longer_call_is_split_counted_and_logged() {
    common::fixture_dir();
    log::set_logger(&Keep).expect("one logger");
    log::set_max_level(log::LevelFilter::Info);
    for n in [64usize, 128, 256, 512, 1024, 2048] {
        let mut p = gain_in_block_mode();
        take();
        p.prepare(48_000.0, n, 2);
        assert_eq!(p.prepared_max_block(), Some(n), "{n}: the maximum the host keeps");
        assert_eq!(p.latency(), 2 * n, "{n}: the latency the fixture has at that maximum");
        let want = format!("plug-in prepared: id={GAIN} max_block={n} frames sample_rate=48000 Hz mode=realtime latency={} samples", 2 * n);
        assert!(take().contains(&want), "{n}: the activation's INFO line");
    }
    // A new maximum activates again and the latency is read again.
    let mut p = gain_in_block_mode();
    p.prepare(48_000.0, 256, 2);
    p.prepare(48_000.0, 128, 2);
    assert_eq!(p.latency(), 256);
    // The safeguard: split, counted, logged at once, then not again within the quiet interval.
    take();
    let mut io = vec![vec![0.0f32; 300]; 2];
    p.process(&mut io, 300);
    transit_clap_host::service_requests();
    let want = format!("{GAIN}: 1 process calls carried more frames than the plug-in was activated for; each was split");
    let lines = take();
    assert!(lines.contains(&want), "the count is logged: {lines:#?}");
    p.process(&mut io, 300);
    transit_clap_host::service_requests();
    assert!(!take().iter().any(|l| l.contains("carried more frames")), "not again within the quiet interval");
}
