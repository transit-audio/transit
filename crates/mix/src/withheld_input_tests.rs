//! Live input withheld from the mix: recorded and metered by its tracks, played by nothing.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::tests::PlanRig;
use super::*;

const BLOCK: usize = 480;
/// What the withheld pair carries, and what the ordinary pair before it carries.
const WITHHELD: [f32; 2] = [0.5, -0.25];
const ORDINARY: [f32; 2] = [0.125, 0.0625];

/// A stereo audio track reading the live input's first pair, record-armed.
fn armed() -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().mixer.record_arm = true;
    (s, t)
}

/// A stopped engine playing `s`, with room for a withheld pair's meter.
fn rig(s: &Session) -> PlanRig {
    let mut rig = PlanRig::new(BLOCK);
    rig.publish(s);
    rig.eng.monitor_only = true;
    rig.eng.swap_withheld_storage(&mut vec![vec![0.0; BLOCK]; 2]);
    // Past the monitoring switch's own ramp, on silence.
    rig.eng.input = vec![vec![0.0; BLOCK]; 2];
    let _ = rig.render(0);
    rig
}

fn meter(rig: &PlanRig, t: TrackId) -> StripMeter {
    rig.eng.meters().find(|(id, _)| *id == t).map(|(_, m)| m.clone()).unwrap()
}

fn peak(out: &[Vec<f32>]) -> f32 {
    out.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
}

#[test]
fn withholding_moves_the_channels_out_of_the_input() {
    let (s, _) = armed();
    let mut rig = rig(&s);
    rig.eng.input = vec![vec![ORDINARY[0]; BLOCK], vec![ORDINARY[1]; BLOCK], vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
    rig.eng.withhold_input(Some((2, 2)), BLOCK);
    assert_eq!(rig.eng.withheld_input(), Some((2, 2)));
    assert!(rig.eng.input[0].iter().all(|x| *x == ORDINARY[0]) && rig.eng.input[1].iter().all(|x| *x == ORDINARY[1]), "the other channels stay");
    assert!(rig.eng.input[2].iter().chain(&rig.eng.input[3]).all(|x| *x == 0.0), "the withheld channels are silence in the input");
    assert_eq!(rig.eng.withheld.metered(2).unwrap(), &[WITHHELD[0]; BLOCK][..]);
    assert_eq!(rig.eng.withheld.metered(3).unwrap(), &[WITHHELD[1]; BLOCK][..]);
    assert!(rig.eng.withheld.metered(1).is_none() && rig.eng.withheld.metered(4).is_none());
    // The next block withholds nothing: the input passes as it is.
    rig.eng.input[2] = vec![WITHHELD[0]; BLOCK];
    rig.eng.withhold_input(None, BLOCK);
    assert_eq!(rig.eng.withheld_input(), None);
    assert!(rig.eng.input[2].iter().all(|x| *x == WITHHELD[0]) && rig.eng.withheld.metered(2).is_none());
}

#[test]
fn channels_are_withheld_whole_without_storage_and_in_a_short_block() {
    let (s, _) = armed();
    let mut rig = rig(&s);
    // No storage at all: the meter has nothing to read, and the input is silence all the same.
    rig.eng.swap_withheld_storage(&mut Vec::new());
    rig.eng.input = vec![vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
    rig.eng.withhold_input(Some((0, 2)), BLOCK);
    assert!(rig.eng.input.iter().flatten().all(|x| *x == 0.0));
    assert_eq!(rig.eng.withheld.metered(0), Some(&[][..]));
    // Storage shorter than the block, and a block shorter than the buffers: the input's channels
    // are silence in their whole length, and the storage past the block holds no older samples.
    rig.eng.swap_withheld_storage(&mut vec![vec![9.0; 100]; 2]);
    rig.eng.input = vec![vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
    rig.eng.withhold_input(Some((0, 2)), 64);
    assert!(rig.eng.input.iter().flatten().all(|x| *x == 0.0), "not only the block's frames");
    let held = rig.eng.withheld.metered(0).unwrap();
    assert!(held[..64].iter().all(|x| *x == WITHHELD[0]) && held[64..].iter().all(|x| *x == 0.0), "{held:?}");
    // A range past the input's channels withholds what exists of it.
    rig.eng.input = vec![vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
    rig.eng.withhold_input(Some((1, 2)), BLOCK);
    assert!(rig.eng.input[0].iter().all(|x| *x == WITHHELD[0]) && rig.eng.input[1].iter().all(|x| *x == 0.0));
}

/// An armed track that would hear its input (Monitor Armed Tracks on, stopped or recording): with
/// its input withheld the mix is silent and its meter shows the input's level.
#[test]
fn an_armed_track_meters_a_withheld_input_and_plays_none_of_it() {
    for recording in [false, true] {
        let (s, t) = armed();
        let mut rig = rig(&s);
        (rig.eng.monitor_only, rig.eng.recording) = (!recording, recording);
        rig.eng.input = vec![vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
        rig.eng.withhold_input(Some((0, 2)), BLOCK);
        let out = rig.render(0);
        assert_eq!(peak(&out), 0.0, "recording {recording}: nothing of the input is played");
        let m = meter(&rig, t);
        assert_eq!(m.peak, [WITHHELD[0], WITHHELD[1].abs()], "recording {recording}: the meter shows the level the take gets");
        assert!(m.rms[0] > 0.0);
    }
}

/// The same track, nothing withheld: heard, and metered from its strip as always.
#[test]
fn an_input_that_is_not_withheld_is_heard_and_metered_as_before() {
    let (s, t) = armed();
    let mut rig = rig(&s);
    rig.eng.input = vec![vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
    rig.eng.withhold_input(None, BLOCK);
    let out = rig.render(0);
    assert_eq!([out[0][400], out[1][400]], WITHHELD, "the input is heard");
    assert_eq!(meter(&rig, t).peak, [WITHHELD[0], WITHHELD[1].abs()], "the strip's own reading");
}

/// A track on the ordinary pair beside a withheld pair is heard; one on the withheld pair is not,
/// whatever it is routed through, because its strip has nothing of the input.
#[test]
fn a_track_on_other_channels_than_the_withheld_ones_is_heard() {
    let (mut s, on_ordinary) = armed();
    // A two-input device whose live input carries the System Audio pair after its own channels.
    let mut io = transit_model::IoMap::for_device("", "", 2, 2);
    io.system_audio = Some(2);
    let on_withheld = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(on_ordinary).unwrap().mixer.input = Route::Hardware("In 1-2".into());
    let w = s.track_mut(on_withheld).unwrap();
    (w.mixer.record_arm, w.mixer.input) = (true, Route::Hardware(transit_model::SYSTEM_AUDIO_PATH.into()));
    let mut rig = PlanRig::new(BLOCK);
    rig.comp.set_io(Arc::new(io));
    rig.publish(&s);
    rig.eng.monitor_only = true;
    rig.eng.swap_withheld_storage(&mut vec![vec![0.0; BLOCK]; 2]);
    rig.eng.input = vec![vec![0.0; BLOCK]; 4];
    let _ = rig.render(0);
    rig.eng.input = vec![vec![ORDINARY[0]; BLOCK], vec![ORDINARY[1]; BLOCK], vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
    rig.eng.withhold_input(Some((2, 2)), BLOCK);
    let out = rig.render(0);
    assert_eq!([out[0][400], out[1][400]], ORDINARY, "only the ordinary input is in the mix");
    assert_eq!(meter(&rig, on_ordinary).peak, ORDINARY, "its strip's own reading");
    assert_eq!(meter(&rig, on_withheld).peak, [WITHHELD[0], WITHHELD[1].abs()], "the withheld input is metered");
}

/// Input Monitoring on a track that is not armed plays the input (silence, withheld) and meters
/// its strip, as an unarmed track always does: no level shows where nothing is recorded.
#[test]
fn an_unarmed_monitoring_track_on_a_withheld_input_is_silent_and_meters_its_strip() {
    let (mut s, t) = armed();
    let m = &mut s.track_mut(t).unwrap().mixer;
    (m.record_arm, m.input_monitor) = (false, true);
    let mut rig = rig(&s);
    rig.eng.input = vec![vec![WITHHELD[0]; BLOCK], vec![WITHHELD[1]; BLOCK]];
    rig.eng.withhold_input(Some((0, 2)), BLOCK);
    assert_eq!(peak(&rig.render(0)), 0.0);
    assert_eq!(meter(&rig, t).peak, [0.0; 2]);
}
