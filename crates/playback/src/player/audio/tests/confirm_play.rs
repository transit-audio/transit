//! Confirmed writes at the Player (#614, the bounded C3 design): a write report is published only
//! once its output occurrence `q` (the Main output render ordinal carrying the application) was
//! given to the device in a fill that succeeded; what the converter discards at a Locate or a Stop
//! is delivered `unheard` (governing state only), and each writing track is cut there with real
//! values on both sides. Device-free: a 48 kHz session at a 44.1 kHz device (or 48 kHz), 128-frame
//! callbacks, a track writing Volume, and (with `latent`) another track holding the fake
//! `clap:test.latent`, so the plan's compensation is 960 samples and the writing track's fader
//! (no insert of its own) reaches Main 960 samples after it acts.
use super::*;
use transit_mix::{StampKind, WriteStamp};

/// The event at the ninth callback.
#[derive(Clone, Copy, Debug)]
enum At {
    Locate(i64),
    Stop,
}

/// Plays from 96,000 at a `device` rate under 48 kHz with a track writing Volume (a step published
/// at the third callback), `latent` or not; at the ninth callback `event`; eight callbacks
/// more. Every report, and the omitted count.
fn play(device: u32, latent: bool, event: At) -> (Vec<WriteStamp>, u64) {
    use transit_model::{AutoParam, AutomationMode, ChannelFormat, Insert, TrackKind};
    let mut session = Session::default();
    session.edit.click = false;
    session.edit.delay_compensation = true;
    let t = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    {
        let m = &mut session.track_mut(t).unwrap().mixer;
        m.automation_mode = AutomationMode::Touch;
        m.writing = vec![AutoParam::Volume];
    }
    if latent {
        let held = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        session.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new("clap:test.latent")));
    }
    session.write_serial = 1;
    let (mut control, mut audio, _shared) = fixture_rates(device, 48_000, Arc::new(session.clone()), 1);
    let mut buffer = vec![0.0f32; 128];
    fill(&mut audio, &mut buffer);
    control.service(&mut make);
    control.send_action(Command::Play { from: 96_000, end: None, looped: None }, true).unwrap();
    let mut stamps = Vec::new();
    let mut buffer = vec![0.0f32; 256];
    for k in 0..16 {
        if k == 2 {
            // A step of the pass: its Applied opens the ride in this play.
            session.write_serial = 2;
            control.request(Arc::new(session.clone()), None).unwrap();
            control.service(&mut make);
        }
        if k == 8 {
            match event {
                At::Locate(x) => {
                    control.send_action(Command::Locate(x), true).unwrap();
                }
                At::Stop => {
                    control.stop().unwrap();
                }
            }
        }
        fill(&mut audio, &mut buffer);
        control.service(&mut make);
        control.sessions.bridge.take_write_stamps(&mut stamps);
    }
    if latent {
        assert_eq!(audio.plans.engine().latency, 960, "the plan compensates the latent track");
    }
    let omitted = control.sessions.bridge.write_stamps_omitted();
    control.retire(audio.plans, audio.actions);
    (stamps, omitted)
}

/// The heard cuts of a stream: kind, source ordinal, position.
fn cuts(v: &[WriteStamp]) -> Vec<(StampKind, i64, i64)> {
    v.iter().filter(|x| !x.unheard && matches!(x.kind, StampKind::End | StampKind::Start)).map(|x| (x.kind, x.ordinal.get(), x.at)).collect()
}

/// The judgment's latent-path counterexample: the measured converted Locate (output discarded in
/// `[1098, 1115)`) with 960 samples of compensation after the writing fader. The applications
/// whose output was discarded are 138 to 154: the ride is cut there (End 96,137, Start 96,155),
/// and again at the material jump (End 97,114, Start 5,000), whose applications survive in the
/// delay line and are heard 960 samples later. Nothing is omitted (a proven discard).
/// Negative control: classifying by the application ordinal (`after` 0 on the strip's reports, a
/// converter-depth hold): the cut lands at 1,097/1,115 and the surviving 1,098 to 1,114 are lost.
#[test]
fn a_locate_behind_960_samples_of_compensation_cuts_where_the_output_was_discarded() {
    let (v, omitted) = play(44_100, true, At::Locate(5_000));
    assert_eq!(
        cuts(&v),
        vec![(StampKind::End, 137, 96_137), (StampKind::Start, 155, 96_155), (StampKind::End, 1_114, 97_114), (StampKind::Start, 1_115, 5_000)],
        "{v:?}"
    );
    assert_eq!(omitted, 0, "a proven discard is no omission");
}

/// The same Locate with no compensation: one cut, at the last presented application (End 97,097)
/// and at the new material (Start 5,000); the material jump's End at 1,114, rendered but never
/// presented, arrives unheard.
#[test]
fn a_converted_locate_ends_the_ride_at_the_last_presented_read() {
    let (v, omitted) = play(44_100, false, At::Locate(5_000));
    assert_eq!(cuts(&v), vec![(StampKind::End, 1_097, 97_097), (StampKind::Start, 1_115, 5_000)], "{v:?}");
    assert!(v.iter().any(|x| x.unheard && x.kind == StampKind::End && x.ordinal.get() == 1_114), "the unheard End: {v:?}");
    assert_eq!(omitted, 0);
    // The cut's End closes the run the reports before it belong to (the interface would take
    // another run as a cut of its own and drop the End's point).
    let end = v.iter().position(|x| !x.unheard && x.kind == StampKind::End).unwrap();
    let before = v[..end].iter().rev().find(|x| !x.unheard && x.kind != StampKind::Took).expect("a report before the cut");
    assert_eq!(v[end].run, before.run, "one run up to the cut: {v:?}");
}

/// A converted Stop: the ride ends at the last presented application (1,097); everything rendered
/// after it is unheard; the Stopped report arrives after it.
/// Negative control: the reset not ending the confirmed play (`end_play` empty): the End at 1,114
/// is heard.
#[test]
fn a_converted_stop_ends_the_ride_at_the_last_presented_read() {
    let (v, omitted) = play(44_100, false, At::Stop);
    assert_eq!(cuts(&v), vec![(StampKind::End, 1_097, 97_097)], "{v:?}");
    let stopped = v.iter().position(|x| x.kind == StampKind::Stopped).expect("Stopped");
    assert!(v[..stopped].iter().any(|x| x.unheard && x.ordinal.get() == 1_114), "the unheard End before Stopped: {v:?}");
    assert_eq!(omitted, 0);
}

/// A Stop behind 960 samples of compensation (the Stop clears the delay lines): the ride ends at
/// application 137, the last whose output was presented, at a converted rate; at equal rates the
/// last presented output is the last rendered sample, so the ride ends 960 samples before the last
/// rendered application.
/// Negative control: equal rates taken as confirming a delayed application (`after` 0): the End
/// lands at the last rendered read.
#[test]
fn a_stop_behind_960_samples_of_compensation_ends_where_the_output_was_last_presented() {
    let (v, _) = play(44_100, true, At::Stop);
    assert_eq!(cuts(&v), vec![(StampKind::End, 137, 96_137)], "{v:?}");
    let (v, _) = play(48_000, true, At::Stop);
    // Eight 128-frame callbacks at equal rates render and present ordinals 0 to 1,023.
    assert_eq!(cuts(&v), vec![(StampKind::End, 1_023 - 960, 96_063)], "{v:?}");
}

/// The fader's value at step `s` of a ride (dB): 6 dB higher at every step from -30.
fn step_db(s: u64) -> f32 {
    -30.0 + 6.0 * (s as f32 - 1.0)
}

/// The callbacks at which a ride moves the fader (each 1,152 frames apart at equal rates, longer
/// than the 960-sample hand glide, so each glide lands before the next move).
const MOVES: [usize; 4] = [2, 11, 20, 29];
/// The callback at which the ride's play stops, and the callbacks played in all.
const RIDE_STOP: usize = 40;
const RIDE_CALLBACKS: usize = 44;

/// A ride through the Player: a 48 kHz session at a `device` rate, 128-frame callbacks, playing
/// from 96,000; the writing track holds an insert of `before` samples ahead of its fader, and
/// (when `after` > 0) another track holds one of `before + after`, so the plan compensates
/// `before + after` and the writing fader reaches Main `after` samples after it acts. The fader
/// moves at each callback of [`MOVES`] (step 2, 3, ...: [`step_db`]); Stop at [`RIDE_STOP`]. Every
/// report, and the omissions.
fn ride(device: u32, before: usize, after: usize) -> (Vec<WriteStamp>, transit_mix::WriteOmissions) {
    use transit_model::{AutoParam, AutomationMode, ChannelFormat, Insert, TrackKind};
    let mut session = Session::default();
    session.edit.click = false;
    session.edit.delay_compensation = true;
    let t = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    {
        let m = &mut session.track_mut(t).unwrap().mixer;
        m.automation_mode = AutomationMode::Touch;
        m.writing = vec![AutoParam::Volume];
        m.volume_db = step_db(1);
        if before > 0 {
            m.inserts.push(Some(Insert::new(format!("clap:test.lat.{before}"))));
        }
    }
    if after > 0 {
        let held = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        session.track_mut(held).unwrap().mixer.inserts.push(Some(Insert::new(format!("clap:test.lat.{}", before + after))));
    }
    session.write_serial = 1;
    let (mut control, mut audio, _shared) = fixture_rates(device, 48_000, Arc::new(session.clone()), 1);
    let mut buffer = vec![0.0f32; 128];
    fill(&mut audio, &mut buffer);
    control.service(&mut make);
    control.send_action(Command::Play { from: 96_000, end: None, looped: None }, true).unwrap();
    let mut stamps = Vec::new();
    let mut buffer = vec![0.0f32; 256];
    let mut serial = 1;
    for k in 0..RIDE_CALLBACKS {
        if MOVES.contains(&k) {
            serial += 1;
            session.write_serial = serial;
            session.track_mut(t).unwrap().mixer.volume_db = step_db(serial);
            control.request(Arc::new(session.clone()), None).unwrap();
            control.service(&mut make);
        }
        if k == RIDE_STOP {
            control.stop().unwrap();
        }
        fill(&mut audio, &mut buffer);
        control.service(&mut make);
        control.sessions.bridge.take_write_stamps(&mut stamps);
    }
    assert_eq!(audio.plans.engine().latency, before + after, "the plan compensates both inserts");
    let omissions = control.sessions.bridge.write_stamps_omissions();
    control.retire(audio.plans, audio.actions);
    (stamps, omissions)
}

/// The latencies the should-be-written group runs before and after the fader (the judgment's
/// section 8: 0, 1, 16, 17, 18 and 960, each independently).
const LATENCIES: [usize; 6] = [0, 1, 16, 17, 18, 960];

/// The render ordinal of the block that adopts each move of [`MOVES`], and the presentation
/// frontier at the Stop (the output ordinal after the last frame given to the device), at a
/// `device` rate under 48 kHz with 128-frame callbacks. At equal rates both are callback
/// boundaries (128 frames each: 2 x 128 = 256, ..., 40 x 128 = 5,120). At 44.1 kHz the converter
/// pulls the mix in its own blocks: these are measured once at latency 0 (the latency never moves
/// them: the test asserts it at every other latency).
fn ride_geometry(device: u32) -> ([i64; 4], i64) {
    if device == 48_000 { ([256, 1_408, 2_560, 3_712], 5_120) } else { ([279, 1_533, 2_787, 4_041], 5_556) }
}

/// The ride the musician heard, worked out from the geometry alone: each move's Applied at its
/// material read (`r - before`) carrying its step and the glide from the step before (-6 dB), the
/// glide's landing 959 samples later when its output (`+ after`) was presented, a Start at the
/// floor when the insert ahead of the fader puts the first reads before it, and the Stop's End at
/// the last presented read. Kind, step, position (lead-in reads, which are never written, left
/// out).
fn heard_ride(device: u32, before: usize, after: usize) -> Vec<(StampKind, u64, i64)> {
    let (moves, frontier) = ride_geometry(device);
    let (before, after) = (before as i64, after as i64);
    let mut v = Vec::new();
    // A move whose material read lies before the play's first sample (the insert ahead of the
    // fader is longer than the play so far) is a lead-in read, never written: the floor's Start
    // carries the step in force at the first sample instead.
    let lead = moves.iter().filter(|r| **r < before).count() as u64;
    if before > 0 {
        v.push((StampKind::Start, 1 + lead, 96_000));
    }
    for (i, r) in moves.iter().enumerate() {
        let serial = i as u64 + 2;
        if *r >= before {
            v.push((StampKind::Applied, serial, 96_000 + r - before));
        }
        if r + 959 >= before && r + 959 + after < frontier {
            v.push((StampKind::GlideEnd, serial, 96_000 + r + 959 - before));
        }
    }
    v.push((StampKind::End, 5, 96_000 + frontier - 1 - after - before));
    v
}

/// The should-be-written group at a `device` rate: every latency before the fader against every
/// latency after it. Every move the musician made and heard reaches the lane exactly once, at its
/// heard position, with its own step (each step a distinct fader value) and its glide; nothing is
/// omitted or announced; only reads whose output was never presented arrive unheard.
fn every_heard_move_is_written(device: u32) {
    for before in LATENCIES {
        for after in LATENCIES {
            let (v, omissions) = ride(device, before, after);
            let heard: Vec<(StampKind, u64, i64)> =
                v.iter().filter(|x| !x.unheard && !x.lead_in && x.kind != StampKind::Stopped).map(|x| (x.kind, x.serial, x.at)).collect();
            assert_eq!(heard, heard_ride(device, before, after), "{device} Hz, {before} before, {after} after: {v:?}");
            for x in v.iter().filter(|x| x.kind == StampKind::Applied) {
                assert!(!x.unheard, "{device} Hz, {before}/{after}: a performed move arrived unheard: {x:?}");
                assert_eq!(x.glide_db, step_db(x.serial - 1) - step_db(x.serial), "{device} Hz, {before}/{after}: the glide's start: {x:?}");
                assert_eq!(x.output.get(), x.ordinal.get() + (before + after) as i64, "{device} Hz, {before}/{after}: q = k + A: {x:?}");
            }
            assert_eq!(omissions, transit_mix::WriteOmissions::default(), "{device} Hz, {before}/{after}: nothing omitted");
            assert_eq!(v.iter().filter(|x| x.kind == StampKind::Stopped).count(), 1);
            assert_eq!(v.last().map(|x| x.kind), Some(StampKind::Stopped), "{device} Hz, {before}/{after}: Stopped last");
        }
    }
}

/// Equal rates (48 kHz on 48 kHz).
/// Negative controls (each its own build): the strip's reports classified at the application
/// ordinal (`q = r`: an unheard glide landing written); at the source ordinal (`q = k`); a move
/// dropped at one latency (the settle check taking a delay of 17 after the fader as a change).
#[test]
fn every_heard_move_is_written_at_its_heard_position_at_equal_rates() {
    every_heard_move_is_written(48_000);
}

/// A converted rate (48 kHz on 44.1 kHz). Negative controls: as at equal rates.
#[test]
fn every_heard_move_is_written_at_its_heard_position_at_a_converted_rate() {
    every_heard_move_is_written(44_100);
}
