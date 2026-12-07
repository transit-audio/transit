//! A plug-in declaring more audio ports than the host provides for (#298), against the fixture's
//! `ports` build: each plug-in writes `port + 1` into every output port it is given.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

const FRAMES: usize = 64;

fn instance(name: &str) -> Instance {
    crate::set_scan_extra_dirs_only(true);
    let descriptors = crate::scan_paths(&[fixture::unregistered_ports_fixture_dir().to_path_buf()]);
    let d = descriptors.iter().find(|d| d.name == name).unwrap();
    Bundle::load(&d.path).unwrap().instantiate(&d.plugin_id).unwrap()
}

/// Reads the output ports, activates, runs one block over buffers for every port read, and
/// returns the declared count with the value each output port holds afterwards (`None` for a
/// port whose channels disagree).
fn activate_and_run(inst: &mut Instance) -> (u32, Vec<Option<f32>>) {
    let (declared, outs) = inst.audio_ports(false);
    let mut inputs = PortBuffers::new(&[], FRAMES);
    let mut outputs = PortBuffers::new(&outs.iter().map(|p| p.channels).collect::<Vec<_>>(), FRAMES);
    inst.activate(48_000.0, 1, FRAMES as u32).unwrap();
    inst.process(FRAMES, 0, &mut inputs, &mut outputs, &[], 0, None, None, None).unwrap();
    let values = (0..outs.len())
        .map(|port| {
            let first = outputs.channel(port, 0)?[0];
            (0..outputs.channels(port)).all(|ch| outputs.channel(port, ch).unwrap().iter().all(|&x| x == first)).then_some(first)
        })
        .collect();
    (declared, values)
}

#[test]
fn thirty_two_output_ports_activate_with_every_port() {
    let mut inst = instance("Fixture Ports 32");
    let (declared, values) = activate_and_run(&mut inst);
    let expected: Vec<Option<f32>> = (1..=32).map(|p| Some(p as f32)).collect();
    assert_eq!((declared, values), (32, expected), "the plug-in was given and wrote all 32 ports");
    assert_eq!(port_limit_warning("Fixture Ports 32", 0, declared), None, "within the limit: no warning");
}

#[test]
fn sixty_five_output_ports_activate_with_the_first_sixty_four_and_a_warning() {
    let mut inst = instance("Fixture Ports 65");
    let (declared, values) = activate_and_run(&mut inst);
    let expected: Vec<Option<f32>> = (1..=64).map(|p| Some(p as f32)).collect();
    assert_eq!((declared, values), (65, expected), "the plug-in was given and wrote the first 64 ports");
    assert_eq!(
        port_limit_warning("Fixture Ports 65", 0, declared).as_deref(),
        Some("Fixture Ports 65: declares 65 audio output ports; only the first 64 per direction are connected")
    );
}
