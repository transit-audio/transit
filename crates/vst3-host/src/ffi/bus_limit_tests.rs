//! A plug-in declaring more audio buses than the host provides for (#298), against the fixture's
//! `buses` build: each class writes `bus + 1` into every output bus it is given.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

const FRAMES: usize = 64;

fn instance(name: &str) -> Instance {
    crate::set_scan_extra_dirs_only(true);
    let descriptors = crate::scan_paths(&[fixture::unregistered_buses_fixture_dir().to_path_buf()]);
    let d = descriptors.iter().find(|d| d.name == name).unwrap();
    Bundle::load(&d.path).unwrap().instantiate(&crate::parse_id(&d.id).unwrap()).unwrap()
}

/// Activates `inst`, runs one block over buffers for the whole layout, and returns the layout
/// with the value each output bus holds afterwards (`None` for a bus whose channels disagree).
fn activate_and_run(inst: &mut Instance) -> (Layout, Vec<Option<f32>>) {
    let layout = inst.configure(48_000.0, FRAMES, false).unwrap();
    let mut inputs = BusBuffers::new(&layout.inputs, FRAMES);
    let mut outputs = BusBuffers::new(&layout.outputs, FRAMES);
    inst.process(FRAMES, &mut inputs, &mut outputs, &mut [], &[], 0, 0, None).unwrap();
    let values = (0..layout.outputs.len())
        .map(|b| {
            let first = outputs.channel(b, 0)?[0];
            (0..outputs.channels(b)).all(|ch| outputs.channel(b, ch).unwrap().iter().all(|&x| x == first)).then_some(first)
        })
        .collect();
    (layout, values)
}

#[test]
fn thirty_two_output_buses_activate_with_the_full_layout() {
    let mut inst = instance("Fixture Buses 32");
    let (layout, values) = activate_and_run(&mut inst);
    assert_eq!(layout.outputs, vec![2; 32], "every declared bus, stereo");
    let expected: Vec<Option<f32>> = (1..=32).map(|b| Some(b as f32)).collect();
    assert_eq!(values, expected, "the plug-in was given and wrote all 32 buses");
}

#[test]
fn sixty_five_output_buses_activate_with_the_first_sixty_four_and_a_warning() {
    let mut inst = instance("Fixture Buses 65");
    let (layout, values) = activate_and_run(&mut inst);
    assert!(inst.is_active(), "an over-limit layout is not refused");
    assert_eq!(layout.outputs, vec![2; 64], "the first MAX_BUSES buses");
    let expected: Vec<Option<f32>> = (1..=64).map(|b| Some(b as f32)).collect();
    assert_eq!(values, expected, "the plug-in was given and wrote the first 64 buses");
    assert_eq!((layout.declared_inputs, layout.declared_outputs), (0, 65));
    assert_eq!(
        layout.bus_limit_warning("Fixture Buses 65").as_deref(),
        Some("Fixture Buses 65: declares 65 audio output buses; only the first 64 per direction are connected")
    );
    let mut within = instance("Fixture Buses 32");
    assert_eq!(activate_and_run(&mut within).0.bus_limit_warning("Fixture Buses 32"), None, "within the limit: no warning");
}
