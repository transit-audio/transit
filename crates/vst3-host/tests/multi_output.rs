//! ADR 0068 installment M3: a VST3 instrument's extra output buses through the host, with the
//! fixture's "Fixture Multi Out" (feature `outputs`): output buses Main (stereo), Snare (mono), Hat
//! (stereo, flagged active by default) and Tom (stereo) carry 1, 2, 3 and 4, and every extra bus the
//! host leaves inactive returns its sound to Main, so Main tells which buses are active (10 with none).
//!
//! The host describes the extra buses (decision 1.1); activates exactly the routed ones (4.1),
//! whatever their default flag, before the first block when the set is handed before `prepare`
//! (4.5, no re-preparation counted), and by a re-preparation on the main thread when it changes
//! (4.2: taken, released, taken again); writes each taken output in the same call at every block
//! size and silence for an unrouted, refused, undeclared or silence-flagged bus; fades the taken
//! outputs as it fades Main on a held block; re-reads its buses on `kIoChanged`; and never asks an
//! extra bus for another width (the fixture records any such request as a violation).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use transit_dsp::{OutputSet, OutputTap, Plugin};

mod common;
use common::outputs_fixture_dir;

const BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];

/// The tests of this binary run one at a time (instances and their servicing are shared).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A fresh instance (`create` prepares it once, with no output routed).
fn create() -> Box<dyn Plugin> {
    let found = transit_vst3_host::scan_paths(&[outputs_fixture_dir().to_path_buf()]);
    let id = found.into_iter().find(|d| d.name == "Fixture Multi Out").unwrap().id;
    transit_vst3_host::create(&id).unwrap()
}

fn set(indices: &[u32]) -> OutputSet {
    OutputSet::from_indices(indices.iter().copied())
}

/// What the fixture reports: (activations, active extra buses as bits, violation).
fn report(p: &mut Box<dyn Plugin>) -> (u32, u32, String) {
    let state = String::from_utf8_lossy(&p.save_state().expect("the fixture's state")).into_owned();
    let field = |key: &str| -> String {
        let at = state.find(&format!("{key}=")).unwrap_or_else(|| panic!("{key} in {state:?}")) + key.len() + 1;
        state[at..].split(';').next().unwrap().trim_end_matches('\0').to_string()
    };
    (field("activations").parse().unwrap(), field("active").parse().unwrap(), field("violation"))
}

/// One block of `frames`: Main's left channel and taps at `indices` (each as wide as the fixture's
/// bus, two channels for an index it does not declare), every buffer starting at 0.5 so a tap the
/// host left unwritten shows.
fn block(p: &mut Box<dyn Plugin>, frames: usize, indices: &[u32]) -> (Vec<f32>, Vec<Vec<Vec<f32>>>) {
    let mut io = vec![vec![0.5f32; frames]; 2];
    let mut taps: Vec<OutputTap> =
        indices.iter().map(|&index| OutputTap { index, buf: vec![vec![0.5; frames]; if index == 1 { 1 } else { 2 }] }).collect();
    p.process_outputs(&mut io, &mut taps, frames);
    (io.swap_remove(0), taps.into_iter().map(|t| t.buf).collect())
}

fn all(chs: &[Vec<f32>], v: f32) -> bool {
    chs.iter().flatten().all(|x| *x == v)
}

/// Decision 1.1 and 4.1: the extra buses are described by index, name and width; with nothing
/// routed none is active, the one flagged active by default included, so every extra bus's sound is
/// on Main (10).
#[test]
fn the_host_describes_the_extra_buses_and_activates_none_unrouted() {
    let _g = serial();
    let mut p = create();
    let shape: Vec<(u32, Option<u32>, String, u16)> = p.outputs().into_iter().map(|o| (o.index, o.id, o.name, o.channels)).collect();
    assert_eq!(shape, vec![(1, None, "Snare".into(), 1), (2, None, "Hat".into(), 2), (3, None, "Tom".into(), 2)]);
    let (main, _) = block(&mut p, 64, &[]);
    assert!(main.iter().all(|x| *x == 10.0), "every extra bus returned to Main: {:?}", &main[..4]);
    let (_, active, violation) = report(&mut p);
    assert_eq!((active, violation.as_str()), (0, "none"), "Hat's default flag does not activate it");
}

/// Decision 4.5 and 2.3: the routed set handed before `prepare` is active from the first block,
/// with no re-preparation after it; each taken output is written in the same call as Main at every
/// block size; an unrouted bus (Hat) and an undeclared one (9) read silence.
#[test]
fn routed_outputs_are_active_from_the_first_block_and_written_at_every_block_size() {
    let _g = serial();
    for frames in BLOCKS {
        let mut p = create();
        p.route_outputs(set(&[1, 3]));
        p.prepare(48_000.0, frames, 2);
        let (prepared, active, _) = report(&mut p);
        assert_eq!(active, 0b1010, "block {frames}: Snare and Tom active at the first preparation");
        for _ in 0..4 {
            let (main, taps) = block(&mut p, frames, &[1, 3, 2, 9]);
            assert!(main.iter().all(|x| *x == 4.0), "block {frames}: Main 1 plus Hat's returned 3: {:?}", &main[..1]);
            assert!(all(&taps[0], 2.0), "block {frames}: Snare");
            assert!(all(&taps[1], 4.0), "block {frames}: Tom");
            assert!(all(&taps[2], 0.0), "block {frames}: an unrouted bus is silent");
            assert!(all(&taps[3], 0.0), "block {frames}: an undeclared bus is silent");
            p.route_outputs(set(&[1, 3]));
        }
        let serviced = transit_vst3_host::service_requests();
        assert_eq!((serviced.restarted, serviced.outputs_updated), (0, 0), "block {frames}: no re-preparation");
        assert_eq!(report(&mut p).0, prepared, "block {frames}: no activation after the first block");
    }
}

/// Decision 4.2: an output taken, released and taken again on a running instance. Main keeps what it
/// played until the main thread re-prepares; each change is one re-preparation, "outputs updated";
/// an unchanged set re-prepares nothing.
#[test]
fn an_output_taken_released_and_taken_again() {
    let _g = serial();
    let mut p = create();
    p.prepare(48_000.0, 64, 2);
    let (base, _, _) = report(&mut p);
    let snare = |p: &mut Box<dyn Plugin>| block(p, 64, &[1]);
    let (main, taps) = snare(&mut p);
    assert!(main.iter().all(|x| *x == 10.0) && all(&taps[0], 0.0), "nothing routed");
    p.route_outputs(set(&[1]));
    let (main, taps) = snare(&mut p);
    assert!(main.iter().all(|x| *x == 10.0) && all(&taps[0], 0.0), "Main as it was until the main thread re-prepares");
    let s = transit_vst3_host::service_requests();
    assert_eq!((s.restarted, s.outputs_updated), (1, 1), "taken: one re-preparation");
    let (main, taps) = snare(&mut p);
    assert!(main.iter().all(|x| *x == 8.0) && all(&taps[0], 2.0), "taken: Snare on its output, not on Main: {:?}", &main[..1]);
    p.route_outputs(set(&[1]));
    assert_eq!(transit_vst3_host::service_requests().restarted, 0, "an unchanged set re-prepares nothing");
    p.route_outputs(OutputSet::NONE);
    assert_eq!(transit_vst3_host::service_requests().outputs_updated, 1, "released");
    let (main, taps) = snare(&mut p);
    assert!(main.iter().all(|x| *x == 10.0) && all(&taps[0], 0.0), "released: Snare back on Main");
    p.route_outputs(set(&[1]));
    assert_eq!(transit_vst3_host::service_requests().outputs_updated, 1, "taken again");
    let (main, taps) = snare(&mut p);
    assert!(main.iter().all(|x| *x == 8.0) && all(&taps[0], 2.0), "taken again");
    let (activations, active, violation) = report(&mut p);
    assert_eq!((activations - base, active, violation.as_str()), (3, 0b10, "none"), "three re-preparations, Snare active");
}

/// Decision 4.2 and 2.3: a block the audio side skips because the main thread holds the instance
/// fades every taken output out as it fades Main, and the next block fades them back in alike.
#[test]
fn a_held_block_fades_the_taken_outputs_as_it_fades_main() {
    let _g = serial();
    let mut p = create();
    p.route_outputs(set(&[1, 2, 3]));
    p.prepare(48_000.0, 256, 2);
    let alike = |what: &str, (main, taps): &(Vec<f32>, Vec<Vec<Vec<f32>>>)| {
        for i in 0..256 {
            assert_eq!(taps[0][0][i], 2.0 * main[i], "{what}: Snare at {i}");
            assert!(taps[1].iter().all(|c| c[i] == 3.0 * main[i]), "{what}: Hat at {i}");
            assert!(taps[2].iter().all(|c| c[i] == 4.0 * main[i]), "{what}: Tom at {i}");
        }
    };
    let first = block(&mut p, 256, &[1, 2, 3]);
    assert!(first.0.iter().all(|x| *x == 1.0), "every extra bus active: Main plays 1");
    alike("processed", &first);
    let held = transit_vst3_host::while_instances_held(|| block(&mut p, 256, &[1, 2, 3]));
    assert_eq!(held.0[0], 1.0, "the fade starts at the last sample");
    assert!(held.0[96..].iter().all(|x| *x == 0.0), "then silence");
    alike("held", &held);
    let back = block(&mut p, 256, &[1, 2, 3]);
    assert_eq!(back.0[0], 0.0, "the fade back in starts at silence");
    alike("faded back in", &back);
}

/// Decision 4.2's last sentence and decision 3's layout row (the host's part): a plug-in that drops
/// and restores buses (`kIoChanged`) is re-read and re-prepared keeping the routed set by index; a
/// routed bus that is gone reads silence and is active again when it returns.
#[test]
fn a_plug_in_that_changes_its_buses_is_re_read_keeping_the_routes() {
    let _g = serial();
    let mut p = create();
    p.route_outputs(set(&[1, 3]));
    p.prepare(48_000.0, 64, 2);
    assert!(p.load_state(b"layout:1"));
    assert_eq!(transit_vst3_host::service_requests().restarted, 1, "kIoChanged re-prepares");
    assert_eq!(p.outputs().iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), vec!["Snare"]);
    let (main, taps) = block(&mut p, 64, &[1, 3]);
    assert!(main.iter().all(|x| *x == 1.0), "only Snare declared, and it is active");
    assert!(all(&taps[0], 2.0) && all(&taps[1], 0.0), "Snare plays; Tom is gone");
    assert!(p.load_state(b"layout:3"));
    assert_eq!(transit_vst3_host::service_requests().restarted, 1);
    assert_eq!(p.outputs().len(), 3);
    let (main, taps) = block(&mut p, 64, &[1, 3]);
    assert!(main.iter().all(|x| *x == 4.0) && all(&taps[0], 2.0) && all(&taps[1], 4.0), "Tom back and active: {:?}", &main[..1]);
    assert_eq!(report(&mut p).2, "none", "never asked an extra bus for another width");
}

/// A routed bus the plug-in refuses to activate, and a bus whose channels the plug-in flags silent,
/// read silence (whatever their buffers hold); the refused bus's sound stays on Main.
#[test]
fn a_refused_bus_and_a_silence_flagged_bus_read_silence() {
    let _g = serial();
    let mut p = create();
    assert!(p.load_state(b"refuse:3;quiet:1"));
    p.route_outputs(set(&[1, 3]));
    p.prepare(48_000.0, 64, 2);
    let (main, taps) = block(&mut p, 64, &[1, 3]);
    assert!(all(&taps[0], 0.0), "Snare flagged silent: its 9s are not read");
    assert!(all(&taps[1], 0.0), "Tom refused: silent");
    assert!(main.iter().all(|x| *x == 8.0), "Main 1 plus Hat 3 and Tom 4 returned: {:?}", &main[..1]);
    let (_, active, _) = report(&mut p);
    assert_eq!(active, 0b10, "only Snare active");
}

/// Decision 4.2 for an offline instance: a changed routed set is a pending request of its own, and
/// its offline service re-prepares the instance exactly as a live service does.
#[test]
fn an_offline_instance_is_reactivated_when_its_routed_set_changes() {
    let _g = serial();
    let mut p = create();
    p.prepare(48_000.0, 64, 2);
    let mut service = p.offline_service().expect("adopted on the instance's main thread");
    assert!(!p.main_thread_requests_pending(), "nothing asked yet");
    let (base, _, _) = report(&mut p);
    p.route_outputs(set(&[1]));
    assert!(p.main_thread_requests_pending(), "a changed set is pending");
    assert!(matches!(service.service(), transit_dsp::OfflineServiced::Done));
    assert!(!p.main_thread_requests_pending(), "answered");
    let (activations, active, violation) = report(&mut p);
    assert_eq!((activations - base, active, violation.as_str()), (1, 0b10, "none"), "one re-preparation, Snare active");
    let (main, taps) = block(&mut p, 64, &[1]);
    assert!(main.iter().all(|x| *x == 8.0) && all(&taps[0], 2.0), "Snare on its output");
}

/// Issue #365: the live list the host side shows (`declared_outputs`) is the one the activation
/// found, and it follows a layout the plug-in changes (`kIoChanged`), its version moving with it.
#[test]
fn the_live_list_follows_a_layout_the_plug_in_changes() {
    let _g = serial();
    let mut p = create();
    let live = p.declared_outputs().expect("a VST3 instance hands out its live list");
    let names = |l: &transit_dsp::DeclaredOutputs| l.get().into_iter().map(|o| o.name).collect::<Vec<_>>();
    assert_eq!(names(&live), vec!["Snare", "Hat", "Tom"], "found at the creation's activation");
    assert_eq!(live.get(), p.outputs());
    let first = live.version();
    assert!(p.load_state(b"layout:1"));
    assert_eq!(transit_vst3_host::service_requests().restarted, 1, "kIoChanged re-prepares");
    assert_eq!(names(&live), vec!["Snare"]);
    assert!(live.version() > first, "the version moved");
    let second = live.version();
    p.prepare(48_000.0, 64, 2);
    assert_eq!(live.version(), second, "the same layout again is no change");
    assert!(p.load_state(b"layout:3"));
    assert_eq!(transit_vst3_host::service_requests().restarted, 1);
    assert_eq!(names(&live), vec!["Snare", "Hat", "Tom"]);
    assert!(live.version() > second);
}
