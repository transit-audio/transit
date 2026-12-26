//! The pass's boundary in the MIDI take builder (#808): every event the capture admitted belongs to
//! the take, the last sample of the pass included, in unlooped and looped passes alike; and an
//! unlooped take PLAYS its last event: its free right edge runs through the event's next tick
//! (ruling N-1 (a)), while the pass's end, which decides what is the pass's, stays one past it.
#![allow(clippy::unwrap_used)]

use super::playback_tests::{ccs, played, spans};
use super::*;
use transit_time::TICKS_PER_QUARTER;

const T: TrackId = TrackId(1);

fn ev(offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift: 0, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOff { pitch, velocity: 0 })
}
fn cc(offset: Samples, value: u8) -> RecEvent {
    ev(offset, Msg::Cc { cc: 1, value })
}
/// The default session's tempo map: 120 bpm, 48 kHz, 25 samples a tick.
fn tempo() -> (TempoMap, SampleRate) {
    let s = transit_model::Session::default();
    (s.tempo.clone(), s.sample_rate)
}
/// An unlooped pass latched at `start`, Stop `stop` samples after the latch, no count-in.
fn cut(start: Samples, stop: Samples) -> Cut {
    Cut { start, pass: None, punch: None, stop, count_in: Some(0) }
}
/// Every note of `b` as (pitch, start tick, length) and every controller as (tick, value).
#[allow(clippy::type_complexity)]
fn content(b: &Built) -> (Vec<(u8, i64, i64)>, Vec<(i64, i32)>) {
    (b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect(), b.sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect())
}

/// A live event stamped 64 samples past the consumed endpoint (its lookahead): Stop at 47,936,
/// the last event at 48,000, the last sample of the pass.
const STOP: Samples = 47_936;
const LAST: Samples = 48_000;

#[test]
fn a_note_on_at_the_last_sample_of_a_pass_gets_a_clip_and_a_positive_length() {
    let (tempo, sr) = tempo();
    for stop in [STOP, LAST] {
        let built = build(&tempo, sr, &[on(LAST, 60)], &cut(0, stop));
        assert_eq!(built.len(), 1, "stop {stop}");
        assert_eq!(built[0].range, Range::new(0, 48_025), "the clip runs through the last attack's next tick, stop {stop}");
        // Held at the end of the pass, it ends there: one sample, a tick at least.
        assert_eq!(content(&built[0]).0, vec![(60, 2 * TICKS_PER_QUARTER, 1)], "stop {stop}");
        // And it plays: on at its tick, off one tick later, exactly once each.
        assert_eq!(spans(&played(&tempo, &built), 60), vec![(LAST, 48_025)], "stop {stop}");
    }
}

#[test]
fn a_note_on_and_its_release_both_at_the_last_sample_make_one_note() {
    let (tempo, sr) = tempo();
    let built = build(&tempo, sr, &[on(1_000, 50), off(2_000, 50), on(LAST, 60), off(LAST, 60)], &cut(0, STOP));
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(0, 48_025));
    assert_eq!(content(&built[0]).0, vec![(50, 40, 40), (60, 2 * TICKS_PER_QUARTER, 1)]);
    assert_eq!(built[0].sequence.notes[1].release_velocity, 64);
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 50), spans(&got, 60)), (vec![(1_000, 2_000)], vec![(LAST, 48_025)]), "{got:?}");
}

#[test]
fn a_controller_or_pitch_bend_at_the_last_sample_is_kept() {
    let (tempo, sr) = tempo();
    for (msg, status) in
        [(Msg::Cc { cc: 1, value: 64 }, 0xB0), (Msg::PitchBend { value: 8192 + 100 }, 0xE0), (Msg::ChannelPressure { value: 9 }, 0xD0)]
    {
        let built = build(&tempo, sr, &[ev(LAST, msg)], &cut(0, STOP));
        assert_eq!(built.len(), 1, "{msg:?}");
        assert_eq!(built[0].range, Range::new(0, 48_025), "{msg:?}");
        assert_eq!(built[0].sequence.ctrls.len(), 1, "{msg:?}");
        assert_eq!(built[0].sequence.ctrls[0].tick, 2 * TICKS_PER_QUARTER, "{msg:?}");
        let got = played(&tempo, &built);
        let sent: Vec<Samples> = got.iter().filter(|(_, m)| m[0] & 0xF0 == status).map(|g| g.0).collect();
        assert_eq!(sent, vec![LAST], "{msg:?}: {got:?}");
    }
}

/// A tempo change at bar 2 (90 bpm from tick 3,840): the last event sits one tick past it, on the
/// sample the tempo map gives that tick, and keeps that tick.
#[test]
fn the_last_sample_on_a_tempo_map_tick_boundary_is_kept_at_its_tick() {
    let (mut tempo, sr) = tempo();
    tempo.set_tempo(3_840, 90.0).unwrap();
    let tick = 3_841;
    let last = tempo.tick_to_samples(tick, sr);
    assert_eq!(tempo.samples_to_ticks(last, sr), tick);
    let events = [on(0, 48), off(100, 48), on(last, 60), cc(last, 7)];
    let built = build(&tempo, sr, &events, &cut(0, last - 64));
    assert_eq!(built.len(), 1);
    let next = tempo.tick_to_samples(tick + 1, sr);
    assert_eq!(built[0].range, Range::new(0, next), "through the sample of the next tick");
    let (notes, ctrls) = content(&built[0]);
    assert_eq!(notes.iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(48, 0), (60, tick)]);
    assert!(notes[1].2 >= 1, "{notes:?}");
    assert_eq!(ctrls, vec![(tick, 7)]);
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 60), ccs(&got, 7)), (vec![(last, next)], vec![last]), "{got:?}");
}

/// A record start in the pre-count zone (the latch at -24,000, a one-beat count-in with a pickup):
/// the clip opens at the count-in start, before bar 1, and still holds its last sample.
#[test]
fn the_last_sample_of_a_pass_started_in_the_pre_count_zone_is_kept() {
    let (tempo, sr) = tempo();
    let c = Cut { count_in: Some(24_000), ..cut(-24_000, 29_936) };
    let events = [on(-12_000, 59), off(-6_000, 59), on(30_000, 60), cc(30_000, 5)];
    let built = build(&tempo, sr, &events, &c);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(-48_000, 6_025), "the start unchanged, the end through the next tick");
    let base = tempo.samples_to_ticks(-48_000, sr);
    let at = tempo.samples_to_ticks(-24_000 + 30_000, sr) - base;
    let (notes, ctrls) = content(&built[0]);
    assert_eq!(notes, vec![(59, tempo.samples_to_ticks(-36_000, sr) - base, 240), (60, at, 1)]);
    assert_eq!(ctrls, vec![(at, 5)]);
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 59), spans(&got, 60), ccs(&got, 5)), (vec![(-36_000, -30_000)], vec![(6_000, 6_025)], vec![6_000]), "{got:?}");
}

/// Loop recording in two-beat laps from 96,000 and the same loop as transport wraps: an event on a
/// lap's last sample is that lap's, an event on the next sample opens the next lap, and an event on
/// the final lap's last sample is that lap's. Each appears once. An event on a lap's last sample
/// rounds onto the lap's end, a fixed boundary: it is stored and plays one tick early, the note
/// released at the lap's grid end (ADR 0026 amendment 2026-12-13, decided: "One tick early").
#[test]
fn a_laps_last_sample_belongs_to_that_lap_and_the_next_sample_to_the_next() {
    let (tempo, sr) = tempo();
    let lap = Range::new(96_000, 144_000);
    let events = [on(47_999, 60), cc(47_999, 1), on(48_000, 62), off(48_010, 62), cc(48_000, 2), on(95_999, 64), cc(95_999, 3)];
    for pass in [Some(48_000), None] {
        let c = Cut { start: 96_000, pass, punch: None, stop: 0, count_in: Some(0) };
        let built = build_wrapping(&tempo, sr, &events, &c, Some(lap));
        assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, lap), (1, lap)], "{pass:?}");
        let end = tempo.samples_to_ticks(lap.end - 1, sr) - tempo.samples_to_ticks(lap.start, sr);
        assert_eq!(end, 2 * TICKS_PER_QUARTER, "the last sample rounds onto the lap's end");
        let early = end - 1;
        let (first, first_ctrls) = content(&built[0]);
        assert_eq!(first, vec![(60, early, 1)], "{pass:?}");
        assert_eq!(first_ctrls, vec![(early, 1)], "{pass:?}");
        // The note held at the first lap's end resumes at zero in the next lap, as any held note.
        let (second, second_ctrls) = content(&built[1]);
        assert_eq!(second, vec![(60, 0, 2 * TICKS_PER_QUARTER), (62, 0, 1), (64, early, 1)], "{pass:?}");
        assert_eq!(second_ctrls, vec![(0, 2), (early, 3)], "{pass:?}");
        // Each take played on its own: the last attack and controller sound once, a tick early.
        let (one, two) = (played(&tempo, &built[..1]), played(&tempo, &built[1..]));
        assert_eq!((spans(&one, 60), ccs(&one, 1)), (vec![(143_975, 144_000)], vec![143_975]), "{pass:?}");
        assert_eq!((spans(&two, 64), ccs(&two, 3), spans(&two, 62)), (vec![(143_975, 144_000)], vec![143_975], vec![(96_000, 96_025)]), "{pass:?}");
    }
}

/// The pass's end is exact (#808): the last sample before it is the pass's, an event on the end
/// itself was not admitted before the applied Stop and is not placed.
#[test]
fn an_event_one_sample_past_the_pass_end_is_not_placed() {
    let (tempo, sr) = tempo();
    let events = [on(LAST, 60), cc(LAST, 1), on(LAST + 1, 62), cc(LAST + 1, 2)];
    let (built, _) = build_laps(&tempo, sr, &events, &cut(0, STOP), None, LAST + 1);
    assert_eq!(built.len(), 1);
    // The clip runs through the next tick to play the last event; the pass's end, LAST + 1, still
    // leaves out what is on it.
    assert_eq!(built[0].range, Range::new(0, 48_025));
    assert_eq!(content(&built[0]), (vec![(60, 2 * TICKS_PER_QUARTER, 1)], vec![(2 * TICKS_PER_QUARTER, 1)]));
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 60), spans(&got, 62), ccs(&got, 1), ccs(&got, 2)), (vec![(LAST, 48_025)], vec![], vec![LAST], vec![]));
}

#[test]
fn one_sample_past_the_pass_end_on_a_tempo_map_tick_boundary_is_not_placed() {
    let (mut tempo, sr) = tempo();
    tempo.set_tempo(3_840, 90.0).unwrap();
    let tick = 3_841;
    let last = tempo.tick_to_samples(tick, sr);
    // The sample on the end, and the next tick's sample further past it.
    let past = tempo.tick_to_samples(tick + 1, sr);
    let events = [on(last, 60), cc(last, 7), on(last + 1, 62), cc(last + 1, 8), cc(past, 9)];
    let (built, _) = build_laps(&tempo, sr, &events, &cut(0, last - 64), None, last + 1);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(0, past), "through the next tick's sample; the pass's end still leaves out what is on it");
    let got = played(&tempo, &built);
    assert_eq!(
        (spans(&got, 60), spans(&got, 62), ccs(&got, 7), ccs(&got, 8), ccs(&got, 9)),
        (vec![(last, past)], vec![], vec![last], vec![], vec![])
    );
    let (notes, ctrls) = content(&built[0]);
    assert_eq!(notes.iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(60, tick)]);
    assert_eq!(ctrls, vec![(tick, 7)]);
}

#[test]
fn one_sample_past_the_end_of_a_pass_started_in_the_pre_count_zone_is_not_placed() {
    let (tempo, sr) = tempo();
    let c = Cut { count_in: Some(24_000), ..cut(-24_000, 29_936) };
    let events = [on(-12_000, 59), off(-6_000, 59), on(30_000, 60), cc(30_000, 5), on(30_001, 61), cc(30_001, 6)];
    let (built, _) = build_laps(&tempo, sr, &events, &c, None, 30_001);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(-48_000, 6_025));
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 60), spans(&got, 61), ccs(&got, 5), ccs(&got, 6)), (vec![(6_000, 6_025)], vec![], vec![6_000], vec![]));
    let (notes, ctrls) = content(&built[0]);
    assert_eq!(notes.iter().map(|n| n.0).collect::<Vec<_>>(), vec![59, 60]);
    assert_eq!(ctrls.iter().map(|c| c.1).collect::<Vec<_>>(), vec![5]);
}

/// Loop recording and transport wraps: the pass ends 12,001 samples into its second lap. The
/// event on its last sample is the second lap's; the one on the end is not placed, and no third
/// lap opens for it.
#[test]
fn one_sample_past_the_end_of_a_looped_pass_is_not_placed() {
    let (tempo, sr) = tempo();
    let lap = Range::new(96_000, 144_000);
    let end = 60_001;
    let events = [on(1_000, 48), off(2_000, 48), cc(60_000, 1), on(60_000, 60), cc(60_001, 2), on(60_001, 62), cc(96_000, 3)];
    for pass in [Some(48_000), None] {
        let c = Cut { start: 96_000, pass, punch: None, stop: 0, count_in: Some(0) };
        let (built, _) = build_laps(&tempo, sr, &events, &c, Some(lap), end);
        assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, lap), (1, lap)], "{pass:?}");
        let (notes, ctrls) = content(&built[1]);
        assert_eq!(notes.iter().map(|n| (n.0, n.1)).collect::<Vec<_>>(), vec![(60, TICKS_PER_QUARTER / 2)], "{pass:?}");
        assert_eq!(ctrls, vec![(TICKS_PER_QUARTER / 2, 1)], "{pass:?}");
    }
}

/// The capture of the host's Stop-ingress case (`host/stop_ingress_tests.rs` (a) and (b) in
/// transit-ui-studio): note 60 played and released, then the note-on of 64 offered after the
/// Stop's submission and captured by a block that ran before the Stop applied, at 5,760, past the
/// position the host finalized from (Stop at 5,120 here). The host's pass end is the furthest of
/// Stop and the last captured event plus one (ADR 0026 amendment, item 3): 5,761. A captured event
/// is the pass's (the revoked note 62 of case (a) never reaches the capture), so 64 is placed, held
/// to where the recording ended: one sample, one tick; and the clip runs through its next tick,
/// 5,775, so it plays (ruling N-1 (a)).
const INGRESS: [(Samples, u8, bool); 3] = [(640, 60, true), (3_200, 60, false), (5_760, 64, true)];
const INGRESS_STOP: Samples = 5_120;

fn ingress(extra: &[RecEvent]) -> Vec<RecEvent> {
    let mut events: Vec<RecEvent> = INGRESS.iter().map(|&(o, p, down)| if down { on(o, p) } else { off(o, p) }).collect();
    events.extend_from_slice(extra);
    events.sort_by_key(|e| e.offset);
    events
}

#[test]
fn a_note_captured_after_the_stop_position_and_before_the_stop_applied_is_placed() {
    let (tempo, sr) = tempo();
    let (built, _) = build_laps(&tempo, sr, &ingress(&[]), &cut(0, INGRESS_STOP), None, 5_761);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(0, 5_775), "the clip runs through the last attack's next tick");
    assert_eq!(content(&built[0]).0, vec![(60, 26, 102), (64, 230, 1)]);
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 60), spans(&got, 64)), (vec![(650, 3_200)], vec![(5_750, 5_775)]), "{got:?}");
}

/// Stop does not cut what was captured after the Stop position: an attack after it and before the
/// last event is placed, on the base as with the fix; only the last event was ever left out (A2-F4).
#[test]
fn an_attack_after_the_stop_position_and_before_the_last_event_is_placed() {
    let (tempo, sr) = tempo();
    let (built, _) = build_laps(&tempo, sr, &ingress(&[on(5_700, 63)]), &cut(0, INGRESS_STOP), None, 5_761);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(0, 5_775));
    assert_eq!(content(&built[0]).0, vec![(60, 26, 102), (63, 228, 2), (64, 230, 1)]);
    // 63 is held to where the recording ended (5,761, tick 230), not to the extent.
    let got = played(&tempo, &built);
    assert_eq!((spans(&got, 63), spans(&got, 64)), (vec![(5_700, 5_750)], vec![(5_750, 5_775)]), "{got:?}");
}

/// The boundary at a Stop that left the position behind the capture: with the pass's end at
/// 5,761, the event one sample before the last (5,759) and the last (5,760) are placed, one on the
/// end (5,761) and one past it (5,762) are not. The same boundary as the natural end's tests above:
/// the builder sees one end whatever ended the pass.
#[test]
fn at_a_stop_behind_the_capture_the_last_sample_is_kept_and_the_end_and_past_it_are_not() {
    let (tempo, sr) = tempo();
    let extra = [cc(5_759, 1), cc(5_760, 2), cc(5_761, 3), cc(5_762, 4), on(5_761, 70), on(5_762, 71)];
    let (built, _) = build_laps(&tempo, sr, &ingress(&extra), &cut(0, INGRESS_STOP), None, 5_761);
    assert_eq!(built.len(), 1);
    // The clip covers 5,761 and 5,762 to play the last tick; they are still not the pass's.
    assert_eq!(built[0].range, Range::new(0, 5_775));
    let (notes, ctrls) = content(&built[0]);
    assert_eq!(notes, vec![(60, 26, 102), (64, 230, 1)]);
    assert_eq!(ctrls, vec![(230, 1), (230, 2)]);
    let got = played(&tempo, &built);
    assert_eq!(
        (spans(&got, 70), spans(&got, 71), ccs(&got, 1), ccs(&got, 2), ccs(&got, 3), ccs(&got, 4)),
        (vec![], vec![], vec![5_750], vec![5_750], vec![], vec![])
    );
}

/// The reference model: an event belongs to the pass exactly when its offset is before the pass's
/// end. Each controller, each note played and released on one sample and each note still held is
/// placed exactly once, in the lap (laps of 48,000 when looped) and at the tick its offset gives;
/// nothing from the end on is placed. Unlooped, each also plays, once, on its tick. Looped, an event
/// whose tick rounds onto its lap's end is one tick early (the decided fixed-boundary rule).
mod reference {
    use super::*;
    use proptest::prelude::*;

    #[derive(Debug, Clone, Copy)]
    enum Kind {
        Controller,
        Hit,
        Held,
    }

    fn kind() -> impl Strategy<Value = Kind> {
        prop_oneof![Just(Kind::Controller), Just(Kind::Hit), Just(Kind::Held)]
    }

    const LEN: Samples = 48_000;

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, .. ProptestConfig::default() })]
        #[test]
        fn every_event_before_the_pass_end_is_placed_exactly_once(
            start in -96_000i64..96_000,
            looped in any::<bool>(),
            end in 1i64..150_000,
            stop_back in 0i64..200,
            near in proptest::collection::vec((-3i64..3, kind()), 0..6),
            far in proptest::collection::vec((0i64..160_000, kind()), 0..24),
        ) {
            let (tempo, sr) = tempo();
            // Offsets anywhere, and some on and around the pass's end and the lap seams.
            let offsets: Vec<(Samples, Kind)> =
                near.iter().map(|&(d, k)| ((end + d).max(0), k)).chain(near.iter().map(|&(d, k)| ((LEN + d).max(0), k))).chain(far).collect();
            let mut events = Vec::new();
            for (i, &(offset, k)) in offsets.iter().enumerate() {
                let id = u8::try_from(i).unwrap();
                match k {
                    Kind::Controller => events.push(cc(offset, id)),
                    Kind::Hit => events.extend([on(offset, id), off(offset, id)]),
                    Kind::Held => events.push(on(offset, id)),
                }
            }
            let pass = looped.then_some(LEN);
            let c = Cut { start, pass, punch: None, stop: (end - stop_back).max(0), count_in: Some(0) };
            let (built, _) = build_laps(&tempo, sr, &events, &c, None, end);
            let base = tempo.samples_to_ticks(start, sr);
            for (i, &(offset, k)) in offsets.iter().enumerate() {
                let id = u8::try_from(i).unwrap();
                let lap = if looped { offset / LEN } else { 0 };
                // A looped lap's end is a fixed boundary: an event whose tick rounds onto the lap's
                // grid end is stored one tick early (ADR 0026 amendment 2026-12-13, decided).
                let tick = tempo.samples_to_ticks(start + offset - lap * LEN, sr);
                let grid_end = tempo.tick_to_samples(tempo.samples_to_ticks(start + LEN, sr), sr).min(start + LEN);
                let tick = if looped && tempo.tick_to_samples(tick, sr) >= grid_end { tick - 1 } else { tick };
                let expected = (usize::try_from(lap).unwrap(), tick - base);
                match k {
                    Kind::Controller => {
                        let found: Vec<(usize, i64)> = built
                            .iter()
                            .flat_map(|b| b.sequence.ctrls.iter().filter(|c| c.value == i32::from(id)).map(move |c| (b.pass, c.tick)))
                            .collect();
                        let want = if offset < end { vec![expected] } else { Vec::new() };
                        prop_assert_eq!(found, want, "controller {} at {}", i, offset);
                    }
                    Kind::Hit | Kind::Held => {
                        let found: Vec<(usize, i64, i64)> = built
                            .iter()
                            .flat_map(|b| b.sequence.notes.iter().filter(|n| n.pitch == id).map(move |n| (b.pass, n.start, n.length)))
                            .collect();
                        if offset >= end {
                            prop_assert!(found.is_empty(), "note {} at {} past the end {}: {:?}", i, offset, end, found);
                            continue;
                        }
                        // A held note resumes at zero in each later lap; its attack is placed once.
                        let attacks: Vec<(usize, i64)> =
                            found.iter().filter(|f| f.0 <= expected.0).map(|f| (f.0, f.1)).collect();
                        prop_assert_eq!(attacks, vec![expected], "note {} at {}", i, offset);
                        prop_assert!(found.iter().all(|f| f.2 >= 1), "note {} at {}: {:?}", i, offset, found);
                        if matches!(k, Kind::Hit) || !looped {
                            prop_assert_eq!(found.len(), 1, "note {} at {}", i, offset);
                        }
                    }
                }
            }
            // An unlooped take PLAYS every event that is the pass's (ruling N-1 (a)): each attack and
            // controller is sent on its tick's sample, nothing from the end on is sent.
            if !looped {
                let got = played(&tempo, &built);
                for (i, &(offset, k)) in offsets.iter().enumerate() {
                    let id = u8::try_from(i).unwrap();
                    let at = tempo.tick_to_samples(tempo.samples_to_ticks(start + offset, sr), sr);
                    let sent: Vec<Samples> = match k {
                        Kind::Controller => ccs(&got, id),
                        Kind::Hit | Kind::Held => spans(&got, id).iter().map(|s| s.0).collect(),
                    };
                    let want = if offset < end { vec![at] } else { Vec::new() };
                    prop_assert_eq!(sent, want, "{:?} {} at {} (end {}): played {:?}", k, i, offset, end, got);
                }
            }
        }
    }
}
