//! #298: a plug-in declaring more than 64 audio buses in a direction activates with every declared
//! bus negotiated and the buses past the first 64 left inactive, and each activation logs one
//! warning naming it and the declared count. A layout past the host's other limits, or buffers it
//! cannot allocate, is refused before activation through the path of a plug-in that fails to
//! activate (one warning; the slot stays silent). The fixture's strict `buses` classes fail any
//! block whose negotiation or tables broke the VST3 contract, and write `bus + 1` into every
//! output bus otherwise (so the main bus plays 1.0).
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

/// One block: the main output bus (bus 0) holds 1.0 only when the plug-in is active and the
/// strict fixture found the contract kept; a refused or failed plug-in leaves its slot silent.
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

/// How many times the component was activated (`setActive(1)`; the fixture writes the count into
/// its component state, which the saved blob carries).
fn activations(p: &mut Box<dyn Plugin>) -> u32 {
    let state = p.save_state().expect("the fixture's state");
    let key = b"activations=";
    let at = state.windows(key.len()).position(|w| w == key).expect("activations=<n>") + key.len();
    let digits: String = state[at..].iter().take_while(|b| b.is_ascii_digit()).map(|&b| char::from(b)).collect();
    digits.parse().unwrap()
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
fn sixty_five_output_buses_activate_with_the_last_inactive_and_warn_once_per_activation() {
    let mut p = create("Fixture Buses 65");
    let expected = ["Fixture Buses 65: declares 65 audio output buses; the buses past the first 64 per direction get no buffers and stay inactive"];
    assert_eq!(prepare(&mut p), expected, "one warning for the activation");
    assert!(plays(&mut p), "negotiated with all 65 buses, the 65th never activated: the main bus plays");
    capture();
    p.prepare(44_100.0, FRAMES, 2);
    assert_eq!(warnings(), expected, "a new activation warns again, once");
    assert!(plays(&mut p));
}

#[test]
fn layouts_within_the_limits_activate_without_a_warning() {
    for name in ["Fixture Buses 32", "Fixture Buses 64", "Fixture Budget 1024", "Fixture Budget In 1024"] {
        let mut p = create(name);
        assert_eq!(prepare(&mut p), Vec::<String>::new(), "{name}");
        assert!(plays(&mut p), "{name}: active, and the strict fixture found the contract kept");
    }
}

#[test]
fn layouts_past_the_limits_are_refused_before_activation() {
    for (name, why) in [
        ("Fixture Budget 1025", "declares 1025 audio output channels in all; at most 1024 per direction are supported"),
        ("Fixture Budget In 1025", "declares 1025 audio input channels in all; at most 1024 per direction are supported"),
        ("Fixture Buses 1025", "declares 1025 audio output buses; at most 1024 per direction are supported"),
        ("Fixture Info 65 Channels", "audio output bus 0 reports 65 channels; a bus holds 0 to 64"),
    ] {
        let mut p = create(name);
        assert_eq!(prepare(&mut p), refused(name, why));
        assert!(silent(&mut p), "{name}: never processed, its slot silent");
        assert_eq!(activations(&mut p), 0, "{name}: refused before the component was ever activated");
    }
}

/// ADR 0018 amendment E.4 (installment G.3): the refusal is exposed through `Plugin`, so an offline
/// render can report it; a plug-in that activates says it was not refused.
/// Base failure: `Plugin::refused_activation` does not exist. Negative control: drop the
/// `refused.store(true, ..)` in `Shared::activate`'s error branch: the refused plug-in reads false.
#[test]
fn a_refused_activation_is_exposed_through_plugin() {
    let mut p = create("Fixture Budget 1025");
    let _ = prepare(&mut p);
    assert!(p.refused_activation(), "refused: its slot is silent");
    assert!(p.activation_refusal().is_some_and(|f| f.load(std::sync::atomic::Ordering::Acquire)), "the shared flag says so too");
    let mut p = create("Fixture Buses 64");
    let _ = prepare(&mut p);
    assert!(!p.refused_activation(), "activated");
    assert!(p.activation_refusal().is_some_and(|f| !f.load(std::sync::atomic::Ordering::Acquire)));
}

#[test]
fn an_allocation_failure_leaves_the_instance_inactive_with_an_error() {
    let mut p = create("Fixture Buses 64");
    // `create` may already have prepared it.
    let created = activations(&mut p);
    // Reservations made while configuring: the two arrangement lists (1, 2), the two channel
    // lists (3, 4), four for the empty input side, then the output side; the 21st falls among
    // the output channel buffers.
    for (after, why) in [
        (3, "could not allocate the channel list of its 64 audio output buses"),
        (20, "could not allocate buffers for its 128 audio output channels of 64 frames"),
    ] {
        transit_vst3_host::fail_buffer_reservation_after(Some(after));
        let logged = prepare(&mut p);
        transit_vst3_host::fail_buffer_reservation_after(None);
        assert_eq!(logged, refused("Fixture Buses 64", why), "failure after {after} reservations");
        assert!(silent(&mut p), "not activated, never processed");
        assert_eq!(activations(&mut p), created, "refused before the component was activated");
    }
    assert_eq!(prepare(&mut p), Vec::<String>::new(), "memory back: the next preparation activates it");
    assert!(plays_once_faded_in(&mut p), "active and processed once faded in");
}

#[test]
fn a_bus_whose_layout_cannot_be_read_is_refused_before_activation_until_it_can_be() {
    let name = "Fixture Buses Query";
    let mut p = create(name);
    // `create` prepared it while every port was readable: the count from there.
    let created = activations(&mut p);
    assert!(p.load_state(b"fail:in:1"));
    assert_eq!(prepare(&mut p), refused(name, "audio input bus 1 could not be read; its channel layout is unknown"));
    assert!(silent(&mut p));
    assert!(p.load_state(b"fail:out:0"));
    assert_eq!(prepare(&mut p), refused(name, "audio output bus 0 could not be read; its channel layout is unknown"));
    assert!(silent(&mut p));
    assert_eq!(activations(&mut p), created, "both refusals came before the component was activated");
    assert!(p.load_state(b"readable"));
    assert_eq!(prepare(&mut p), Vec::<String>::new(), "readable again: the next preparation activates it");
    assert!(plays_once_faded_in(&mut p), "every bus given in full");
    assert_eq!(activations(&mut p), created + 1);
}

#[test]
fn a_running_instance_whose_re_preparation_fails_is_left_inactive_and_recovers_later() {
    let name = "Fixture Buses Query";
    let mut p = create(name);
    assert_eq!(prepare(&mut p), Vec::<String>::new());
    assert!(plays(&mut p), "running");
    let running = activations(&mut p);
    // Reservations: the two arrangement lists, then the input channel list (the third) fails.
    transit_vst3_host::fail_buffer_reservation_after(Some(2));
    let logged = prepare(&mut p);
    transit_vst3_host::fail_buffer_reservation_after(None);
    assert_eq!(logged, refused(name, "could not allocate the channel list of its 2 audio input buses"));
    assert!(silent_once_faded_out(&mut p), "shut down and not activated again: its slot is silent");
    assert_eq!(activations(&mut p), running, "the component was not activated for the failed preparation");
    // A refusal on the next preparation leaves it inactive too.
    assert!(p.load_state(b"fail:out:1"));
    assert_eq!(prepare(&mut p), refused(name, "audio output bus 1 could not be read; its channel layout is unknown"));
    assert!(silent(&mut p));
    assert_eq!(activations(&mut p), running);
    assert!(p.load_state(b"readable"));
    assert_eq!(prepare(&mut p), Vec::<String>::new(), "a later preparation recovers");
    assert!(plays_once_faded_in(&mut p));
    assert_eq!(activations(&mut p), running + 1);
}

/// ADR 0068 decision 6 with #298 (installment M3): a 64-bus plug-in offers outputs 2 to 64 (bus
/// indices 1 to 63), and a routed bus 63 is activated and written; a 65-bus plug-in offers the same
/// 63, its 65th bus (index 64) cannot be routed and reads silence, and the strict fixture finds the
/// contract kept with the routed bus active.
#[test]
fn the_first_sixty_four_buses_are_outputs_and_the_rest_are_not() {
    for name in ["Fixture Buses 64", "Fixture Buses 65"] {
        let mut p = create(name);
        let outs = p.outputs();
        assert_eq!(outs.len(), 63, "{name}: outputs 2 to 64");
        assert_eq!((outs[0].index, outs[62].index, outs[62].channels), (1, 63, 2), "{name}");
        assert!(!transit_dsp::OutputSet::from_indices([64]).contains(64), "an index past the first 64 cannot be routed");
        p.route_outputs(transit_dsp::OutputSet::from_indices([63, 64]));
        prepare(&mut p);
        let mut io = vec![vec![0.5; FRAMES]; 2];
        let mut taps: Vec<transit_dsp::OutputTap> =
            [63u32, 62, 64].iter().map(|&index| transit_dsp::OutputTap { index, buf: vec![vec![0.5; FRAMES]; 2] }).collect();
        p.process_outputs(&mut io, &mut taps, FRAMES);
        assert!(io.iter().flatten().all(|&x| x == 1.0), "{name}: the contract kept with bus 63 active");
        assert!(taps[0].buf.iter().flatten().all(|&x| x == 64.0), "{name}: bus 63 routed and written");
        assert!(taps[1].buf.iter().flatten().all(|&x| x == 0.0), "{name}: bus 62 not routed: silent");
        assert!(taps[2].buf.iter().flatten().all(|&x| x == 0.0), "{name}: bus 64 has no buffers: silent");
    }
}
