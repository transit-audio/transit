//! The Resonator's shaper per voice (#780, ADR 0033 amendment 2026-12-07, decision 12): shaper
//! isolation with controlled inputs, events and ownership, the switch per voice and Level on the
//! sum, through the testing seam (`Observed`, the tap override). The integrated tests through the
//! output are in `resonator_voice_output_tests.rs`.

use super::tests::{instrument, peak, render, same_bits};
use super::*;
use crate::Plugin;

/// The events these tests drive, at a frame.
#[derive(Clone, Copy, Debug)]
pub(super) enum E {
    On(u8, u8),
    /// Key and note-off velocity.
    Off(u8, u8),
    Cc(u8, u8),
    Poly(u8, u8),
    Param(&'static str, f32),
    /// A note-on and a note-off carrying a note id (key, velocity, id).
    OnId(u8, u8, i32),
    OffId(u8, u8, i32),
}

/// Renders `blocks` host blocks of 24 frames at 48 kHz (one part block each), delivering each
/// event in the host block holding its frame; returns what was observed after each block and the
/// two outputs.
pub(super) fn run(r: &mut ResonatorInstrument, blocks: usize, script: &[(usize, E)]) -> (Vec<Observed>, [Vec<f32>; 2]) {
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    let mut seen = Vec::with_capacity(blocks);
    let mut out = [Vec::new(), Vec::new()];
    for b in 0..blocks {
        for (at, e) in script.iter().filter(|(at, _)| at / BLOCK == b) {
            let off = at % BLOCK;
            match *e {
                E::On(k, v) => r.note_on(off, k, v),
                E::Off(k, v) => {
                    r.event(off as u32, &builtin::note_event(false, k, v));
                }
                E::Cc(c, v) => r.midi(off, [0xB0, c, v]),
                E::Poly(k, v) => r.midi(off, [0xA0, k, v]),
                E::Param(id, v) => assert!(r.set_param(id, v), "{id}"),
                E::OnId(k, v, id) | E::OffId(k, v, id) => {
                    let mut ev = builtin::note_event(matches!(e, E::OnId(..)), k, v);
                    ev.note_id = id;
                    r.event(off as u32, &ev);
                }
            }
        }
        r.process(&mut io, BLOCK);
        for (o, c) in out.iter_mut().zip(&io) {
            o.extend_from_slice(c);
        }
        seen.push(r.observe());
    }
    (seen, out)
}

/// A fixed tap sequence (the testing hook): every block the same, different per voice.
fn fixed_taps(voice: usize, channel: usize, tap: &mut [f32]) {
    for (k, x) in tap.iter_mut().enumerate() {
        *x = (((k * 5 + voice * 7 + channel * 3) % 17) as f32 / 17.0 - 0.47) * 0.4;
    }
}

const POLY: [(f32, usize); 2] = [(1.0, 2), (2.0, 4)];

fn shaped(model: usize, poly: f32, extra: &[(&str, f32)]) -> ResonatorInstrument {
    let mut p = vec![
        ("model", model as f32),
        ("polyphony", poly),
        ("shaper", 1.0),
        ("accent", 0.0),
        ("amp_release", 6.5),
        ("cutoff", 2000.0),
        ("resonance", 30.0),
        ("filter_env_amount", 30.0),
        ("level", 0.0),
    ];
    p.extend_from_slice(extra);
    instrument(48_000, &p)
}

/// The voice a strike `n` (1-based, from a reset) lands on at `voices` voices.
fn voice_of(n: usize, voices: usize) -> usize {
    n % voices
}

/// With Accent 0 and no row, a strike on voice B leaves voice A's ownership, envelope levels,
/// velocity scale and shaped tap bit-identical to the script without B's strike (the taps
/// overwritten with a fixed sequence, so the part's own coupling is out of the picture).
#[test]
fn a_strike_on_another_voice_leaves_a_voice_alone() {
    for model in 0..6 {
        for (poly, voices) in POLY {
            let a = voice_of(1, voices);
            let base = [(0usize, E::On(57, 100)), (2400, E::Off(57, 20))];
            let mut with_b = base.to_vec();
            with_b.extend([(480, E::On(64, 30)), (1200, E::Off(64, 90))]);
            let mut lone = shaped(model, poly, &[]);
            lone.set_tap_override(Some(fixed_taps));
            let mut both = shaped(model, poly, &[]);
            both.set_tap_override(Some(fixed_taps));
            let (x, _) = run(&mut lone, 400, &base);
            let (y, _) = run(&mut both, 400, &with_b);
            for (k, (p, q)) in x.iter().zip(&y).enumerate() {
                let (p, q) = (p.voices[a], q.voices[a]);
                let same = p.owns == q.owns
                    && p.gated == q.gated
                    && p.amp.to_bits() == q.amp.to_bits()
                    && p.filter_env.to_bits() == q.filter_env.to_bits()
                    && p.scale.to_bits() == q.scale.to_bits()
                    && p.tap.iter().flatten().zip(q.tap.iter().flatten()).all(|(s, t)| s.to_bits() == t.to_bits());
                assert!(same, "model {model} at {voices} voices, block {k}: voice {a} moved: {p:?} against {q:?}");
            }
            assert!(y.iter().any(|o| o.voices[voice_of(2, voices)].owns), "B struck");
        }
    }
}

/// An idle voice on the shaped path gives a zero tap until it is struck again; at polyphony 1 a
/// strike retriggers the one voice.
#[test]
fn an_idle_shaped_voice_is_silent_until_struck_again() {
    for model in 0..6 {
        for (poly, voices) in [(0.0, 1usize), (1.0, 2), (2.0, 4)] {
            let mut r = shaped(model, poly, &[]);
            r.set_tap_override(Some(fixed_taps));
            let a = voice_of(1, voices);
            // A short note, released and run out; then strikes on the other voices; then A's voice again.
            let mut script = vec![(0usize, E::On(57, 100)), (240, E::Off(57, 0))];
            let restrike = voices * 2400;
            for n in 1..voices {
                script.push((n * 2400, E::On(60 + n as u8, 100)));
            }
            script.push((restrike, E::On(70, 100)));
            let (seen, _) = run(&mut r, restrike / BLOCK + 20, &script);
            let idle_from = seen.iter().position(|o| !o.voices[a].gated && o.voices[a].amp == 0.0).expect("A's envelope ends");
            assert!(idle_from < 2400 / BLOCK, "model {model} at {voices} voices: the release ends");
            for (k, o) in seen.iter().enumerate().take(restrike / BLOCK).skip(idle_from + 1) {
                assert!(o.voices[a].tap.iter().flatten().all(|x| *x == 0.0), "model {model} at {voices} voices, block {k}: an idle voice's tap");
            }
            let after = &seen[restrike / BLOCK + 2];
            assert!(after.voices[a].owns && after.voices[a].key == 70, "model {model} at {voices} voices: struck again");
            assert!(after.voices[a].tap[0].iter().any(|x| *x != 0.0), "model {model} at {voices} voices: it sounds again");
        }
    }
}

/// The struck voice's velocity scale moves linearly from its old value to the new one over the
/// strike's first 12-frame half block (Amp Velocity 100%): two renders that differ only in the
/// re-strike's velocity have shaped taps in the ratio of the two ramps, frame by frame, and then
/// in the ratio of the two scales. The reused voice's first strike is at velocity 64, so its old
/// scale is 64/127, not the fresh shaper's 1.0: a ramp that starts from 1.0 fails.
#[test]
fn the_struck_voices_scale_ramps_over_a_half_block() {
    let render_with = |velocity: u8| {
        let mut r = shaped(0, 1.0, &[("amp_velocity", 100.0), ("amp_attack", 0.5), ("amp_release", 300.0)]);
        r.set_tap_override(Some(fixed_taps));
        let script = [(0, E::On(57, 64)), (480, E::On(64, 127)), (960, E::On(60, velocity))];
        run(&mut r, 960 / BLOCK + 1, &script).0
    };
    let (soft, loud) = (render_with(32), render_with(96));
    let a = voice_of(1, 2);
    assert_eq!(voice_of(3, 2), a, "the third strike reuses the first one's voice");
    let (s, l) = (soft.last().unwrap().voices[a], loud.last().unwrap().voices[a]);
    let (old, s_new, l_new) = (64.0f32 / 127.0, 32.0f32 / 127.0, 96.0f32 / 127.0);
    let before = soft[960 / BLOCK - 1].voices[a];
    assert_eq!((before.key, before.scale), (57, old), "the reused voice's scale before its strike");
    assert_eq!(s.scale, s_new);
    assert_eq!(l.scale, l_new);
    for k in 0..BLOCK {
        let t = if k < HALF { (k + 1) as f32 / HALF as f32 } else { 1.0 };
        let want = (old + (s_new - old) * t) / (old + (l_new - old) * t);
        let got = s.tap[0][k] / l.tap[0][k];
        assert!((got - want).abs() <= 1e-5 * want.abs(), "frame {k}: ratio {got} against {want}");
    }
}

/// A struck voice's synced, free-running LFO (Sync on, Retrigger off) follows the song position
/// from its strike block on (decision 4): with the transport playing from a nonzero position and
/// LFO 1 to Cutoff, the struck voice's LFO phase after its strike block is the anchored phase (the
/// part-wide shaper's, anchored to the same position), not the instrument's running phase.
#[test]
fn a_struck_voices_synced_lfo_keeps_the_song_position() {
    let rows =
        [("lfo1_sync", 1.0), ("lfo1_retrigger", 0.0), ("mod1_source", src::LFO1 as f32), ("mod1_dest", dst::CUTOFF as f32), ("mod1_amount", 50.0)];
    for (poly, n) in [(0.0, 1usize), (1.0, 2), (2.0, 4)] {
        let mut r = shaped(0, poly, &rows);
        let mut io = vec![vec![0.0f32; BLOCK]; 2];
        let (first, q0, tempo) = (1_000_000i64, 37.3f64, 120.0f64);
        let strike = 7;
        for b in 0..strike + 2 {
            let samples = first + (b * BLOCK) as i64;
            let quarters = q0 + (b * BLOCK) as f64 * tempo / 60.0 / 48_000.0;
            r.set_transport(&Transport { playing: true, tempo, numerator: 4, denominator: 4, samples, quarters, ..Transport::default() });
            if b == strike {
                r.note_on(0, 57, 100);
            }
            let running = r.free_phase[0];
            r.process(&mut io, BLOCK);
            if b == strike {
                let o = r.observe();
                let v = o.active_voice;
                assert!(o.anchored && o.voices[v].owns && o.voices[v].key == 57, "{n} voices: struck and anchored");
                let anchored = r.shaper.lfo[0].phase();
                assert_ne!(anchored.to_bits(), running.to_bits(), "{n} voices: the anchored phase is not the running phase");
                for (c, sh) in r.voices[v].shapers.iter().enumerate().take(voices::channels(n)) {
                    let got = sh.lfo[0].phase();
                    assert_eq!(
                        got.to_bits(),
                        anchored.to_bits(),
                        "{n} voices, channel {c}: phase {got} after the strike block, not the anchored {anchored}"
                    );
                }
            }
        }
    }
}

/// The shaper's switch per voice (decision 9): an unheld voice keeps its path until its strike,
/// a held voice follows at once.
#[test]
fn an_unheld_voice_keeps_its_path_until_its_strike() {
    let mut r = instrument(48_000, &[("polyphony", 2.0), ("level", 0.0)]);
    let script = [(0, E::On(57, 100)), (480, E::Off(57, 0)), (960, E::On(64, 100)), (1440, E::Param("shaper", 1.0)), (2400, E::On(60, 100))];
    let (seen, _) = run(&mut r, 2400 / BLOCK + 2, &script);
    let (a, b) = (voice_of(1, 4), voice_of(2, 4));
    let mid = &seen[1440 / BLOCK + 1];
    assert!(!mid.voices[a].shaped, "the released voice keeps its dry path");
    assert!(mid.voices[b].shaped, "the held voice follows the switch");
    let last = seen.last().unwrap();
    assert!(last.voices[voice_of(3, 4)].shaped, "a struck voice takes the switch");
}

fn owner(o: &Observed, key: u8) -> Vec<usize> {
    o.voices.iter().enumerate().filter(|(_, v)| v.owns && v.key == key).map(|(i, _)| i).collect()
}

/// A duplicate key, both note-off orders (identified notes, newer off first and older off first):
/// the second strike of a key retires the first voice (release velocity 0); the first off leaves
/// the key held (#292), and the key's last note-off, whichever note it closes, releases the voice
/// that owns it, with its velocity.
#[test]
fn a_duplicate_key_sounds_on_one_voice() {
    for (first, last) in [(8, 7), (7, 8)] {
        let mut r = shaped(0, 2.0, &[]);
        // Off at 480 and 720: whichever note the first closes, the key stays held (ignored); the
        // second releases.
        let script = [(0usize, E::OnId(60, 100, 7)), (240, E::OnId(60, 90, 8)), (480, E::OffId(60, 10, first)), (720, E::OffId(60, 64, last))];
        let (seen, _) = run(&mut r, 40, &script);
        let (a, b) = (voice_of(1, 4), voice_of(2, 4));
        let o = &seen[260 / BLOCK];
        assert_eq!(owner(o, 60), vec![b]);
        assert!(!o.voices[a].gated && o.voices[a].release_velocity == 0.0, "the first voice retired with release velocity 0");
        assert_eq!(o.voices[a].key, 60, "it keeps its strike");
        assert_eq!(owner(&seen[500 / BLOCK], 60), vec![b], "the earlier note's off is ignored");
        let end = &seen[740 / BLOCK];
        assert!(owner(end, 60).is_empty() && !end.voices[b].gated);
        assert_eq!(end.voices[b].release_velocity, 64.0 / 127.0);
    }
}

/// A stolen voice followed by the old key's note-off: the off does nothing to the voice.
#[test]
fn a_stolen_voice_ignores_the_old_keys_off() {
    let mut r = shaped(0, 1.0, &[]);
    let script = [(0, E::On(57, 100)), (240, E::On(60, 100)), (480, E::On(64, 100)), (720, E::Off(57, 99))];
    let (seen, _) = run(&mut r, 40, &script);
    let v = voice_of(3, 2);
    for o in &seen[750 / BLOCK..] {
        assert_eq!(owner(o, 64), vec![v]);
        assert!(o.voices[v].gated);
    }
}

/// A pedal-held voice stolen, then pedal up: the pedal up does nothing to the new strike.
#[test]
fn a_pedal_held_voice_stolen_then_pedal_up() {
    let mut r = shaped(0, 1.0, &[]);
    let script = [(0, E::Cc(64, 127)), (0, E::On(57, 100)), (240, E::Off(57, 33)), (480, E::On(60, 100)), (720, E::On(64, 100)), (960, E::Cc(64, 0))];
    let (seen, _) = run(&mut r, 60, &script);
    let v = voice_of(3, 2);
    assert_eq!(owner(&seen[740 / BLOCK], 64), vec![v]);
    for o in &seen[990 / BLOCK..] {
        assert_eq!(owner(o, 64), vec![v], "the held new key keeps its voice");
    }
}

/// Polyphony 1: hold A, strike B, release B (the envelope releases although A is held), then A
/// (nothing).
#[test]
fn at_polyphony_1_the_newest_strike_owns_the_voice() {
    let mut r = shaped(0, 0.0, &[]);
    let script = [(0, E::On(57, 100)), (480, E::On(60, 100)), (960, E::Off(60, 40)), (1440, E::Off(57, 90))];
    let (seen, _) = run(&mut r, 80, &script);
    let o = &seen[500 / BLOCK];
    assert_eq!(owner(o, 60), vec![0]);
    let o = &seen[980 / BLOCK];
    assert!(!o.voices[0].owns && !o.voices[0].gated, "B's key-up releases although A is held");
    assert_eq!(o.voices[0].release_velocity, 40.0 / 127.0);
    let o = &seen[1460 / BLOCK];
    assert_eq!(o.voices[0].release_velocity, 40.0 / 127.0, "A's key-up does nothing");
    assert_eq!(o.voices[0].key, 60);
}

/// On then Off, and Off then On, at one offset: the strike is gated for at least its block, then
/// follows the key.
#[test]
fn on_and_off_at_one_offset() {
    let mut r = shaped(0, 1.0, &[]);
    let (seen, _) = run(&mut r, 10, &[(48, E::On(60, 100)), (48, E::Off(60, 77))]);
    let v = voice_of(1, 2);
    assert!(seen[2].voices[v].owns && seen[2].voices[v].gated, "gated for its own block");
    assert!(!seen[3].voices[v].owns && !seen[3].voices[v].gated, "released at the next");
    assert_eq!(seen[3].voices[v].release_velocity, 77.0 / 127.0, "with the note-off's velocity");
    let mut r = shaped(0, 1.0, &[]);
    let (seen, _) = run(&mut r, 10, &[(0, E::On(60, 100)), (48, E::Off(60, 77)), (48, E::On(60, 90))]);
    // The key is held again by the later note-on: the old voice is retired by the new strike.
    assert_eq!(owner(&seen[2], 60), vec![voice_of(2, 2)]);
    assert_eq!(seen[2].voices[v].release_velocity, 0.0, "retired by a same-key strike");
}

/// CC 123 and CC 120 before and after a note-on at one offset: before, the note-on strikes;
/// after, it is dropped with the queue (CC 123) or with the part's reset (CC 120).
#[test]
fn panics_and_a_note_on_at_one_offset() {
    for cc in [123u8, 120] {
        let mut r = shaped(0, 1.0, &[]);
        let (seen, _) = run(&mut r, 6, &[(0, E::On(57, 100)), (48, E::Cc(cc, 0)), (48, E::On(60, 100))]);
        assert!(!owner(&seen[2], 60).is_empty(), "CC {cc} then On: it strikes");
        assert!(owner(&seen[2], 57).is_empty(), "CC {cc}: the earlier voice owns nothing");
        // CC 120 resets the voices (and the part's rotation) at once, so the new strike lands on a
        // fresh voice 1 and its envelope starts from rest, as on a new instance; CC 123 releases the
        // old voice (a 6.5 ms release outlasts a block) and the strike takes the next voice.
        let a = voice_of(1, 2);
        if cc == 120 {
            let (new, _) = run(&mut shaped(0, 1.0, &[]), 6, &[(48, E::On(60, 100))]);
            assert_eq!(owner(&seen[2], 60), vec![a]);
            assert_eq!(seen[2].voices[a].amp.to_bits(), new[2].voices[a].amp.to_bits(), "CC 120 resets the voice: its envelope starts from rest");
        } else {
            assert!(seen[2].voices[a].amp > 0.0 && !seen[2].voices[a].gated, "CC 123 releases the voice");
        }
        let mut r = shaped(0, 1.0, &[]);
        let (seen, _) = run(&mut r, 6, &[(48, E::On(60, 100)), (48, E::Cc(cc, 0))]);
        assert!(seen.iter().all(|o| owner(o, 60).is_empty()), "On then CC {cc}: dropped");
    }
}

/// Queued short notes: the key up before the strum renders gates the voice for at least its block,
/// then releases it with the note-off's velocity; with a later note-on of the key delivered before
/// the release check, the voice stays gated until that strike retires it (release velocity 0).
#[test]
fn queued_short_notes() {
    let mut r = shaped(0, 2.0, &[]);
    // Two chords in one block: four strums queue; 60's off lands before its strum renders.
    let script = [(30, E::On(57, 100)), (31, E::On(60, 100)), (32, E::Off(60, 55)), (33, E::On(64, 100))];
    let (seen, _) = run(&mut r, 8, &script);
    // The strums render on blocks 2, 3 and 4, one a block: 60's on block 3.
    let v = voice_of(2, 4);
    assert!(seen[3].voices[v].owns && seen[3].voices[v].gated && seen[3].voices[v].key == 60, "struck and gated for its block");
    assert!(!seen[4].voices[v].gated, "then released");
    assert_eq!(seen[4].voices[v].release_velocity, 55.0 / 127.0);

    let mut r = shaped(0, 2.0, &[]);
    let script = [(30, E::On(57, 100)), (31, E::On(60, 100)), (32, E::Off(60, 55)), (33, E::On(60, 80))];
    let (seen, _) = run(&mut r, 8, &script);
    let (v, w) = (voice_of(2, 4), voice_of(3, 4));
    assert!(seen[3].voices[v].gated, "kept gated by the later note-on");
    assert!(!seen[4].voices[v].gated && seen[4].voices[w].owns, "until that strike retires it");
    assert_eq!(seen[4].voices[v].release_velocity, 0.0);
}

/// CC 123, On B, On A delivered before one block: B strikes and the old A voice releases with
/// release velocity 0 although A is held again.
#[test]
fn all_notes_off_then_b_then_a() {
    let mut r = shaped(0, 2.0, &[]);
    let script = [(0, E::On(57, 100)), (60, E::Cc(123, 0)), (61, E::On(64, 100)), (62, E::On(57, 90))];
    let (seen, _) = run(&mut r, 8, &script);
    let a = voice_of(1, 4);
    let o = &seen[3];
    assert_eq!(owner(o, 64), vec![voice_of(2, 4)]);
    assert!(!o.voices[a].owns && !o.voices[a].gated && o.voices[a].release_velocity == 0.0);
    assert_eq!(owner(&seen[4], 57), vec![voice_of(3, 4)], "the queued A strikes next");
}

/// The queued retrigger (decision 3): A held with pressure 100; then before the next block On B,
/// pressure 80 for A, On A, pressure 50 for A: the old A voice reads 80 from the second On A's
/// delivery through its release, B's strike changes nothing of it, the new A strike reads 50. Also
/// with the pressure events at the note-on's offset, before and after it.
#[test]
fn the_queued_retrigger_freezes_poly_pressure() {
    for same_offset in [false, true] {
        let mut r = shaped(0, 2.0, &[]);
        let at = |o: usize| if same_offset { 62 } else { o };
        let script = [
            (0, E::On(57, 100)),
            (10, E::Poly(57, 100)),
            (50, E::On(64, 100)),
            (at(55), E::Poly(57, 80)),
            (62, E::On(57, 90)),
            (at(66), E::Poly(57, 50)),
        ];
        let (seen, _) = run(&mut r, 10, &script);
        let (a, b, a2) = (voice_of(1, 4), voice_of(2, 4), voice_of(3, 4));
        assert_eq!(seen[1].voices[a].pressure, 100.0 / 127.0);
        for o in &seen[3..] {
            assert_eq!(o.voices[a].pressure, 80.0 / 127.0, "same offset {same_offset}: the old A reads its snapshot");
        }
        assert_eq!(owner(&seen[3], 64), vec![b]);
        assert_eq!(owner(&seen[4], 57), vec![a2]);
        assert!(!seen[4].voices[a].gated, "retired by the new strike");
        assert_eq!(seen[4].voices[a2].pressure, 50.0 / 127.0, "same offset {same_offset}: the new strike reads 50");
    }
    // Pressure before the note-on at its offset is in the snapshot, after it belongs to the new
    // strike (ledger delivery order).
    let mut r = shaped(0, 2.0, &[]);
    let (seen, _) = run(&mut r, 8, &[(0, E::On(57, 100)), (48, E::Poly(57, 70)), (48, E::On(57, 90)), (48, E::Poly(57, 20))]);
    assert_eq!(seen[3].voices[voice_of(1, 4)].pressure, 70.0 / 127.0);
    assert_eq!(seen[3].voices[voice_of(2, 4)].pressure, 20.0 / 127.0);
}

/// Two note-ons of A queued before one block: the first strum takes the snapshot at the second's
/// delivery and gives it to the voice it strikes; CC 121 then sets every snapshot to 0.
#[test]
fn queued_strums_take_snapshots_and_cc_121_zeroes_them() {
    let mut r = shaped(0, 2.0, &[]);
    let script = [(30, E::Poly(57, 90)), (31, E::On(57, 100)), (32, E::Poly(57, 60)), (33, E::On(57, 80)), (34, E::Poly(57, 40))];
    let (seen, _) = run(&mut r, 8, &script);
    let (a, a2) = (voice_of(1, 4), voice_of(2, 4));
    assert_eq!(seen[2].voices[a].pressure, 60.0 / 127.0, "the first strum's snapshot");
    assert_eq!(seen[3].voices[a].pressure, 60.0 / 127.0);
    assert_eq!(seen[3].voices[a2].pressure, 40.0 / 127.0, "the second reads the table");
    let (seen, _) = run(&mut r, 2, &[(0, E::Cc(121, 0))]);
    assert_eq!(seen[0].voices[a].pressure, 0.0, "CC 121 zeroes a snapshot");
    assert_eq!(seen[0].voices[a2].pressure, 0.0, "and the table");
}

/// Release velocity: a pedaled key's note-off velocity waits until pedal up; a note-on of the key
/// clears the table entry; All Notes Off latches 0.
#[test]
fn release_velocity_cases() {
    let mut r = shaped(0, 2.0, &[]);
    let script = [(0, E::Cc(64, 127)), (0, E::On(57, 100)), (240, E::Off(57, 45)), (480, E::Cc(64, 0))];
    let (seen, _) = run(&mut r, 30, &script);
    let a = voice_of(1, 4);
    assert!(seen[300 / BLOCK].voices[a].owns && seen[300 / BLOCK].voices[a].release_velocity == 0.0, "kept by the pedal");
    assert_eq!(seen[500 / BLOCK].voices[a].release_velocity, 45.0 / 127.0, "latched at pedal up");
    let mut r = shaped(0, 2.0, &[]);
    let (seen, _) = run(&mut r, 30, &[(0, E::On(57, 100)), (240, E::Cc(123, 0))]);
    assert!(!seen[260 / BLOCK].voices[a].gated && seen[260 / BLOCK].voices[a].release_velocity == 0.0);
}

/// A model or polyphony change with strums still queued: every voice's shapers, strike and
/// ownership reset; the queued strum strikes the new configuration's next voice; the part-wide
/// shaper, the keys and the queue stay.
#[test]
fn a_configuration_change_resets_the_voices_only() {
    for (id, v) in [("model", 2.0), ("polyphony", 1.0)] {
        let mut r = shaped(0, 2.0, &[]);
        let (_, _) = run(&mut r, 4, &[(0, E::On(57, 100)), (30, E::On(60, 100)), (31, E::On(64, 100)), (32, E::On(67, 100))]);
        assert!(r.strum_len > 0, "strums still queued");
        let held_gate = r.gate;
        assert!(r.set_param(id, v));
        let o = r.observe();
        assert!(o.voices.iter().all(|v| !v.owns && !v.gated && v.amp == 0.0), "{id}: the voices reset");
        assert!(o.held && r.gate == held_gate, "{id}: the keys and the part-wide shaper stay");
        let (seen, _) = run(&mut r, 1, &[]);
        assert_eq!(seen[0].voices.iter().filter(|v| v.owns).count(), 1, "{id}: the queued strum strikes");
        assert!(seen[0].held);
    }
}

/// Level stays on the sum (decision 5): with a Velocity to Level row, A then B at another
/// velocity (Modal, polyphony 2, Accent 0), the sum's Level gain is the same with the shaper off
/// and on, follows the newest strike, and does not change at a switch made mid-script.
#[test]
fn level_stays_on_the_sum() {
    let rows = [("mod1_source", src::VELOCITY as f32), ("mod1_dest", dst::LEVEL as f32), ("mod1_amount", 80.0)];
    let script = [(0, E::On(57, 127)), (4800, E::On(64, 40)), (7200, E::Param("shaper", 1.0))];
    let mut gains = Vec::new();
    for on in [0.0, 1.0] {
        let mut p = vec![("polyphony", 1.0), ("accent", 0.0), ("shaper", on)];
        p.extend_from_slice(&rows);
        let mut r = instrument(48_000, &p);
        let (seen, _) = run(&mut r, 400, &script);
        gains.push(seen.iter().map(|o| o.level_gain.to_bits()).collect::<Vec<_>>());
        assert!((seen[10].level_gain - voice_gains(0.8, 0.0).0).abs() < 1e-6, "{}", seen[10].level_gain);
        let newest = seen[4800 / BLOCK + 2].level_gain;
        assert!((newest - voice_gains(0.8 * (40.0 / 127.0), 0.0).0).abs() < 1e-6, "the newest strike: {newest}");
        assert_eq!(seen[7200 / BLOCK + 2].level_gain, seen[7200 / BLOCK - 1].level_gain, "a switch does not move it");
    }
    assert_eq!(gains[0], gains[1], "the same with the shaper off and on");
}

/// Host block sizes change no bit with the shaper on at polyphony 4, and a reset instrument with
/// the shaper on renders what a new one renders.
#[test]
fn the_shaped_voices_are_block_size_invariant_and_reset_clean() {
    let params: Vec<(&str, f32)> =
        [("shaper", 1.0), ("polyphony", 2.0), ("amp_release", 40.0)].into_iter().chain(super::tests::BUSY_PARAMS).collect();
    let script = super::tests::busy_script();
    for sr in [44_100u32, 48_000, 96_000] {
        let frames = sr as usize * 2;
        let ya = render(&mut instrument(sr, &params), frames, 64, &script);
        let yb = render(&mut instrument(sr, &params), frames, 512, &script);
        assert!(peak(&ya[0]) > 0.01, "{sr} Hz: silent");
        assert!(same_bits(&ya, &yb), "{sr} Hz: 64- and 512-frame host blocks differ");
    }
    // The reset after a run that leaves every voice's state used (strikes, releases, the pedal,
    // poly pressure, a switch, a release velocity), with no model or polyphony change after it
    // (which would reset the voices on its own).
    use super::tests::Ev;
    let used_script = [
        (0, Ev::On(60, 100)),
        (700, Ev::On(64, 90)),
        (701, Ev::On(67, 40)),
        (5000, Ev::Cc(64, 127)),
        (9000, Ev::Off(60)),
        (12_288, Ev::Param("shaper", 0.0)),
        (15_000, Ev::Off(64)),
        (20_000, Ev::On(72, 70)),
        (24_576, Ev::Param("shaper", 1.0)),
        (30_000, Ev::Cc(64, 0)),
    ];
    for sr in [44_100u32, 48_000] {
        let mut used = instrument(sr, &params);
        let _ = render(&mut used, sr as usize, 300, &used_script);
        used.reset();
        let mut fresh = instrument(sr, &params);
        let s = [(0, Ev::On(60, 100)), (5000, Ev::On(67, 127)), (9000, Ev::Off(60))];
        let a = render(&mut used, 24_000, 256, &s);
        let b = render(&mut fresh, 24_000, 256, &s);
        assert!(peak(&a[0]) > 0.01, "{sr} Hz: silent");
        assert!(same_bits(&a, &b), "{sr} Hz: reset is not new");
    }
}
