//! #298: a plug-in declaring more audio buses than the host provides for still activates and plays
//! with its first ones, and each activation logs one warning naming it and the declared count.
//! The fixture's "Fixture Buses 32" and "Fixture Buses 65" write `bus + 1` into every output bus.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use transit_dsp::Plugin;

mod common;
use common::buses_fixture_dir;

const FRAMES: usize = 64;

thread_local! { static LOG: RefCell<Vec<(log::Level, String)>> = const { RefCell::new(Vec::new()) }; }
struct Capture;
impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, r: &log::Record<'_>) {
        LOG.with(|l| l.borrow_mut().push((r.level(), r.args().to_string())));
    }
    fn flush(&self) {}
}

/// Captures this thread's log records from here on.
fn capture() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        log::set_logger(&Capture).unwrap();
        log::set_max_level(log::LevelFilter::Info);
    });
    LOG.with(|l| l.borrow_mut().clear());
}

fn warnings() -> Vec<String> {
    LOG.with(|l| l.borrow().iter().filter(|(level, _)| *level == log::Level::Warn).map(|(_, s)| s.clone()).collect())
}

fn create(name: &str) -> Box<dyn Plugin> {
    let found = transit_vst3_host::scan_paths(&[buses_fixture_dir().to_path_buf()]);
    let id = found.into_iter().find(|d| d.name == name).unwrap().id;
    transit_vst3_host::create(&id).unwrap()
}

/// One block: the main output bus (bus 0) holds 1.0 when the plug-in is active and processing.
fn plays(p: &mut Box<dyn Plugin>) -> bool {
    let mut io = vec![vec![0.5; FRAMES]; 2];
    p.process(&mut io, FRAMES);
    io.iter().flatten().all(|&x| x == 1.0)
}

#[test]
fn an_over_limit_layout_activates_and_warns_once_per_activation() {
    let mut p = create("Fixture Buses 65");
    capture();
    p.prepare(48_000.0, FRAMES, 2);
    let expected = "Fixture Buses 65: declares 65 audio output buses; only the first 64 per direction are connected";
    assert_eq!(warnings(), [expected], "one warning for the activation");
    assert!(plays(&mut p), "the plug-in is not refused: its main bus plays");
    capture();
    p.prepare(44_100.0, FRAMES, 2);
    assert_eq!(warnings(), [expected], "a new activation warns again, once");
}

#[test]
fn a_layout_within_the_limit_activates_without_a_warning() {
    let mut p = create("Fixture Buses 32");
    capture();
    p.prepare(48_000.0, FRAMES, 2);
    assert_eq!(warnings(), Vec::<String>::new());
    assert!(plays(&mut p));
}
