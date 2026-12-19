//! ADR 0068 installment M1 with ADR 0015's sidechain keys: a receiving track (an aux taking an
//! instrument output, here a drum instrument's Kick) keys the built-in Compressor on an FX channel
//! (an aux reading a bus the Bass writes). The key is delay-compensated whichever side is latent
//! (ADR 0015 section 4: the Kick's arrival is its source's instrument-slot latency, decision 2.5),
//! and mute and solo on either side act per decisions 5.1 and 5.2: the source mutes alone and its
//! instrument keeps playing the Kick; the source's solo includes the Kick; the Kick soloed alone
//! silences the FX channel like any other track; a post-fader key follows its own strip's gate
//! (mute, soloed out) as every post-fader key does, and a pre-fader key does not.
//!
//! The fake instrument plays either the Kick on its extra output 1 (its main output silent) or a
//! steady Bass on its main output, each behind its reported latency.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::tests::PlanRig;
use transit_model::{AudioFrom, Insert, KeyFrom, KeySource, OutputKey, SourceSlot, Tap};

const PLUGIN: &str = "clap:org.soundcraft.test.kick-out";
const BLOCK: usize = 256;
const LEN: usize = 24_000;
/// Where each kick burst starts (after the hand gate's ramp from the first block), and its length.
const KICKS: [usize; 3] = [6_000, 13_000, 20_000];
const BURST: usize = 600;
const KICK: f32 = 0.9;
const BASS: f32 = 0.05;

/// The Kick (extra output 1, mono) or the Bass (main output), `latency` samples late.
struct Pads {
    info: &'static transit_dsp::PluginInfo,
    kick: bool,
    latency: usize,
    frame: usize,
}

impl Pads {
    fn new(kick: bool, latency: usize) -> Self {
        Pads { info: transit_dsp::create("gain").unwrap().info(), kick, latency, frame: 0 }
    }

    fn kick_at(&self, n: usize) -> f32 {
        let Some(n) = n.checked_sub(self.latency) else { return 0.0 };
        if KICKS.iter().any(|k| (*k..k + BURST).contains(&n)) { KICK } else { 0.0 }
    }
}

impl Plugin for Pads {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.info
    }
    fn prepare(&mut self, _: f32, _: usize, _: usize) {}
    fn reset(&mut self) {
        self.frame = 0;
    }
    fn set_param(&mut self, _: &str, _: f32) -> bool {
        false
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn latency(&self) -> usize {
        self.latency
    }
    fn outputs(&self) -> Vec<transit_dsp::OutputDesc> {
        if self.kick { vec![transit_dsp::OutputDesc { index: 1, id: Some(2), name: "Kick".into(), channels: 1 }] } else { Vec::new() }
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.process_outputs(io, &mut [], frames);
    }
    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        for i in 0..frames {
            let n = self.frame + i;
            let main = if self.kick || n < self.latency { 0.0 } else { BASS };
            for c in io.iter_mut() {
                c[i] = main;
            }
            let kick = self.kick_at(n);
            for tap in taps.iter_mut() {
                let v = if tap.index == 1 { kick } else { 0.0 };
                for c in tap.buf.iter_mut() {
                    c[i] = v;
                }
            }
        }
        self.frame += frames;
    }
}

/// A compressor that only a loud signal moves: threshold -20 dB, ratio 20, fast attack (the
/// sidechain tests' ducker).
fn ducker(key: Option<KeySource>) -> Insert {
    let mut c = Insert::new("compressor");
    for p in transit_dsp::plugin_info("compressor").unwrap().params {
        c.params.insert(p.id.to_string(), p.default);
    }
    for (k, v) in [("threshold", -20.0), ("ratio", 20.0), ("attack", 0.5), ("release", 10.0), ("knee", 0.0)] {
        c.params.insert(k.into(), v);
    }
    c.key = key;
    c
}

/// The demo's tracks: Drums (the source, its main output routed nowhere), Drums Kick (the
/// receiving aux, routed nowhere: only its key is heard), Bass (an instrument into bus FX) and Bass
/// Comp (the FX channel reading FX, to Main, with the Compressor keyed by Drums Kick at `tap`).
struct Demo {
    s: Session,
    drums: TrackId,
    kick: TrackId,
    bass: TrackId,
}

fn demo(tap: Tap) -> Demo {
    let mut s = Session::default();
    s.edit.click = false;
    s.edit.delay_compensation = true;
    let fx = s.add_bus("FX", ChannelFormat::Stereo);
    let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
    {
        let t = s.track_mut(drums).unwrap();
        t.instrument = Some(Insert::new(PLUGIN));
        t.mixer.output = Route::None;
    }
    let kick = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Drums Kick"));
    {
        let t = s.track_mut(kick).unwrap();
        t.mixer.input = Route::None;
        t.mixer.output = Route::None;
        t.audio_from = Some(AudioFrom {
            track: drums,
            slot: SourceSlot::Instrument,
            plugin: PLUGIN.into(),
            plugin_name: String::new(),
            output: OutputKey { index: 1, id: Some(2), name: "Kick".into(), channels: 1 },
            parked: false,
        });
    }
    let bass = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Bass"));
    {
        let t = s.track_mut(bass).unwrap();
        t.instrument = Some(Insert::new(PLUGIN));
        t.mixer.output = Route::Bus(fx);
        t.mixer.pan = vec![-1.0, 1.0];
    }
    let comp = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Bass Comp"));
    {
        let t = s.track_mut(comp).unwrap();
        t.mixer.input = Route::Bus(fx);
        t.mixer.output = Route::Main;
        t.mixer.pan = vec![-1.0, 1.0];
        t.mixer.inserts[0] = Some(ducker(Some(KeySource { from: KeyFrom::Track(kick), tap })));
    }
    Demo { s, drums, kick, bass }
}

/// Main's left channel over `LEN` samples, and the latency the engine settled on, with the Kick's
/// instrument `kick` samples late and the Bass's `bass`.
fn render(d: &Demo, kick: usize, bass: usize) -> (Vec<f32>, usize) {
    let mut rig = PlanRig::new(BLOCK).fake(d.drums, INSTRUMENT_SLOT, Pads::new(true, kick)).fake(d.bass, INSTRUMENT_SLOT, Pads::new(false, bass));
    rig.publish(&d.s);
    let mut all = Vec::with_capacity(LEN + BLOCK);
    let mut pos = 0i64;
    while all.len() < LEN {
        all.extend_from_slice(&rig.render(pos)[0]);
        pos += BLOCK as i64;
    }
    assert_eq!(rig.eng.status().capacity_exceeded, 0, "the plan's delay lines hold every key's delay");
    (all, rig.eng.latency)
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

/// The Bass is at full level before each kick and ducked well down inside the burst; with `ducks`
/// false it plays through unchanged.
#[track_caller]
fn assert_ducked(out: &[f32], ducks: bool, what: &str) {
    for k in KICKS {
        let before = peak(&out[k - 800..k - 100]);
        assert!(before > BASS * 0.9 && before < BASS * 1.01, "{what}: the Bass before the kick at {k}: {before}");
        let inside = peak(&out[k + 150..k + BURST]);
        if ducks {
            assert!(inside < BASS * 0.25, "{what}: the Bass ducked inside the kick at {k}: {inside}");
        } else {
            assert!(inside > BASS * 0.9, "{what}: the Bass untouched at {k}: {inside}");
        }
    }
}

/// The first kick's duck onset relative to the device latency: the first sample after the latency
/// (plus a margin) where the Bass fell below half.
fn onset(out: &[f32], latency: usize) -> usize {
    let from = latency + 1_000;
    let at = out[from..].iter().position(|v| v.abs() < BASS * 0.5).expect("the Bass ducks") + from;
    at - latency
}

/// The duck lands on the Kick's own sample whichever side is latent: a late Kick (its instrument's
/// latency, which is its receiving track's arrival) delays the FX channel to meet it, an early one is
/// delayed to meet the Bass.
#[test]
fn a_taken_output_keys_a_compressor_on_an_fx_channel_aligned() {
    let d = demo(Tap::Post);
    let (base, latency) = render(&d, 0, 0);
    assert_eq!(latency, 0);
    assert_ducked(&base, true, "no latency");
    let want = onset(&base, 0);
    assert!((KICKS[0]..KICKS[0] + 200).contains(&want), "the reference ducks right at the kick: {want}");
    for (kick, bass, device) in [(128, 0, 128), (0, 128, 128), (64, 128, 128), (192, 128, 192)] {
        let (out, latency) = render(&d, kick, bass);
        assert_eq!(latency, device, "Kick {kick}, Bass {bass}: the device latency");
        assert_eq!(onset(&out, latency), want, "Kick {kick}, Bass {bass}: the duck starts on the kick's own sample");
    }
}

/// Decisions 5.1 and 5.2 on the key: each strip mutes alone (the source muted keeps its instrument
/// playing the Kick, so the FX channel still ducks); the source's solo includes its receiving track,
/// so with the Bass soloed too (which brings the FX channel it feeds) the Kick still keys it; the
/// Kick soloed with the Bass likewise; the source or the Kick soloed alone silences the FX channel.
/// A post-fader key follows its own strip's gate (the Kick muted or soloed out keys nothing), as for
/// every track key (ADR 0015, ADR 0058 decision 6); a pre-fader key keys through both.
#[test]
fn mute_and_solo_on_either_side_of_the_key() {
    let past_ramp = 2_048;
    for tap in [Tap::Post, Tap::Pre] {
        let post = tap == Tap::Post;
        let d = demo(tap);
        let (drums, kick, bass) = (d.drums, d.kick, d.bass);
        let with = |f: &dyn Fn(&mut Session)| {
            let mut x = demo(tap);
            f(&mut x.s);
            render(&x, 0, 0).0
        };
        let solo = |s: &mut Session, ts: &[TrackId]| {
            for t in ts {
                s.track_mut(*t).unwrap().mixer.solo = true;
            }
        };
        assert_ducked(&with(&|_| {}), true, "nothing muted or soloed");
        assert_ducked(&with(&|s| s.track_mut(drums).unwrap().mixer.mute = true), true, "the source muted");
        assert_ducked(&with(&|s| s.track_mut(kick).unwrap().mixer.mute = true), !post, "the Kick muted");
        assert_ducked(&with(&|s| solo(s, &[drums, bass])), true, "the source and the Bass soloed");
        let muted_source = |s: &mut Session| {
            solo(s, &[drums, bass]);
            s.track_mut(drums).unwrap().mixer.mute = true;
        };
        assert_ducked(&with(&muted_source), true, "the source soloed and muted, the Bass soloed");
        assert_ducked(&with(&|s| solo(s, &[kick, bass])), true, "the Kick and the Bass soloed");
        assert_ducked(&with(&|s| solo(s, &[bass])), !post, "the Bass soloed: the Kick soloed out");
        for (what, alone) in [("the source", drums), ("the Kick", kick)] {
            let out = with(&|s| solo(s, &[alone]));
            assert!(out[past_ramp..].iter().all(|v| *v == 0.0), "{what} soloed alone: the FX channel is soloed out");
        }
    }
}
