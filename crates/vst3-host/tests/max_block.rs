//! A hosted VST3 plug-in is told the block size it will be given (`ProcessSetup.maxSamplesPerBlock`
//! from `prepare`), never receives more in one `process` call, and reports the latency it has at
//! that size; every preparation writes an INFO line with the maximum, the rate, the mode and that
//! latency.
//!
//! The fixture's block mode is per process (`VST3_FIXTURE_BLOCKS`): its Gain then reports a latency
//! of twice the maximum it was set up with and writes that maximum and the largest call it saw to
//! its second output channel. `main` reruns this binary with it set (`harness = false`, which also
//! makes `main` the process main thread, where the instance's requests are serviced).

mod common;

use std::process::Command;
use std::sync::Mutex;
use transit_dsp::Plugin;

const BLOCKS: &str = "VST3_FIXTURE_BLOCKS";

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

fn gain() -> (String, Box<dyn Plugin>) {
    let found = transit_vst3_host::scan_paths(&[common::fixture_dir().to_path_buf()]);
    let id = found.into_iter().find(|d| d.name == "Fixture Gain").expect("fixture").id;
    let p = transit_vst3_host::create(&id).expect("instantiate");
    (id, p)
}

/// One call of `frames`, then what the fixture says: (the maximum it was set up with, the most
/// frames one call carried), read from its second channel after a call of `read` frames.
fn told_and_largest(p: &mut Box<dyn Plugin>, frames: usize, read: usize) -> (f32, f32) {
    let mut io = vec![vec![0.0f32; frames.max(read)]; 2];
    p.process(&mut io, frames);
    p.process(&mut io, read);
    (io[1][0], io[1][1])
}

/// The device sizes the live engine prepares for: the plug-in is told each, reports the latency
/// it has at it, never gets more, and the preparation's INFO line says all of it. On the base the
/// fixture's Gain reported a fixed 3 samples and no preparation line was written.
fn each_device_size_is_told_and_the_latency_follows_it() {
    for n in [64usize, 128, 256, 512, 1024, 2048] {
        let (id, mut p) = gain();
        take();
        p.prepare(48_000.0, n, 2);
        assert_eq!(p.prepared_max_block(), Some(n), "{n}: the maximum the host keeps");
        assert_eq!(p.latency(), 2 * n, "{n}: the latency the fixture has at that maximum");
        assert_eq!(told_and_largest(&mut p, n, n), (n as f32, n as f32), "{n}: told n, never given more");
        let want = format!("plug-in prepared: id={id} max_block={n} frames sample_rate=48000 Hz mode=realtime latency={} samples", 2 * n);
        assert!(take().contains(&want), "{n}: the preparation's INFO line");
    }
}

/// A new device size prepares the same instance again (setupProcessing while inactive): the new
/// maximum reaches it and the latency it reports at that size is read again.
fn a_new_maximum_prepares_again_and_the_latency_is_read_again() {
    let (_, mut p) = gain();
    p.prepare(48_000.0, 256, 2);
    assert_eq!(p.latency(), 512);
    p.prepare(48_000.0, 128, 2);
    assert_eq!(p.latency(), 256, "read again after the new setupProcessing");
    let (told, _) = told_and_largest(&mut p, 128, 128);
    assert_eq!(told, 128.0);
}

/// The safeguard: a call longer than the maximum is split (the plug-in never sees more), counted
/// on the audio side and logged by the main thread's service: at once, then not again within the
/// quiet interval (`transit_host_common::oversize`).
fn a_longer_call_is_split_counted_and_logged() {
    let (id, mut p) = gain();
    p.prepare(48_000.0, 128, 2);
    take();
    assert_eq!(told_and_largest(&mut p, 300, 128), (128.0, 128.0), "300 frames arrive as calls of at most 128");
    transit_vst3_host::service_requests();
    let lines = take();
    let want = format!("{id}: 1 process calls carried more frames than the plug-in was set up for; each was split");
    assert!(lines.contains(&want), "the count is logged: {lines:#?}");
    transit_vst3_host::service_requests();
    assert!(!take().iter().any(|l| l.contains("carried more frames")), "once per new count");
    told_and_largest(&mut p, 300, 128);
    transit_vst3_host::service_requests();
    assert!(!take().iter().any(|l| l.contains("carried more frames")), "not again within the quiet interval");
}

fn main() {
    if std::env::var_os(BLOCKS).is_none() {
        let exe = std::env::current_exe().expect("test binary path");
        let out = Command::new(exe).env(BLOCKS, "1").output().expect("rerun with the fixture's block mode");
        print!("{}", String::from_utf8_lossy(&out.stdout));
        eprint!("{}", String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "the block-mode run failed: {:?}", out.status);
        return;
    }
    log::set_logger(&Keep).expect("one logger");
    log::set_max_level(log::LevelFilter::Info);
    each_device_size_is_told_and_the_latency_follows_it();
    println!("each_device_size_is_told_and_the_latency_follows_it: ok");
    a_new_maximum_prepares_again_and_the_latency_is_read_again();
    println!("a_new_maximum_prepares_again_and_the_latency_is_read_again: ok");
    a_longer_call_is_split_counted_and_logged();
    println!("a_longer_call_is_split_counted_and_logged: ok");
}
