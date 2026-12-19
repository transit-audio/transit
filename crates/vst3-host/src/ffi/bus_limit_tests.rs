//! A plug-in's audio bus layout against the host's limits (#298), with the fixture's strict
//! `buses` build: each class accepts `setBusArrangements` only with one arrangement per declared
//! bus, and its `process` checks, before touching a buffer, that it is active, that the
//! negotiation was kept, that every bus left out was never activated and that every bus passed
//! carries its declared channels; it fails the block otherwise and writes `bus + 1` into every
//! output bus when the contract holds.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

const FRAMES: usize = 64;

fn instance(name: &str) -> Instance {
    crate::set_scan_extra_dirs_only(true);
    let descriptors = crate::scan_paths(&[fixture::unregistered_buses_fixture_dir().to_path_buf()]);
    let d = descriptors.iter().find(|d| d.name == name).unwrap();
    Bundle::load(&d.path).unwrap().instantiate(&crate::parse_id(&d.id).unwrap()).unwrap()
}

/// Configures `inst`, runs one block over the buffers `configure` allocated, and returns the
/// layout, the block's result and the value each output bus holds afterwards (`None` for a bus
/// whose channels disagree).
fn configure_and_run(inst: &mut Instance) -> (Layout, Result<u32, sb::tresult>, Vec<Option<f32>>) {
    let Configured { layout, mut inputs, mut outputs } = inst.configure(48_000.0, FRAMES, false, 0).unwrap();
    assert_eq!((inputs.frames, outputs.frames), (FRAMES, FRAMES));
    let status = inst.process(FRAMES, &mut inputs, &mut outputs, &mut [], &[], 0, 0, None);
    let values = (0..layout.outputs.len())
        .map(|b| {
            let first = outputs.channel(b, 0)?[0];
            (0..outputs.channels(b)).all(|ch| outputs.channel(b, ch).unwrap().iter().all(|&x| x == first)).then_some(first)
        })
        .collect();
    (layout, status, values)
}

fn refusal(inst: &mut Instance) -> String {
    match inst.configure(48_000.0, FRAMES, false, 0) {
        Err(Vst3Error::Refused(why)) => {
            assert!(!inst.is_active(), "a refused layout leaves the instance inactive");
            why
        }
        Err(e) => panic!("not a refusal: {e}"),
        Ok(_) => panic!("configured"),
    }
}

#[test]
fn sixty_four_and_thirty_two_stereo_output_buses_get_a_full_table() {
    for n in [32, 64] {
        let mut inst = instance(&format!("Fixture Buses {n}"));
        let (layout, status, values) = configure_and_run(&mut inst);
        assert_eq!(layout.outputs, vec![2; n], "every declared bus, stereo");
        assert!(status.is_ok(), "the strict fixture found the negotiation and the tables kept");
        assert_eq!(values, (1..=n).map(|b| Some(b as f32)).collect::<Vec<_>>(), "every bus was given and written");
        assert_eq!(layout.bus_limit_warning(&format!("Fixture Buses {n}")), None, "within the limit: no warning");
    }
}

#[test]
fn sixty_five_output_buses_negotiate_every_bus_and_leave_the_last_unconnected() {
    let mut inst = instance("Fixture Buses 65");
    let (layout, status, values) = configure_and_run(&mut inst);
    assert!(inst.is_active());
    // The fixture accepts setBusArrangements only with 65 arrangements and fails the block if
    // the host activated a bus it then left out.
    assert!(status.is_ok(), "negotiated with every declared bus; the left-out bus was never activated");
    assert_eq!(layout.outputs, vec![2; 64], "the first 64 buses get buffers");
    assert_eq!(values, (1..=64).map(|b| Some(b as f32)).collect::<Vec<_>>());
    assert_eq!((layout.declared_inputs, layout.declared_outputs), (0, 65));
    assert_eq!(
        layout.bus_limit_warning("Fixture Buses 65").as_deref(),
        Some("Fixture Buses 65: declares 65 audio output buses; the buses past the first 64 per direction get no buffers and stay inactive")
    );
}

#[test]
fn sixty_five_input_buses_negotiate_every_bus_and_leave_the_last_unconnected() {
    let mut inst = instance("Fixture Buses In 65");
    let (layout, status, _) = configure_and_run(&mut inst);
    assert!(status.is_ok());
    assert_eq!(layout.inputs, vec![2; 64]);
    assert_eq!(layout.key_bus, Some(1), "its first aux input is the sidechain");
    assert_eq!(
        layout.bus_limit_warning("Fixture Buses In 65").as_deref(),
        Some("Fixture Buses In 65: declares 65 audio input buses; the buses past the first 64 per direction get no buffers and stay inactive")
    );
}

#[test]
fn more_declared_buses_than_an_arrangement_list_holds_are_refused() {
    let mut inst = instance("Fixture Buses 1025");
    assert_eq!(refusal(&mut inst), "declares 1025 audio output buses; at most 1024 per direction are supported");
}

#[test]
fn the_bus_info_fallback_refuses_a_count_no_arrangement_holds() {
    let mut inst = instance("Fixture Info 64 Channels");
    let (layout, status, _) = configure_and_run(&mut inst);
    assert_eq!((layout.outputs, status.is_ok()), (vec![64], true), "64 channels from BusInfo fit");
    let mut inst = instance("Fixture Info 65 Channels");
    assert_eq!(refusal(&mut inst), "audio output bus 0 reports 65 channels; a bus holds 0 to 64");
    let mut inst = instance("Fixture Info Negative Channels");
    assert_eq!(refusal(&mut inst), "audio output bus 0 reports -2 channels; a bus holds 0 to 64");
}

#[test]
fn the_channel_budget_admits_1024_and_refuses_1025_in_either_direction() {
    let mut inst = instance("Fixture Budget 1024");
    let (layout, status, _) = configure_and_run(&mut inst);
    assert_eq!((layout.outputs, status.is_ok()), (vec![64; 16], true));
    let mut inst = instance("Fixture Budget In 1024");
    let (layout, status, _) = configure_and_run(&mut inst);
    assert_eq!((layout.inputs, status.is_ok()), (vec![64; 16], true));
    let mut inst = instance("Fixture Budget 1025");
    assert_eq!(refusal(&mut inst), "declares 1025 audio output channels in all; at most 1024 per direction are supported");
    let mut inst = instance("Fixture Budget In 1025");
    assert_eq!(refusal(&mut inst), "declares 1025 audio input channels in all; at most 1024 per direction are supported");
}

#[test]
fn the_strict_fixture_fails_a_block_given_a_short_table_without_touching_it() {
    let mut inst = instance("Fixture Buses 64");
    let Configured { mut inputs, .. } = inst.configure(48_000.0, FRAMES, false, 0).unwrap();
    // A table whose last bus has one channel fewer than declared.
    let mut short = vec![2; 64];
    short[63] = 1;
    let mut outputs = BusBuffers::new(&short, FRAMES);
    let status = inst.process(FRAMES, &mut inputs, &mut outputs, &mut [], &[], 0, 0, None);
    assert!(status.is_err(), "the fixture reports the violation as a failed block");
    assert!((0..64).all(|b| outputs.channel(b, 0).unwrap().iter().all(|&x| x == 0.0)), "nothing was written");
}

#[test]
fn a_bus_whose_layout_cannot_be_read_is_refused_in_either_direction_until_it_can() {
    let mut inst = instance("Fixture Buses Query");
    // Neither getBusArrangement nor getBusInfo answers for the bus: its layout is unknown, not
    // empty, so the host refuses it before any bus is activated.
    assert!(inst.load_state(b"fail:in:1"));
    assert_eq!(refusal(&mut inst), "audio input bus 1 could not be read; its channel layout is unknown");
    assert!(inst.load_state(b"fail:out:0"));
    assert_eq!(refusal(&mut inst), "audio output bus 0 could not be read; its channel layout is unknown");
    assert!(inst.load_state(b"readable"));
    let (layout, status, values) = configure_and_run(&mut inst);
    assert_eq!((layout.inputs, layout.outputs), (vec![2, 2], vec![2, 2]), "readable again: every bus in full");
    assert!(status.is_ok(), "the strict fixture found the negotiation and the tables kept");
    assert_eq!(values, [Some(1.0), Some(2.0)]);
    assert_eq!(layout.key_bus, Some(1));
}
