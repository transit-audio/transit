//! #298: a plug-in whose audio port layout the host cannot give in full is refused before
//! `activate`, through the same path as a plug-in that fails to activate (one warning naming it,
//! the direction and the declared figure; the slot stays silent). Within the limits it activates
//! with a buffer for every declared port and channel. The fixture's `ports` build holds strict
//! plug-ins that fail any block whose tables differ from their declared layout, and write
//! `port + 1` into every output port otherwise (so the main port plays 1.0).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;
use transit_dsp::Plugin;

mod common;
use common::ports_fixture_dir;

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

fn create(id: &str) -> Box<dyn Plugin> {
    ports_fixture_dir();
    transit_clap_host::create(&format!("clap:org.soundcraft.test.{id}")).unwrap()
}

/// One block: the main output port (port 0) holds 1.0 only when the plug-in is active and the
/// strict fixture found every table complete; a refused or failed plug-in leaves its slot silent.
fn plays(p: &mut Box<dyn Plugin>) -> bool {
    let mut io = vec![vec![0.5; FRAMES]; 2];
    p.process(&mut io, FRAMES);
    io.iter().flatten().all(|&x| x == 1.0)
}

fn silent(p: &mut Box<dyn Plugin>) -> bool {
    let mut io = vec![vec![0.5; FRAMES]; 2];
    p.process(&mut io, FRAMES);
    io.iter().flatten().all(|&x| x == 0.0)
}

/// Prepares and returns the warnings it logged.
fn prepare(p: &mut Box<dyn Plugin>) -> Vec<String> {
    capture();
    p.prepare(48_000.0, FRAMES, 2);
    warnings()
}

fn refused(name: &str, why: &str) -> Vec<String> {
    vec![format!("{name}: {why}; the plug-in was not activated")]
}

#[test]
fn sixty_five_output_ports_are_refused_at_every_activation() {
    let mut p = create("ports-65");
    let expected = refused("Fixture Ports 65", "declares 65 audio output ports; at most 64 per direction are supported");
    assert_eq!(prepare(&mut p), expected, "refused once, naming the plug-in, the direction and the count");
    assert!(silent(&mut p), "the refused plug-in is never processed: its slot is silent");
    assert_eq!(prepare(&mut p), expected, "a new preparation refuses it again");
    assert!(silent(&mut p));
}

#[test]
fn sixty_five_input_ports_are_refused() {
    let mut p = create("ports-in-65");
    assert_eq!(prepare(&mut p), refused("Fixture Ports In 65", "declares 65 audio input ports; at most 64 per direction are supported"));
    assert!(silent(&mut p));
}

#[test]
fn a_port_of_sixty_five_channels_is_refused_in_either_direction() {
    let mut p = create("port-65ch");
    assert_eq!(prepare(&mut p), refused("Fixture Port 65 Channels", "audio output port 0 declares 65 channels; at most 64 per port are supported"));
    assert!(silent(&mut p));
    let mut p = create("port-in-65ch");
    assert_eq!(prepare(&mut p), refused("Fixture Port In 65 Channels", "audio input port 0 declares 65 channels; at most 64 per port are supported"));
    assert!(silent(&mut p));
}

#[test]
fn sixty_four_stereo_output_ports_activate_with_a_full_table() {
    let mut p = create("ports-64");
    assert_eq!(prepare(&mut p), Vec::<String>::new());
    assert!(plays(&mut p), "active, and the strict fixture accepted every table");
}

#[test]
fn the_channel_budget_admits_1024_channels_per_direction() {
    for id in ["budget-1024", "budget-in-1024"] {
        let mut p = create(id);
        assert_eq!(prepare(&mut p), Vec::<String>::new(), "{id}");
        assert!(plays(&mut p), "{id}: active with every channel");
    }
}

#[test]
fn the_channel_budget_refuses_1025_channels_whole() {
    let mut p = create("budget-1025");
    assert_eq!(
        prepare(&mut p),
        refused("Fixture Budget 1025", "declares 1025 audio output channels in all; at most 1024 per direction are supported")
    );
    assert!(silent(&mut p));
    let mut p = create("budget-in-1025");
    assert_eq!(
        prepare(&mut p),
        refused("Fixture Budget In 1025", "declares 1025 audio input channels in all; at most 1024 per direction are supported")
    );
    assert!(silent(&mut p));
}

#[test]
fn an_allocation_failure_leaves_the_instance_inactive_with_an_error() {
    let mut p = create("ports-64");
    // Reservations made while sizing: the two port tables, four for the empty input side, then
    // the output side; the 21st falls among the output channel buffers.
    transit_clap_host::fail_buffer_reservation_after(Some(20));
    let logged = prepare(&mut p);
    transit_clap_host::fail_buffer_reservation_after(None);
    assert_eq!(logged, refused("Fixture Ports 64", "could not allocate buffers for its 128 audio output channels of 64 frames"));
    assert!(silent(&mut p), "not activated, never processed");
    assert_eq!(prepare(&mut p), Vec::<String>::new(), "memory back: the next preparation activates it");
    // After skipped blocks the slot's gate fades the plug-in back in over its first blocks.
    for _ in 0..2 {
        plays(&mut p);
    }
    assert!(plays(&mut p), "active and processed once faded in");
}
