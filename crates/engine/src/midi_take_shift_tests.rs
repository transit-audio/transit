//! ADR 0073 rule 3.5 at the unit level (step S1): MIDI events placed at `o - s` with what is kept,
//! dropped or a pickup decided on `o` unshifted. The shifts are injected here only; every pass
//! records with shift 0 until activation.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::take_placement::TrackShift;

const T: TrackId = TrackId(1);

// The default session: 120 bpm at 48 kHz, so a tick is 25 samples (a quarter, 24,000, is 960).
fn ev(offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift: 0, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOff { pitch, velocity: 0 })
}
/// [`build_takes`] with no session and each track's shift, as [`build_laps`] returns it.
fn build_shifted(
    tempo: &TempoMap,
    sr: SampleRate,
    events: &[RecEvent],
    cut: &Cut,
    wrap: Option<Range>,
    end: Samples,
    shifts: Shifts<'_>,
    press: &[(TrackId, Vec<crate::take_placement::LeadPiece>)],
) -> (Vec<Built>, i64) {
    let (built, merged, _) = build_takes(tempo, sr, events, cut, wrap, end, None, shifts, press);
    (built.into_iter().map(|(b, _)| b).collect(), merged)
}
fn tempo() -> (TempoMap, SampleRate) {
    let s = transit_model::Session::default();
    (s.tempo.clone(), s.sample_rate)
}
fn cut(start: Samples, stop: Samples, count_in: Samples) -> Cut {
    Cut { start, pass: None, punch: None, stop, count_in: Some(count_in) }
}
fn build_with(events: &[RecEvent], cut: &Cut, wrap: Option<Range>, shift: Samples) -> Vec<Built> {
    let (tempo, sr) = tempo();
    let shifts = [TrackShift { track: T, shift }];
    build_shifted(&tempo, sr, events, cut, wrap, events_end(events, cut.stop), Shifts(&shifts), &[]).0
}
fn notes(b: &Built) -> Vec<(u8, i64, i64)> {
    b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect()
}

/// The record's example: with a shift of 2,400, a note at `o` = 1,400 is placed at -1,000, before
/// the clip's start: kept as hidden lead, never dropped; the clip starts at the latch and a later
/// note lands 2,400 early. Negative control: classifying on `o - s` (the bounds on placed
/// offsets: `taken` over the shifted events) drops the note at 1,400.
#[test]
fn an_event_inside_the_shift_is_kept_as_hidden_lead() {
    let events = [on(1_400, 60), off(1_900, 60), on(10_000, 64), off(12_000, 64)];
    let built = build_with(&events, &cut(96_000, 48_000, 0), None, 2_400);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range, Range::new(96_000, 96_000 + 48_000 - 2_400), "from the latch to Stop where heard");
    // -1,000 samples is -40 ticks, 500 samples 20 ticks; 7,600 is tick 304, 2,000 is 80 ticks.
    assert_eq!(notes(&built[0]), vec![(60, -40, 20), (64, 304, 80)]);
}

/// A note played across the latch inside the shift starts hidden and sounds from the clip's
/// start, as a note held across a start trim does; a controller inside the shift is hidden at its
/// placed tick. Negative control: dropping the hidden notes (`hidden` without note pairing) loses
/// pitch 62.
#[test]
fn a_note_held_from_inside_the_shift_across_the_latch_is_kept() {
    let cc = ev(2_000, Msg::Cc { cc: 1, value: 50 });
    let events = [on(1_400, 62), cc, off(4_400, 62)];
    let built = build_with(&events, &cut(96_000, 48_000, 0), None, 2_400);
    assert_eq!(notes(&built[0]), vec![(62, -40, 120)], "from -1,000 to 2,000 since the latch");
    let ctrls: Vec<i64> = built[0].sequence.ctrls.iter().map(|c| c.tick).collect();
    assert_eq!(ctrls, vec![-16], "the controller at -400 samples, hidden");
}

/// With a pickup the first stretch opens to the count-in start where it is placed, and the events
/// inside the shift are visible: a pickup at `o` = -100 lands 2,400 earlier. Negative control:
/// the lead left at the unshifted count-in start puts the clip's start 2,400 late.
#[test]
fn a_pickup_opens_the_clip_to_the_count_in_start_where_heard() {
    let events = [on(-100, 60), off(500, 60), on(1_000, 64), off(2_000, 64)];
    let built = build_with(&events, &cut(96_000, 24_000, 24_000), None, 2_400);
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].range.start, 96_000 - 24_000 - 2_400);
    // Ticks from the clip's start at 69,600: the pickup at 93,500 (956 ticks), the next at 94,600.
    assert_eq!(notes(&built[0]), vec![(60, 956, 24), (64, 1_000, 40)]);
}

/// Laps where heard: a loop recording of 48,000-sample laps; a note played 1,000 after the second
/// lap's start in device time is heard 2,400 earlier, in the first lap, near its end. Negative
/// control: shift 0 puts it in the second lap at 1,000.
#[test]
fn midi_laps_are_cut_where_heard() {
    let c = Cut { pass: Some(48_000), ..cut(96_000, 0, 0) };
    let events = [on(49_000, 60), off(49_200, 60)];
    let shifted = build_with(&events, &c, None, 2_400);
    assert_eq!(shifted.iter().map(|b| b.pass).collect::<Vec<_>>(), vec![0]);
    assert_eq!(notes(&shifted[0]), vec![(60, 46_600 / 25, 8)]);
    let today = build_with(&events, &c, None, 0);
    assert_eq!(today.iter().map(|b| (b.pass, notes(b))).collect::<Vec<_>>(), vec![(1, vec![(60, 40, 8)])]);
}

/// A shift of 0, written in the header or not, builds exactly what the base (b28e7d87, before S1)
/// built, pinned as literals the base printed for these four passes (its `build_wrapping`, run on a
/// `git archive` copy): a count-in pickup, a hidden count-in controller, a punch and a wrapped
/// pass. Negative control: `before` clamping its sample to the clip's start puts the hidden
/// count-in controller at tick -1, not the base's -12.
#[test]
fn a_written_zero_shift_builds_as_the_base() {
    let (tempo, sr) = tempo();
    let cc = ev(-300, Msg::Cc { cc: 64, value: 127 });
    let passes = [
        (vec![on(-100, 60), off(500, 60), on(30_000, 62), off(31_000, 62)], cut(96_000, 48_000, 24_000), None),
        (vec![cc, on(1_000, 60), off(2_000, 60)], cut(96_000, 48_000, 24_000), None),
        (
            vec![on(-50, 60), on(10_000, 61), off(20_000, 61), off(30_000, 60)],
            Cut { punch: Some(Range::new(100_000, 130_000)), ..cut(96_000, 48_000, 0) },
            None,
        ),
        (vec![on(40_000, 60), off(60_000, 60), on(100_000, 62)], cut(72_000, 120_000, 0), Some(Range::new(48_000, 96_000))),
    ];
    type Seen = (usize, i64, i64, Vec<(u8, i64, i64)>, Vec<(i64, i32)>);
    // The base's output, pass by pass: (lap, range start, range end, notes, controllers).
    let base: [Vec<Seen>; 4] = [
        vec![(0, 72_000, 144_000, vec![(60, 956, 24), (62, 2_160, 40)], vec![])],
        vec![(0, 96_000, 144_000, vec![(60, 40, 40)], vec![(-12, 127)])],
        vec![(0, 100_000, 130_000, vec![(61, 240, 400)], vec![])],
        vec![(1, 48_000, 96_000, vec![(60, 640, 800)], vec![]), (2, 48_000, 96_000, vec![(62, 1_120, 800)], vec![])],
    ];
    let seen = |built: Vec<Built>| -> Vec<Seen> {
        built
            .into_iter()
            .map(|b| {
                let notes = b.sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
                let ctrls = b.sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect();
                (b.pass, b.range.start, b.range.end, notes, ctrls)
            })
            .collect()
    };
    for ((events, c, wrap), want) in passes.into_iter().zip(base) {
        let end = events_end(&events, c.stop);
        let written = [TrackShift { track: T, shift: 0 }];
        assert_eq!(seen(build_shifted(&tempo, sr, &events, &c, wrap, end, Shifts(&written), &[]).0), want, "written zero {c:?}");
        assert_eq!(seen(build_shifted(&tempo, sr, &events, &c, wrap, end, Shifts::default(), &[]).0), want, "no shifts {c:?}");
    }
}

/// ADR 0073 rule 3.3 (the author's ruling N7): "The same holds for a MIDI pass whose events all lie
/// in its lead": with a shift of 2,400 and every event at `o` < 2,400, the pass is a visible clip
/// starting at its first event where it was played (here 96,000 - 2,400 + 400 = 94,000), its notes
/// from tick 0, not an empty pass. Negative control: today's `shifted` hides every such event and
/// the pass builds no clip with a note.
#[test]
fn a_midi_pass_wholly_in_its_lead_is_a_visible_clip_where_it_was_played() {
    let events = [on(400, 60), off(900, 60), on(1_400, 62), off(1_900, 62)];
    let built = build_with(&events, &cut(96_000, 2_000, 0), None, 2_400);
    let with_notes: Vec<&Built> = built.iter().filter(|b| !b.sequence.notes.is_empty()).collect();
    assert_eq!(with_notes.len(), 1, "one clip holds the pass");
    assert_eq!(with_notes[0].range.start, 94_000);
    // 500 samples are 20 ticks; the second note 1,000 samples (40 ticks) after the first.
    assert_eq!(notes(with_notes[0]), vec![(60, 0, 20), (62, 40, 20)]);
}

/// The same through Stop's `place_pass`, where a pass is dropped when it prepares empty: every event
/// of the pass inside its 2,400 shift and Stop 2,000 after the latch (before the shift ends). The
/// pass is a visible MIDI clip at 94,000 with its note at tick 0, and the status line says it once.
/// Negative control: today's emptiness drops the pass (no MIDI clip).
#[test]
fn a_midi_pass_wholly_in_its_lead_is_placed_by_stop_and_said() {
    let mut e = crate::Engine::default();
    let t = TrackId(e.execute("track.new", &serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap());
    let at = |offset, msg| RecEvent { track: t, channel: 0, offset, tempo_shift: 0, msg };
    let events = [at(400, Msg::NoteOn { pitch: 60, velocity: 90 }), at(900, Msg::NoteOff { pitch: 60, velocity: 0 })];
    let plan = crate::io::Recording { count_in: Some(0), ..crate::io::Recording::new(96_000) };
    let shifts = [TrackShift { track: t, shift: 2_400 }];
    let midi = crate::io::MidiPass { shifts: Shifts(&shifts), plan: &plan, events: &events, stop: 2_000, wrap: None, held: &[] };
    let mark = e.message_pushes();
    let placed = crate::io::place_pass(&mut e, &plan, Vec::new(), false, Some(midi));
    let crate::io::MidiOutcome::Placed(ids) = &placed.midi else { panic!("{:?} {:?}", placed.midi, e.messages_since(mark)) };
    assert_eq!(ids.len(), 1);
    let clip = e.session().find_clip(ids[0]).unwrap().1.clone();
    let transit_model::ClipContent::Midi { sequence } = &clip.content else { panic!("midi") };
    assert_eq!(clip.start, 94_000);
    assert_eq!(sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>(), vec![(60, 0, 20)]);
    let where_ = e.session().format_position(94_000, e.session().edit.main_counter);
    let said: Vec<&String> = e.messages_since(mark).iter().filter(|m| m.contains("of material placed before the record start")).collect();
    assert_eq!(said, [&format!("The take on Keys contains only 0.01 s of material placed before the record start. It was kept at {where_}.")]);
}

/// The review's case (a) of the pass end (R1 finding 1): the end counts as captured, so an event
/// captured at the end (here 5,000) is not the pass's even though its shifted position (2,600) lies
/// inside it: membership is a capture fact. The note before it is placed at 600 since the latch.
/// Negative control: the filter after `shifted` (on placed offsets) admits pitch 62.
#[test]
fn boundary_a_an_event_captured_at_the_end_is_left_out_though_placed_inside_it() {
    let (tempo, sr) = tempo();
    let events = [on(3_000, 60), off(4_000, 60), on(5_000, 62), off(5_500, 62)];
    let shifts = [TrackShift { track: T, shift: 2_400 }];
    let built = build_shifted(&tempo, sr, &events, &cut(96_000, 5_000, 0), None, 5_000, Shifts(&shifts), &[]).0;
    assert_eq!(built.len(), 1);
    assert_eq!(notes(&built[0]), vec![(60, 24, 40)], "600 to 1,600 since the latch; nothing of pitch 62");
}

/// The laps of a cycle pass end where the track's Stop is placed (R1 finding 1, the laps): over the
/// loop 48,000 to 96,000, latched at its start, a shift of 2,400 places Stop (97,000 captured) at
/// 94,600, before the wrap, so the pass has two laps and the note still held at Stop (on at 60,000,
/// placed 57,600) is not carried into a third. Each lap's extent is asserted: both lie over the
/// loop. At no shift the same pass ran past the wrap and has three laps. Negative control: laps cut
/// through the end as captured (no `- s`) give a third lap holding pitch 62.
#[test]
fn a_shifted_cycle_pass_has_its_laps_through_its_placed_end() {
    let w = Range::new(48_000, 96_000);
    let events = [on(3_000, 60), off(5_000, 60), on(60_000, 62)];
    let c = cut(48_000, 97_000, 0);
    let laps = |built: &[Built]| built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>();
    let shifted = build_with(&events, &c, Some(w), 2_400);
    assert_eq!(laps(&shifted), vec![(0, w), (1, w)], "two laps over the loop");
    // 600 to 2,600 since the latch; pitch 62 from 57,600 (tick 384) to the lap's end (96,000).
    assert_eq!(notes(&shifted[0]), vec![(60, 24, 80)]);
    assert_eq!(notes(&shifted[1]), vec![(62, 384, 1_536)]);
    let today = build_with(&events, &c, Some(w), 0);
    assert_eq!(laps(&today), vec![(0, w), (1, w), (2, w)], "no shift: Stop past the wrap");
}

/// The lead-only line (ADR 0073 rule 3.3, N7) at the pass end (R2 T2): it is decided on the events
/// the pass keeps, those before its end as captured, as `build_takes` decides. A late event at the
/// end, past the shift, no longer hides the line (a: two notes' worth at -2,000, 500 long), and an
/// event past the end inside the shift no longer widens it (b: 1,000 long, not 2,000). Negative
/// control: `lead_only` without the filter says nothing for (a) and 2,000 for (b).
#[test]
fn the_lead_only_line_counts_only_the_events_before_the_pass_end() {
    let (c, shifts) = (cut(96_000, 5_000, 0), |shift| [TrackShift { track: T, shift }]);
    let late = [on(400, 60), off(900, 60), on(5_000, 62)];
    assert_eq!(lead_only(&late, &c, Shifts(&shifts(2_400)), 5_000), vec![(T, -2_000, 500)], "(a) the line is said");
    let inside = [on(1_000, 60), off(2_000, 60), on(3_000, 62)];
    assert_eq!(lead_only(&inside, &c, Shifts(&shifts(5_000)), 2_500), vec![(T, -4_000, 1_000)], "(b) its span");
}

/// Round 3's L3 (ADR 0069 section 4.3, S2, at a nonzero shift): a punch-in's entry state is what
/// was PLAYED before the edge as placed. A controller at `o` = 2,000 inside a 2,400 shift is placed
/// at -400, before the latch: it is the state the take enters with, written at the clip's first
/// tick (beside its own hidden event at -16). Control: comparing the captured offset with the
/// placed edge (`o < edge − start`) leaves it out of the entry state.
#[test]
fn a_controller_placed_before_a_punch_in_inside_the_shift_is_its_entry_state() {
    let cc = ev(2_000, Msg::Cc { cc: 1, value: 50 });
    let events = [cc, on(10_000, 64), off(12_000, 64)];
    let mut built = build_with(&events, &cut(96_000, 48_000, 0), None, 2_400);
    let plan = crate::io::Recording { count_in: Some(0), punch_in: true, ..crate::io::Recording::new(96_000) };
    let shifts = [TrackShift { track: T, shift: 2_400 }];
    crate::punch_edges::entry(&mut built, &plan, &events, &[], Shifts(&shifts));
    let ctrls: Vec<(i64, i32)> = built[0].sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect();
    assert_eq!(ctrls, vec![(-16, 50), (0, 50)], "the hidden event and the entry state at the clip's start");
    // Unshifted, the same controller at 2,000 is after the latch: no entry state.
    let mut plain = build_with(&events, &cut(96_000, 48_000, 0), None, 0);
    crate::punch_edges::entry(&mut plain, &plan, &events, &[], Shifts(&[TrackShift { track: T, shift: 0 }]));
    let ctrls: Vec<(i64, i32)> = plain[0].sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect();
    assert_eq!(ctrls, vec![(80, 50)], "unshifted: played after the latch, no entry state");
}
