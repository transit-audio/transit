//! ADR 0073 rule 3.13 on the MIDI side: a punch's press-lead events before the latch are kept and
//! visible, placed through the lead's pieces; a piece in the lap before a wrap is a take of its
//! own numbered before lap 0's, the same numbering the audio take of the pass gets (ruling 5).
#![allow(clippy::unwrap_used)]

use super::*;
use crate::take_placement::{LeadPiece, PassPress};

const T: TrackId = TrackId(1);

fn on(offset: Samples, pitch: u8) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift: 0, msg: Msg::NoteOn { pitch, velocity: 90 } }
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift: 0, msg: Msg::NoteOff { pitch, velocity: 0 } }
}

/// Each built clip as (pass, range start, range end, note starts on the timeline).
fn built(events: &[RecEvent], cut: &Cut, wrap: Option<Range>, press: &[LeadPiece]) -> Vec<(usize, Samples, Samples, Vec<Samples>)> {
    let s = transit_model::Session::default();
    let end = events_end(events, cut.stop);
    let (out, _, _) = build_takes(&s.tempo, s.sample_rate, events, cut, wrap, end, None, Shifts::default(), &[(T, press.to_vec())]);
    out.into_iter()
        .map(|(b, _)| {
            let base = s.tempo.samples_to_ticks(b.range.start, s.sample_rate);
            let starts = b.sequence.notes.iter().map(|n| s.tempo.tick_to_samples(base + n.start, s.sample_rate)).collect();
            (b.pass, b.range.start, b.range.end, starts)
        })
        .collect()
}

fn punch(start: Samples, stop: Samples) -> Cut {
    Cut { start, pass: None, punch: None, stop, count_in: Some(0) }
}

/// Pressed 1,000 samples before the latch at 48,000: a note played 500 before the latch is kept, in
/// a clip that starts at the press. Without the press lead it is dropped (a punch keeps nothing
/// before its latch), the control.
#[test]
fn midi_played_from_the_press_is_kept_and_the_clip_starts_at_the_press() {
    let events = [on(-500, 60), off(500, 60), on(1_000, 62), off(2_000, 62)];
    let press = [LeadPiece { at: 47_000, len: 1_000 }];
    let clips = built(&events, &punch(48_000, 4_800), None, &press);
    assert_eq!(clips.len(), 1, "{clips:?}");
    assert_eq!((clips[0].0, clips[0].1), (0, 47_000), "{clips:?}");
    assert_eq!(clips[0].3, vec![47_500, 49_000], "{clips:?}");
    let without = built(&events, &punch(48_000, 4_800), None, &[]);
    assert_eq!(without[0].3, vec![49_000], "without the press lead the note before the latch is dropped");
}

/// Rule 3.13's wrap, cycle [48,000, 96,000), press at 95,000, latch at 48,100: a note played at
/// 95,200 (lead offset -900) lands in a take of its own at 95,200, numbered before lap 0's; a note
/// at 48,050 (offset -50) is in lap 0's clip, which starts at 48,000; the MIDI passes are numbered
/// exactly as the audio take's laps with the same pieces (`press_lead::visible`).
#[test]
fn a_midi_lead_piece_in_the_lap_before_is_its_own_take_numbered_as_the_audio() {
    let press = [LeadPiece { at: 95_000, len: 1_000 }, LeadPiece { at: 48_000, len: 100 }];
    let events = [on(-900, 60), off(-850, 60), on(-50, 62), off(100, 62), on(48_000, 64), off(48_100, 64)];
    let cut = punch(48_100, 96_000);
    let wrap = Some(Range::new(48_000, 96_000));
    let clips = built(&events, &cut, wrap, &press);
    let lead = clips.iter().find(|c| c.1 == 95_000).expect("a clip for the lap before");
    assert_eq!(lead.3, vec![95_200], "{clips:?}");
    let lap0 = clips.iter().find(|c| c.1 == 48_000 && c.3.contains(&48_050)).expect("lap 0 from the lead's last piece");
    assert!(lead.0 < lap0.0, "the lead's take before lap 0's: {clips:?}");
    // The audio take of the same pass, with the same pieces: the same lap numbers.
    let audio = crate::press_lead::visible(
        vec![
            crate::press_lead::Piece { offset: 1_100, at: 48_100, len: 47_900, lap: 0 },
            crate::press_lead::Piece { offset: 49_000, at: 48_000, len: 48_000, lap: 1 },
        ],
        &press,
        0,
    );
    let audio_lap_at = |at: Samples| audio.iter().find(|p| p.at == at).map(|p| p.lap as usize);
    assert_eq!(audio_lap_at(95_000), Some(lead.0), "the lead's take: audio {audio:?}, MIDI {clips:?}");
    assert_eq!(audio_lap_at(48_000), Some(lap0.0), "lap 0: audio {audio:?}, MIDI {clips:?}");
}

/// Review N5 and the amendment's part 7.3: a pass whose press pieces disagree with the lead length
/// they claim (`PassPress::pieces` gives none) keeps its press events, placed linearly at their
/// own stamps from the earliest of them, and says the timing was estimated; pieces that agree are
/// used as they are, unsaid; without a press nothing before the latch is kept.
#[test]
fn press_pieces_that_disagree_with_their_length_place_the_press_events_linearly_and_say_so() {
    let mut e = crate::Engine::default();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    let events: Vec<RecEvent> =
        [on(-500, 60), off(500, 60), on(1_000, 62), off(2_000, 62)].into_iter().map(|ev| RecEvent { track: t, ..ev }).collect();
    let plan = |press: Option<PassPress>| Recording {
        start: 48_000,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: None,
        count_in: Some(0),
        pass_id: None,
        punch_in: true,
        press,
        latch_id: None,
        press_format: false,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    };
    // Claims 1,000 samples; its pieces total 1,100: not the lead they describe.
    let bad = PassPress {
        pieces: vec![LeadPiece { at: 95_000, len: 1_000 }, LeadPiece { at: 48_000, len: 100 }],
        len: 1_000,
        press_lost: false,
        shifted: Vec::new(),
    };
    assert!(bad.pieces().is_empty(), "disagreeing pieces are not used");
    let mut placed = |press: Option<PassPress>| {
        let prepared = prepare(&mut e, &plan(press), &events, &[], 4_800, None, Shifts::default());
        let starts: Vec<Samples> = prepared.built.iter().map(|b| b.range.start).collect();
        (starts, prepared.said.iter().any(|s| s == crate::take_origin::ESTIMATED))
    };
    assert_eq!(placed(Some(bad)), (vec![47_500], true), "linear from the earliest press event, said");
    assert_eq!(placed(Some(PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }]))), (vec![47_000], false), "agreeing pieces as they are");
    assert_eq!(placed(None), (vec![48_000], false), "no press: a punch keeps nothing before its latch");
}

/// N7 ruling 5 and the amendment's part 7.7: a press whose replay ring lost an eligible event says
/// so once per pass, whatever its timing: alone with agreeing pieces (no "estimated"), beside the
/// estimate with disagreeing ones, each reason once; a press with no loss says nothing of it. The
/// flag survives the plan's serialization, and a plan written before it reads as no loss.
#[test]
fn a_press_that_lost_midi_says_so_once_whatever_its_timing() {
    let mut e = crate::Engine::default();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    let events: Vec<RecEvent> = [on(-500, 60), off(500, 60)].into_iter().map(|ev| RecEvent { track: t, ..ev }).collect();
    let mut said = |press: PassPress| {
        let plan = Recording { start: 48_000, count_in: Some(0), punch_in: true, press: Some(press), ..Recording::new(48_000) };
        let said = prepare(&mut e, &plan, &events, &[], 4_800, None, Shifts::default()).said;
        let count = |text: &str| said.iter().filter(|s| *s == text).count();
        (count(crate::take_origin::PRESS_LOST), count(crate::take_origin::ESTIMATED))
    };
    let good = PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }]);
    let bad = PassPress { pieces: vec![LeadPiece { at: 47_000, len: 900 }], len: 1_000, press_lost: false, shifted: Vec::new() };
    assert_eq!(said(PassPress { press_lost: true, ..good.clone() }), (1, 0), "the loss alone, once; the timing is not estimated");
    assert_eq!(said(PassPress { press_lost: true, ..bad.clone() }), (1, 1), "both reasons, once each");
    assert_eq!(said(good.clone()), (0, 0), "no loss, nothing said");
    assert_eq!(said(bad), (0, 1), "the estimate alone");
    let lost = PassPress { press_lost: true, ..good };
    let back: PassPress = serde_json::from_str(&serde_json::to_string(&lost).unwrap()).unwrap();
    assert_eq!(back, lost, "the loss survives the plan's serialization");
    let older: PassPress = serde_json::from_str(r#"{"pieces":[{"at":47000,"len":1000}],"len":1000}"#).unwrap();
    assert!(!older.press_lost, "a plan written before the flag reads as no loss");
}

/// N7 ruling 3 and rule 4.4's anchor: a press event earlier than the lead's mapped interval (a
/// press interval shorter than what the press retained) is never dropped: the unmapped part runs
/// linearly back from the first mapped frame, and the timing is said to be estimated, once.
#[test]
fn a_press_event_before_the_mapped_interval_is_placed_linearly_before_it() {
    let mut e = crate::Engine::default();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    let events: Vec<RecEvent> = [on(-500, 60), off(500, 60)].into_iter().map(|ev| RecEvent { track: t, ..ev }).collect();
    let press = PassPress::new(vec![LeadPiece { at: 47_800, len: 200 }]);
    let plan = Recording { start: 48_000, count_in: Some(0), punch_in: true, press: Some(press), ..Recording::new(48_000) };
    let prepared = prepare(&mut e, &plan, &events, &[], 4_800, None, Shifts::default());
    let starts: Vec<Samples> = prepared.built.iter().map(|b| b.range.start).collect();
    assert_eq!(starts, vec![47_500], "the clip starts at the earliest press event, 300 before the mapped piece");
    let s = e.session();
    let notes: Vec<Samples> = prepared
        .built
        .iter()
        .flat_map(|b| {
            let base = s.tempo.samples_to_ticks(b.range.start, s.sample_rate);
            b.sequence.notes.iter().map(move |n| s.tempo.tick_to_samples(base + n.start, s.sample_rate)).collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(notes, vec![47_500], "the note is kept where it was played");
    assert_eq!(prepared.said.iter().filter(|m| *m == crate::take_origin::ESTIMATED).count(), 1, "the estimate said once");
}

/// N7 ruling 3: a press note before the latch of a pass with no count-in is press lead, placed,
/// never reported as played before recording began; without a press it still is.
#[test]
fn a_press_note_before_the_latch_is_never_reported_as_played_before_recording_began() {
    let events = [on(-500, 60), off(500, 60)];
    let press = PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }]);
    let plan = Recording { start: 48_000, count_in: Some(0), punch_in: true, press: Some(press), ..Recording::new(48_000) };
    assert_eq!(played_before_count_in(&plan, &events), 0, "a press note is not reported as played before recording began");
    let unpressed = Recording { press: None, ..plan };
    assert_eq!(played_before_count_in(&unpressed, &events), 1, "without a press a note before the latch still is");
}

/// The recording-notice rulings of 2026-12-15: the MIDI side's estimate and its press loss are
/// said of every MIDI track the pass places, each its own outcome with its track (never merged
/// with an audio take's estimate, which has its own track); the log text is unchanged.
#[test]
fn the_midi_sides_estimate_and_loss_are_one_notice_per_midi_track() {
    use crate::recording_notice::{Reason, Said};
    let mut e = crate::Engine::default();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    e.execute("track.new", &serde_json::json!({"kind": "midi"})).unwrap();
    let (a, b) = (e.session().tracks[0].id, e.session().tracks[1].id);
    let events: Vec<RecEvent> = [(a, on(-500, 60)), (a, off(500, 60)), (b, on(-400, 62)), (b, off(600, 62))]
        .into_iter()
        .map(|(track, ev)| RecEvent { track, ..ev })
        .collect();
    let press = PassPress { pieces: vec![LeadPiece { at: 47_000, len: 900 }], len: 1_000, press_lost: true, shifted: Vec::new() };
    let plan = Recording { start: 48_000, count_in: Some(0), punch_in: true, press: Some(press), ..Recording::new(48_000) };
    let prepared = prepare(&mut e, &plan, &events, &[], 4_800, None, Shifts::default());
    let count = |text: &str| prepared.said.iter().filter(|s| *s == text).count();
    assert_eq!((count(crate::take_origin::ESTIMATED), count(crate::take_origin::PRESS_LOST)), (1, 1), "the log, as before");
    let said = |track, reason| Said::new(track, reason);
    assert_eq!(
        prepared.notices(),
        [said(a, Reason::Estimated), said(b, Reason::Estimated), said(a, Reason::MidiPressLost), said(b, Reason::MidiPressLost)]
    );
}
