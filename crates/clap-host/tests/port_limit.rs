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

/// How many times the plug-in's `activate` ran (the fixture saves the count as its state).
fn activations(p: &mut Box<dyn Plugin>) -> u32 {
    let state = String::from_utf8(p.save_state().expect("the fixture's state")).unwrap();
    state.strip_prefix("activations=").and_then(|n| n.parse().ok()).expect("activations=<n>")
}

/// Silent once the slot's gate has faded out the last output of a plug-in that was running (it
/// fades out over 96 samples at 48 kHz: two 64-frame blocks).
fn silent_once_faded_out(p: &mut Box<dyn Plugin>) -> bool {
    for _ in 0..2 {
        silent(p);
    }
    silent(p)
}

/// Plays after the slot's gate has faded the plug-in back in (it fades in over its first blocks
/// after skipped ones).
fn plays_once_faded_in(p: &mut Box<dyn Plugin>) -> bool {
    for _ in 0..2 {
        plays(p);
    }
    plays(p)
}

#[test]
fn sixty_five_output_ports_are_refused_at_every_activation() {
    let mut p = create("ports-65");
    let expected = refused("Fixture Ports 65", "declares 65 audio output ports; at most 64 per direction are supported");
    assert_eq!(prepare(&mut p), expected, "refused once, naming the plug-in, the direction and the count");
    assert!(silent(&mut p), "the refused plug-in is never processed: its slot is silent");
    assert_eq!(prepare(&mut p), expected, "a new preparation refuses it again");
    assert!(silent(&mut p));
    assert_eq!(activations(&mut p), 0, "refused before the plug-in's activate was ever called");
}

/// ADR 0018 amendment E.4 (installment G.3): the refusal is exposed through `Plugin`, so an offline
/// render can report it; a plug-in that activates says it was not refused.
/// Base failure: `Plugin::refused_activation` does not exist. Negative control: drop the
/// `refused.store` after the preparation's activation: the refused plug-in reads false.
#[test]
fn a_refused_activation_is_exposed_through_plugin() {
    let mut p = create("ports-65");
    let _ = prepare(&mut p);
    assert!(p.refused_activation(), "refused: its slot is silent");
    assert!(p.activation_refusal().is_some_and(|f| f.load(std::sync::atomic::Ordering::Acquire)), "the shared flag says so too");
    let mut p = create("ports-64");
    let _ = prepare(&mut p);
    assert!(!p.refused_activation(), "activated");
    assert!(p.activation_refusal().is_some_and(|f| !f.load(std::sync::atomic::Ordering::Acquire)));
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
    // `create` prepares it once already.
    let created = activations(&mut p);
    // Reservations made while sizing: the two port tables (1, 2), the two channel lists (3, 4),
    // four for the empty input side, then the output side; the 21st falls among the output
    // channel buffers.
    for (after, why) in [
        (3, "could not allocate the channel list of its 64 audio output ports"),
        (20, "could not allocate buffers for its 128 audio output channels of 64 frames"),
    ] {
        transit_clap_host::fail_buffer_reservation_after(Some(after));
        let logged = prepare(&mut p);
        transit_clap_host::fail_buffer_reservation_after(None);
        assert_eq!(logged, refused("Fixture Ports 64", why), "failure after {after} reservations");
        assert!(silent(&mut p), "not activated, never processed");
        assert_eq!(activations(&mut p), created, "refused before activate");
    }
    assert_eq!(prepare(&mut p), Vec::<String>::new(), "memory back: the next preparation activates it");
    assert!(plays_once_faded_in(&mut p), "active and processed once faded in");
}

#[test]
fn a_port_whose_information_cannot_be_read_is_refused_before_activate_until_it_can_be() {
    let mut p = create("ports-query");
    let name = "Fixture Ports Query";
    // `create` prepared it while every port was readable: the count from there.
    let created = activations(&mut p);
    assert!(p.load_state(b"fail:in:1"));
    assert_eq!(prepare(&mut p), refused(name, "audio input port 1 could not be read; its channel layout is unknown"));
    assert!(silent(&mut p));
    assert!(p.load_state(b"fail:out:0"));
    assert_eq!(prepare(&mut p), refused(name, "audio output port 0 could not be read; its channel layout is unknown"));
    assert!(silent(&mut p));
    assert_eq!(activations(&mut p), created, "both refusals came before the plug-in's activate");
    assert!(p.load_state(b"readable"));
    assert_eq!(prepare(&mut p), Vec::<String>::new(), "readable again: the next preparation activates it");
    assert!(plays_once_faded_in(&mut p), "every declared port given in full");
    assert_eq!(activations(&mut p), created + 1);
}

#[test]
fn a_running_instance_whose_re_preparation_fails_is_left_inactive_and_recovers_later() {
    let mut p = create("ports-query");
    let name = "Fixture Ports Query";
    assert_eq!(prepare(&mut p), Vec::<String>::new());
    assert!(plays(&mut p), "running");
    let running = activations(&mut p);
    // Reservations: the two port tables, then the input channel list (the third) fails.
    transit_clap_host::fail_buffer_reservation_after(Some(2));
    let logged = prepare(&mut p);
    transit_clap_host::fail_buffer_reservation_after(None);
    assert_eq!(logged, refused(name, "could not allocate the channel list of its 2 audio input ports"));
    assert!(silent_once_faded_out(&mut p), "deactivated and not activated again: its slot is silent");
    assert_eq!(activations(&mut p), running, "activate was not called for the failed preparation");
    // A refusal on the next preparation leaves it inactive too.
    assert!(p.load_state(b"fail:out:1"));
    assert_eq!(prepare(&mut p), refused(name, "audio output port 1 could not be read; its channel layout is unknown"));
    assert!(silent(&mut p));
    assert_eq!(activations(&mut p), running);
    assert!(p.load_state(b"readable"));
    assert_eq!(prepare(&mut p), Vec::<String>::new(), "a later preparation recovers");
    assert!(plays_once_faded_in(&mut p));
    assert_eq!(activations(&mut p), running + 1);
}
