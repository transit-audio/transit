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
