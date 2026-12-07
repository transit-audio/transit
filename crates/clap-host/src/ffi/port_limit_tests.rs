//! A plug-in's audio port layout against the host's limits (#298), with the fixture's strict
//! `ports` build: each plug-in checks, before touching a buffer, that it is active and that the
//! host handed it every declared port with its declared channels, fails the block otherwise, and
//! writes `port + 1` into every output port when the contract holds.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use clap_sys::process::CLAP_PROCESS_CONTINUE;

const FRAMES: usize = 64;

fn instance(name: &str) -> Instance {
    crate::set_scan_extra_dirs_only(true);
    let descriptors = crate::scan_paths(&[fixture::unregistered_ports_fixture_dir().to_path_buf()]);
    let d = descriptors.iter().find(|d| d.name == name).unwrap();
    Bundle::load(&d.path).unwrap().instantiate(&d.plugin_id).unwrap()
}

fn channels(ports: &[PortInfo]) -> Vec<u32> {
    ports.iter().map(|p| p.channels).collect()
}

/// Activates with buffers for exactly the given tables, runs one block, and returns the block's
/// result with the value each output port holds afterwards (`None` for a port whose channels
/// disagree or that has none).
fn run(inst: &mut Instance, ins: &[u32], outs: &[u32]) -> (Result<i32, ProcessError>, Vec<Option<f32>>) {
    let mut inputs = PortBuffers::try_new(ins, FRAMES).unwrap();
    let mut outputs = PortBuffers::try_new(outs, FRAMES).unwrap();
    inst.activate(48_000.0, 1, FRAMES as u32).unwrap();
    let status = inst.process(FRAMES, 0, &mut inputs, &mut outputs, &[], 0, None, None, None);
    let values = (0..outs.len())
        .map(|port| {
            let first = outputs.channel(port, 0)?[0];
            (0..outputs.channels(port)).all(|ch| outputs.channel(port, ch).unwrap().iter().all(|&x| x == first)).then_some(first)
        })
        .collect();
    (status, values)
}

#[test]
fn sixty_four_stereo_output_ports_get_a_full_table() {
    let mut inst = instance("Fixture Ports 64");
    let outs = inst.audio_ports(false).unwrap();
    assert_eq!(channels(&outs), vec![2; 64]);
    let (status, values) = run(&mut inst, &[], &channels(&outs));
    assert_eq!(status, Ok(CLAP_PROCESS_CONTINUE), "the strict fixture found the tables complete");
    assert_eq!(values, (1..=64).map(|p| Some(p as f32)).collect::<Vec<_>>(), "every port was given and written");
}

#[test]
fn thirty_two_stereo_output_ports_get_a_full_table() {
    let mut inst = instance("Fixture Ports 32");
    let outs = inst.audio_ports(false).unwrap();
    let (status, values) = run(&mut inst, &[], &channels(&outs));
    assert_eq!(status, Ok(CLAP_PROCESS_CONTINUE));
    assert_eq!(values, (1..=32).map(|p| Some(p as f32)).collect::<Vec<_>>());
}

#[test]
fn more_than_sixty_four_ports_are_refused_in_either_direction() {
    let inst = instance("Fixture Ports 65");
    assert_eq!(inst.audio_ports(false), Err("declares 65 audio output ports; at most 64 per direction are supported".into()));
    let inst = instance("Fixture Ports In 65");
    assert_eq!(inst.audio_ports(true), Err("declares 65 audio input ports; at most 64 per direction are supported".into()));
    assert_eq!(channels(&inst.audio_ports(false).unwrap()), [2], "its output side alone is within the limits");
}

#[test]
fn a_port_of_more_than_sixty_four_channels_is_refused_in_either_direction() {
    let inst = instance("Fixture Port 65 Channels");
    assert_eq!(inst.audio_ports(false), Err("audio output port 0 declares 65 channels; at most 64 per port are supported".into()));
    let inst = instance("Fixture Port In 65 Channels");
    assert_eq!(inst.audio_ports(true), Err("audio input port 0 declares 65 channels; at most 64 per port are supported".into()));
}

#[test]
fn the_strict_fixture_fails_a_block_given_a_short_table_without_touching_it() {
    // What the host did before #298 with 65 ports: a table of the first ones. The fixture reports
    // the violation as a failed block and writes nothing.
    let mut inst = instance("Fixture Ports 65");
    let (status, values) = run(&mut inst, &[], &[2; 64]);
    assert_eq!(status, Err(ProcessError::PluginReported));
    assert!(values.iter().all(|&v| v == Some(0.0)), "no buffer was written");
    // And a port with fewer channels than declared.
    let mut inst = instance("Fixture Ports 64");
    let mut short = vec![2; 64];
    short[63] = 1;
    assert_eq!(run(&mut inst, &[], &short).0, Err(ProcessError::PluginReported));
}

#[test]
fn the_strict_fixture_fails_a_block_while_inactive() {
    let mut inst = instance("Fixture Ports 64");
    let mut inputs = PortBuffers::try_new(&[], FRAMES).unwrap();
    let mut outputs = PortBuffers::try_new(&[2; 64], FRAMES).unwrap();
    inst.activate(48_000.0, 1, FRAMES as u32).unwrap();
    // The host's own guard stops an inactive instance first; reach the fixture with the host
    // believing it active while the plug-in was told otherwise.
    let deactivate = inst.vt().deactivate.unwrap();
    // SAFETY: valid, active instance of the fixture; the host's flag stays set, so the next
    // `process` reaches the plug-in, which must refuse it (the fixture's `deactivate` is
    // idempotent, so the host's own one at drop is harmless).
    unsafe { deactivate(inst.plugin) };
    let status = inst.process(FRAMES, 0, &mut inputs, &mut outputs, &[], 0, None, None, None);
    assert_eq!(status, Err(ProcessError::PluginReported));
}

#[test]
fn a_port_whose_information_cannot_be_read_is_refused_in_either_direction_until_it_can() {
    let inst = instance("Fixture Ports Query");
    assert_eq!((channels(&inst.audio_ports(true).unwrap()), channels(&inst.audio_ports(false).unwrap())), (vec![2, 2], vec![2, 2]));
    // A failed `get` does not make the port empty: the layout is unknown, so it is refused.
    assert!(inst.load_state(b"fail:in:1"));
    assert_eq!(inst.audio_ports(true), Err("audio input port 1 could not be read; its channel layout is unknown".into()));
    assert_eq!(channels(&inst.audio_ports(false).unwrap()), [2, 2], "the other direction reads as before");
    assert!(inst.load_state(b"fail:out:0"));
    assert_eq!(inst.audio_ports(false), Err("audio output port 0 could not be read; its channel layout is unknown".into()));
    assert_eq!(channels(&inst.audio_ports(true).unwrap()), [2, 2]);
    assert!(inst.load_state(b"readable"));
    assert_eq!((channels(&inst.audio_ports(true).unwrap()), channels(&inst.audio_ports(false).unwrap())), (vec![2, 2], vec![2, 2]), "readable again");
}
