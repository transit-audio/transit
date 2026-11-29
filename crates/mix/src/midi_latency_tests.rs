//! MIDI effect latency through the plan compiler (ADR 0057, decision 7, slice P4): Low Latency
//! counts a chain's latency on the track's path and never bypasses a MIDI effect; a bypassed or
//! removed stage reports nothing. The test-only latent effect reports its `latency` parameter.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::plan_tests::*;
use super::*;
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use transit_model::{Insert, MidiEffectSlot};

/// An instrument track, record-armed (a live path for Low Latency), with the Macro Oscillator and
/// `chain` (latent effects of the given latency, bypassed or not).
fn instrument(chain: &[(f32, bool)]) -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.instrument = Some(Insert::new("macro_oscillator"));
    tr.mixer.record_arm = true;
    for &(latency, bypass) in chain {
        let mut fx = MidiEffectSlot::new("midi_test_latent");
        fx.params.insert("latency".into(), latency);
        fx.bypass = bypass;
        tr.midi_effects.push(fx);
    }
    (s, t)
}

/// The strip of `t` in the engine's active plan.
fn strip(rig: &Rig, t: TrackId) -> &Strip {
    let p = rig.eng.plan.as_deref().unwrap();
    &p.tables.strips[p.tables.strip_of(t).unwrap()]
}

#[test]
fn low_latency_counts_the_chains_latency_and_never_bypasses_a_midi_effect() {
    // A 10 ms limit at 48 kHz is 480 frames; the insert reports 100.
    let session = |chain: &[(f32, bool)]| {
        let (mut s, t) = instrument(chain);
        let ins = Insert::new("clap:test.latent");
        let uid = ins.uid.get();
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        (s, t, uid)
    };
    let run = |s: &Session| {
        let mut rig = Rig::new();
        rig.log.latency.store(100, Ordering::Relaxed);
        rig.comp.set_low_latency(Some(10.0));
        assert_eq!(rig.publish(s), Adoption::Adopted);
        rig.render(2);
        rig
    };
    // The insert alone fits the limit: nothing is bypassed.
    let (plain, _, _) = session(&[]);
    assert_eq!(run(&plain).comp.low_latency_bypasses(), BTreeSet::new(), "100 frames fit 480");
    // With a chain asking for 480 the path is 580: the insert is bypassed, the effect is not.
    let (s, t, uid) = session(&[(480.0, false)]);
    let rig = run(&s);
    assert_eq!(rig.comp.low_latency_bypasses(), BTreeSet::from([uid]), "the chain's 480 counts on the path");
    let fx = s.track(t).unwrap().midi_effects[0].uid.get();
    assert_eq!(&*strip(&rig, t).midi_provision, &[(fx, 480)], "the effect stays active and provisioned");
    assert_eq!(strip(&rig, t).latency, 480, "the track keeps the effect's latency, without the bypassed insert's");
    assert_eq!(rig.eng.latency, 480);
}

#[test]
fn a_bypassed_or_removed_stage_reports_nothing() {
    let latency = |s: &Session, t: TrackId, rig: &mut Rig| {
        assert_eq!(rig.publish(s), Adoption::Adopted);
        rig.render(2);
        (strip(rig, t).latency, rig.eng.latency, strip(rig, t).midi_provision.len())
    };
    // Bypassed from the start: nothing is provisioned or compensated.
    let (s, t) = instrument(&[(480.0, true)]);
    assert_eq!(latency(&s, t, &mut Rig::new()), (0, 0, 0), "a bypassed stage reports nothing");
    // Active, then bypassed, un-bypassed and removed, each an edit adopted by a plan.
    let (mut s, t) = instrument(&[(480.0, false), (96.0, false)]);
    let mut rig = Rig::new();
    assert_eq!(latency(&s, t, &mut rig), (576, 576, 2), "both stages count");
    s.track_mut(t).unwrap().midi_effects[0].bypass = true;
    assert_eq!(latency(&s, t, &mut rig), (96, 96, 1), "the bypassed stage counts no more");
    s.track_mut(t).unwrap().midi_effects[0].bypass = false;
    assert_eq!(latency(&s, t, &mut rig), (576, 576, 2));
    s.track_mut(t).unwrap().midi_effects.remove(1);
    assert_eq!(latency(&s, t, &mut rig), (480, 480, 1), "the removed stage counts no more");
    s.track_mut(t).unwrap().midi_effects.clear();
    assert_eq!(latency(&s, t, &mut rig), (0, 0, 0));
}
