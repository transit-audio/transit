//! ADR 0068 installment M1 in the mix: each taken output reaches its own receiving track at its level
//! and nowhere else; an output no track takes gets no buffer and is never asked for; the receiving
//! track is aligned with the source's main output at Main behind a latent instrument (decision 2.5);
//! the plan admits the output's storage at the limit and refuses it one byte short (2.2); the source
//! muted three ways, at a silent fader or routed nowhere leaves the receiving track's samples as they
//! were (5.1), live at every block size and in an offline render; every row of 5.2's truth table, and
//! the rows where routing matters by exact samples; the bus a source and its receivers share under
//! the source's solo; nothing allocates while it plays.
//!
//! The fake instrument declares a main output and three extra outputs (mono, stereo, stereo); each
//! carries a distinct level times a per-sample shape (`1 + n % 5` from the first sample after its
//! latency), so a lost, doubled, shifted or misrouted output changes the samples.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing, clippy::needless_range_loop)]

use super::*;
use crate::fader_tests::lane;
use crate::tests::PlanRig;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use transit_model::{AudioFrom, AutomationMode, Insert, OutputKey, SourceSlot};

pub(crate) const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";
const MAIN: f32 = 0.125;
/// Outputs at index 1, 2 and 3 (output 2, 3 and 4 to a person).
pub(crate) const LEVELS: [f32; 3] = [0.25, 0.375, 0.5];
const WIDTHS: [u16; 3] = [1, 2, 2];
const NAMES: [&str; 3] = ["Snare", "Hat", "Tom"];
const BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];

/// What the fake saw: the taps it was asked for (bit `index`) and its processing calls.
#[derive(Clone, Default)]
pub(crate) struct Seen {
    taps: Arc<AtomicU32>,
    calls: Arc<AtomicUsize>,
}

pub(crate) struct MultiOut {
    info: &'static transit_dsp::PluginInfo,
    latency: usize,
    /// Only one sample at this frame (plus the latency) instead of the shape.
    impulse: Option<u64>,
    frame: u64,
    seen: Seen,
}

impl MultiOut {
    pub(crate) fn new(latency: usize, impulse: Option<u64>, seen: Seen) -> Self {
        MultiOut { info: transit_dsp::create("gain").unwrap().info(), latency, impulse, frame: 0, seen }
    }

    fn at(&self, level: f32, n: u64) -> f32 {
        let lat = self.latency as u64;
        match self.impulse {
            Some(at) if n == at + lat => level,
            Some(_) => 0.0,
            None if n < lat => 0.0,
            None => level * (1 + (n - lat) % 5) as f32,
        }
    }
}

impl Plugin for MultiOut {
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
        (0..3)
            .map(|k| transit_dsp::OutputDesc { index: k as u32 + 1, id: Some(100 + k as u32 + 1), name: NAMES[k].into(), channels: WIDTHS[k] })
            .collect()
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.process_outputs(io, &mut [], frames);
    }
    fn process_outputs(&mut self, io: &mut [Vec<f32>], taps: &mut [transit_dsp::OutputTap], frames: usize) {
        self.seen.calls.fetch_add(1, Ordering::Relaxed);
        for i in 0..frames {
            let n = self.frame + i as u64;
            let main = self.at(MAIN, n);
            for c in io.iter_mut() {
                c[i] = main;
            }
            for tap in taps.iter_mut() {
                let level = (tap.index as usize).checked_sub(1).and_then(|k| LEVELS.get(k)).copied();
                let v = level.map_or(0.0, |l| self.at(l, n));
                for c in tap.buf.iter_mut() {
                    c[i] = v;
                }
            }
        }
        for tap in taps.iter() {
            self.seen.taps.fetch_or(1 << tap.index, Ordering::Relaxed);
        }
        self.frame += frames as u64;
    }
}

/// The source S (its main output into a bus nothing reads, so Main hears only what a test routes
/// there), and a receiving aux for each output, each routed nowhere and panned so its first channel
/// reaches Main's left at unity when a test routes it there.
pub(crate) fn scene() -> (Session, TrackId, [TrackId; 3]) {
    let mut s = Session::default();
    let unread = s.add_bus("Unread", ChannelFormat::Stereo);
    let src = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
    {
        let t = s.track_mut(src).unwrap();
        t.instrument = Some(Insert::new(PLUGIN));
        t.mixer.output = Route::Bus(unread);
    }
    let mut rs = [TrackId(0); 3];
    for k in 0..3 {
        let fmt = if WIDTHS[k] == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
        let r = s.add_track(TrackKind::Aux, fmt, Some(&format!("Drums {}", NAMES[k])));
        let t = s.track_mut(r).unwrap();
        t.mixer.input = Route::None;
        t.mixer.output = Route::None;
        t.mixer.pan = if WIDTHS[k] == 1 { vec![-1.0] } else { vec![-1.0, 1.0] };
        t.audio_from = Some(AudioFrom {
            track: src,
            slot: SourceSlot::Instrument,
            plugin: PLUGIN.into(),
            plugin_name: String::new(),
            output: OutputKey { index: k as u32 + 1, id: Some(100 + k as u32 + 1), name: NAMES[k].into(), channels: WIDTHS[k] },
            parked: false,
        });
        rs[k] = r;
    }
    (s, src, rs)
}

/// `n` samples of Main's left channel, played live in blocks of `block` with the fake as S's
/// instrument.
pub(crate) fn play(s: &Session, src: TrackId, block: usize, n: usize, seen: &Seen) -> Vec<f32> {
    let mut rig = PlanRig::new(block).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, seen.clone()));
    rig.publish(s);
    let mut out = Vec::with_capacity(n + block);
    let mut pos = 0i64;
    while out.len() < n {
        out.extend_from_slice(&rig.render(pos)[0]);
        pos += block as i64;
    }
    out.truncate(n);
    out
}

/// The same `n` samples rendered offline (a bounce), in blocks of `block`.
fn bounce(s: &Session, block: usize, n: usize) -> Vec<f32> {
    let mut make = |spec: &InstanceSpec, _: SlotGen| {
        (spec.slot == INSTRUMENT_SLOT).then(|| NewInstance { plugin: Box::new(MultiOut::new(0, None, Seen::default())), refused_state: false })
    };
    let mut r = RangeRender::with_factory(s, transit_time::Range::new(0, n as i64), block, &mut make).unwrap();
    let mut out = Vec::new();
    while let Some((chunk, k)) = r.next_block() {
        out.extend_from_slice(&chunk[0][..k]);
    }
    out
}

/// The shape output `k` (0-based) plays, `n` samples.
pub(crate) fn expected(k: usize, n: usize) -> Vec<f32> {
    (0..n as u64).map(|i| LEVELS[k] * (1 + i % 5) as f32).collect()
}

fn routed(mut s: Session, r: TrackId) -> Session {
    s.track_mut(r).unwrap().mixer.output = Route::Main;
    s
}

#[test]
fn each_output_reaches_its_own_track_at_its_level_and_nowhere_else() {
    let (s, src, rs) = scene();
    let seen = Seen::default();
    assert!(play(&s, src, 64, 640, &seen).iter().all(|x| *x == 0.0), "nothing routed to Main: silence");
    for k in 0..3 {
        assert_eq!(play(&routed(s.clone(), rs[k]), src, 64, 640, &seen), expected(k, 640), "output {} on its own track", k + 2);
    }
}

/// Decision 2.2: an output no track takes has no buffer and is never asked for; a parked route
/// takes none either.
#[test]
fn an_output_no_track_takes_is_never_asked_for() {
    let (mut s, src, rs) = scene();
    s.track_mut(rs[0]).unwrap().audio_from = None;
    s.track_mut(rs[2]).unwrap().audio_from.as_mut().unwrap().parked = true;
    let seen = Seen::default();
    play(&s, src, 64, 256, &seen);
    assert_eq!(seen.taps.load(Ordering::Relaxed), 1 << 2, "only output index 2 is taken");
    for r in rs {
        s.track_mut(r).unwrap().audio_from = None;
    }
    let seen = Seen::default();
    play(&s, src, 64, 256, &seen);
    assert_eq!(seen.taps.load(Ordering::Relaxed), 0, "no route: the instrument is never given a tap");
    assert!(seen.calls.load(Ordering::Relaxed) > 0);
}

/// Decision 2.5: the receiving track arrives at the source's instrument-slot latency, so behind a
/// latent instrument and a latent insert on the source its impulse lands on the same Main sample as
/// the source's main output.
#[test]
fn the_receiving_track_is_aligned_with_the_main_output_behind_a_latent_instrument() {
    let (mut s, src, rs) = scene();
    {
        let t = s.track_mut(src).unwrap();
        t.mixer.output = Route::Main;
        t.mixer.pan = vec![-1.0, 1.0];
        let mut comp = Insert::new("compressor");
        comp.params.insert("lookahead".into(), 5.0);
        comp.params.insert("ratio".into(), 1.0);
        t.mixer.inserts[0] = Some(comp);
    }
    s.track_mut(rs[1]).unwrap().mixer.output = Route::Main;
    for block in BLOCKS {
        let mut rig = PlanRig::new(block).fake(src, INSTRUMENT_SLOT, MultiOut::new(64, Some(3000), Seen::default()));
        rig.publish(&s);
        let mut left = Vec::new();
        let mut pos = 0i64;
        while left.len() < 8192 {
            left.extend_from_slice(&rig.render(pos)[0]);
            pos += block as i64;
        }
        let hits: Vec<usize> = left.iter().enumerate().filter(|(_, v)| v.abs() > 1e-4).map(|(i, _)| i).collect();
        assert_eq!(hits.len(), 1, "block {block}: one aligned impulse, not two: {hits:?}");
        assert!((left[hits[0]] - (MAIN + LEVELS[1])).abs() < 1e-3, "block {block}: both at once: {}", left[hits[0]]);
    }
}

/// Decision 5.1: the source muted by its button, its Mute lane and its VCA's mute, its fader at
/// silence and its main output routed nowhere each leave the receiving track's samples exactly as
/// with the source playing; so does the receiving track soloed (the source soloed out); live at
/// every block size, and in an offline render.
#[test]
fn the_source_muted_silent_or_unrouted_leaves_the_receiver_exactly_as_it_was() {
    let (s, src, rs) = scene();
    let s = routed(s, rs[1]);
    let n = 3000;
    let reference = expected(1, n);
    let mut variants: Vec<(&str, Session)> = Vec::new();
    let with = |f: &dyn Fn(&mut Session)| {
        let mut x = s.clone();
        f(&mut x);
        x
    };
    variants.push(("unmuted", s.clone()));
    variants.push(("mute button", with(&|x| x.track_mut(src).unwrap().mixer.mute = true)));
    variants.push((
        "Mute lane",
        with(&|x| {
            let t = x.track_mut(src).unwrap();
            t.mixer.automation_mode = AutomationMode::Read;
            t.automation.push(lane(AutoParam::Mute, &[(0, 1.0)]));
        }),
    ));
    variants.push((
        "VCA mute",
        with(&|x| {
            let vca = x.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
            x.track_mut(vca).unwrap().mixer.mute = true;
            x.track_mut(src).unwrap().mixer.vca = Some(vca.0);
        }),
    ));
    variants.push(("fader at silence", with(&|x| x.track_mut(src).unwrap().mixer.volume_db = -144.0)));
    variants.push(("routed nowhere", with(&|x| x.track_mut(src).unwrap().mixer.output = Route::None)));
    variants.push(("receiver soloed", with(&|x| x.track_mut(rs[1]).unwrap().mixer.solo = true)));
    for (what, v) in &variants {
        for block in BLOCKS {
            assert_eq!(play(v, src, block, n, &Seen::default()), reference, "{what}, live, block {block}");
        }
        assert_eq!(bounce(v, 512, n), reference, "{what}, offline");
    }
}

/// Bounce equals playback for a receiving track, at every block size.
#[test]
fn a_bounce_of_a_receiving_track_equals_its_playback() {
    let (s, src, rs) = scene();
    let s = routed(s, rs[2]);
    let live = play(&s, src, 512, 4096, &Seen::default());
    for block in BLOCKS {
        assert_eq!(bounce(&s, block, 4096), live, "block {block}");
    }
}

/// Every row of decision 5.2's truth table: each strip's gate (its meter, read after the fader:
/// heard is a non-zero peak) and whether the source's instrument processed.
#[test]
fn every_row_of_the_solo_truth_table() {
    struct Row {
        what: &'static str,
        solo: &'static [usize],
        mute: &'static [usize],
        safe: &'static [usize],
        /// S main, R1, R2.
        heard: [bool; 3],
    }
    // Track positions: 0 = S, 1 = R1, 2 = R2, 3 = X.
    let rows = [
        Row { what: "nothing", solo: &[], mute: &[], safe: &[], heard: [true, true, true] },
        Row { what: "S", solo: &[0], mute: &[], safe: &[], heard: [true, true, true] },
        Row { what: "R1", solo: &[1], mute: &[], safe: &[], heard: [false, true, false] },
        Row { what: "S and R1", solo: &[0, 1], mute: &[], safe: &[], heard: [true, true, true] },
        Row { what: "X only", solo: &[3], mute: &[], safe: &[], heard: [false, false, false] },
        Row { what: "group S R1 R2", solo: &[0, 1, 2], mute: &[], safe: &[], heard: [true, true, true] },
        Row { what: "group R1 X", solo: &[1, 3], mute: &[], safe: &[], heard: [false, true, false] },
        Row { what: "S, S muted", solo: &[0], mute: &[0], safe: &[], heard: [false, true, true] },
        Row { what: "S, R2 muted", solo: &[0], mute: &[2], safe: &[], heard: [true, true, false] },
        Row { what: "R1, S solo-safe", solo: &[1], mute: &[], safe: &[0], heard: [true, true, false] },
        Row { what: "X, S solo-safe", solo: &[3], mute: &[], safe: &[0], heard: [true, false, false] },
        Row { what: "X, R1 solo-safe", solo: &[3], mute: &[], safe: &[1], heard: [false, true, false] },
        Row { what: "S, R1 solo-safe", solo: &[0], mute: &[], safe: &[1], heard: [true, true, true] },
    ];
    let (mut base, src, rs) = scene();
    let x = base.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("X"));
    let ids = [src, rs[0], rs[1], x];
    for row in rows {
        let mut s = base.clone();
        for &i in row.solo {
            s.track_mut(ids[i]).unwrap().mixer.solo = true;
        }
        for &i in row.mute {
            s.track_mut(ids[i]).unwrap().mixer.mute = true;
        }
        for &i in row.safe {
            s.track_mut(ids[i]).unwrap().mixer.solo_safe = true;
        }
        let seen = Seen::default();
        let mut rig = PlanRig::new(256).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, seen.clone()));
        rig.publish(&s);
        // Past the hand gate's ramp (ADR 0058 decision 6): the gate is at its target.
        for b in 0..40 {
            rig.render(b * 256);
        }
        let peak = |id: TrackId| rig.eng.meters().find(|(t, _)| *t == id).map_or(0.0, |(_, m)| m.peak[0]);
        let heard = [peak(src) > 0.0, peak(rs[0]) > 0.0, peak(rs[1]) > 0.0];
        assert_eq!(heard, row.heard, "row {}", row.what);
        // A count of render calls, one per block (not a time).
        assert_eq!(seen.calls.load(Ordering::Relaxed), 40, "row {}: the source's instrument processed every block", row.what);
        assert_eq!(seen.taps.load(Ordering::Relaxed), 0b1110, "row {}: every taken output was written", row.what);
    }
}

/// The rows of decision 5.2's truth table where routing matters, by exact samples at Main (the
/// meters above can pass with an output delivered to the wrong place): S's main output, R1 (Snare)
/// and R2 (Hat) each routed to Main's left at unity, so Main's left is exactly the sum of the heard
/// strips' levels times the shape, once the hand gates have reached their targets.
#[test]
fn the_truth_table_rows_where_routing_matters_by_exact_samples() {
    let (mut base, src, rs) = scene();
    {
        let t = base.track_mut(src).unwrap();
        t.mixer.output = Route::Main;
        t.mixer.pan = vec![-1.0, 1.0];
    }
    base.track_mut(rs[0]).unwrap().mixer.output = Route::Main;
    base.track_mut(rs[1]).unwrap().mixer.output = Route::Main;
    // (what, soloed, muted, solo-safe, Main's left level per shape step); positions 0 = S, 1 = R1, 2 = R2.
    let rows: [(&str, &[usize], &[usize], &[usize], f32); 5] = [
        ("S soloed", &[0], &[], &[], MAIN + LEVELS[0] + LEVELS[1]),
        ("R1 soloed", &[1], &[], &[], LEVELS[0]),
        ("S soloed and muted", &[0], &[0], &[], LEVELS[0] + LEVELS[1]),
        ("S muted, nothing soloed", &[], &[0], &[], LEVELS[0] + LEVELS[1]),
        ("R1 soloed, S solo-safe", &[1], &[], &[0], MAIN + LEVELS[0]),
    ];
    let ids = [src, rs[0], rs[1]];
    for (what, solo, mute, safe, level) in rows {
        let mut s = base.clone();
        for &i in solo {
            s.track_mut(ids[i]).unwrap().mixer.solo = true;
        }
        for &i in mute {
            s.track_mut(ids[i]).unwrap().mixer.mute = true;
        }
        for &i in safe {
            s.track_mut(ids[i]).unwrap().mixer.solo_safe = true;
        }
        let mut rig = PlanRig::new(256).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default()));
        rig.publish(&s);
        // Past the hand gate's ramp (ADR 0058 decision 6), then four blocks from sample 10240 (a
        // multiple of the shape's period 5).
        for b in 0..40 {
            rig.render(b * 256);
        }
        let got: Vec<f32> = (40..44).flat_map(|b| rig.render(b * 256).swap_remove(0)).collect();
        let want: Vec<f32> = (0..got.len() as u64).map(|i| level * (1 + i % 5) as f32).collect();
        assert_eq!(got, want, "row {what}");
    }
}

/// A source and its receiving tracks writing one bus read by an aux, the source soloed: the aux
/// receives solo from the soloed source (the existing one-hop rule) and carries the receivers'
/// signal.
#[test]
fn a_bus_the_source_and_its_receivers_share_carries_the_receivers_under_the_source_solo() {
    let (mut s, src, rs) = scene();
    let drum_bus = s.add_bus("Drum Bus", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drum Bus"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(drum_bus);
    s.track_mut(aux).unwrap().mixer.output = Route::Main;
    s.track_mut(src).unwrap().mixer.output = Route::Bus(drum_bus);
    s.track_mut(rs[1]).unwrap().mixer.output = Route::Bus(drum_bus);
    s.track_mut(src).unwrap().mixer.solo = true;
    let want: Vec<f32> = (0..2048u64).map(|i| (MAIN + LEVELS[1]) * (1 + i % 5) as f32).collect();
    assert_eq!(play(&s, src, 256, 2048, &Seen::default()), want);
}

/// NEEDS #658 (implied solo follows the whole downstream path): a receiving track writing a bus of
/// its own, the source soloed: the aux reading that bus carries the receiver's signal.
#[test]
fn a_bus_only_a_receiver_writes_carries_it_under_the_source_solo() {
    let (mut s, src, rs) = scene();
    let own = s.add_bus("Snare Bus", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Snare Bus"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(own);
    s.track_mut(aux).unwrap().mixer.output = Route::Main;
    s.track_mut(rs[1]).unwrap().mixer.output = Route::Bus(own);
    s.track_mut(src).unwrap().mixer.solo = true;
    assert_eq!(play(&s, src, 256, 2048, &Seen::default()), expected(1, 2048));
}

/// The effective input (decision 1.7) live: an aux that read bus B and was made a receiver of S,
/// built with its stale `mixer.input = Bus(B)` still set (the unrepaired hand-edit state the load
/// repairs), plays S's output and nothing of B, which carries X's own signal; and with X soloed it
/// stays soloed out (silent: neither S's output nor X's signal through B).
#[test]
fn a_receiver_does_not_answer_to_the_bus_it_no_longer_reads() {
    let (mut s, src, rs) = scene();
    let b = s.add_bus("B", ChannelFormat::Stereo);
    let x = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("X"));
    {
        let t = s.track_mut(x).unwrap();
        t.instrument = Some(Insert::new(PLUGIN));
        t.mixer.output = Route::Bus(b);
    }
    {
        let r = s.track_mut(rs[1]).unwrap();
        r.mixer.input = Route::Bus(b);
        r.mixer.output = Route::Main;
    }
    // 40 blocks of 256: past the hand gate's ramp (ADR 0058 decision 6) from block 8 on.
    let run = |s: &Session| {
        let mut rig = PlanRig::new(256).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default())).fake(
            x,
            INSTRUMENT_SLOT,
            MultiOut::new(0, None, Seen::default()),
        );
        rig.publish(s);
        (0..40).flat_map(|b| rig.render(b * 256).swap_remove(0)).collect::<Vec<f32>>()
    };
    assert_eq!(run(&s), expected(1, 40 * 256), "R plays S's Hat, not bus B (X's main output at {MAIN} would add to it)");
    s.track_mut(x).unwrap().mixer.solo = true;
    let soloed = run(&s);
    assert!(soloed[8 * 256..].iter().all(|v| *v == 0.0), "R is soloed out: silent, neither S's output nor X's through B");
}

/// Real-time rule: playing a source with taken outputs allocates nothing.
#[test]
fn playing_taken_outputs_allocates_nothing() {
    let (s, src, rs) = scene();
    let s = routed(s, rs[0]);
    let mut rig = PlanRig::new(256).fake(src, INSTRUMENT_SLOT, MultiOut::new(0, None, Seen::default()));
    rig.publish(&s);
    rig.render(0);
    let mut out = vec![vec![0.0f32; 256]; 2];
    let ((), stats) = transit_rt::testing::measure(|| {
        for b in 1..20 {
            rig.eng.render_active(b * 256, 256, &mut out);
        }
    });
    assert_eq!(stats.allocs, 0);
}
