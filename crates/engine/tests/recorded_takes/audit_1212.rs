//! Reproductions by test of findings from the static audit of 2026-12-12 (commit audited
//! fe652270). Each test asserts the correct behavior; one that fails today because the finding is
//! real is ignored with the audit id until the fix lands.
#![allow(clippy::unwrap_used)]

use serde_json::json;
use transit_engine::Engine;
use transit_engine::io::Recording;
use transit_engine::midi_take::{Msg, RecEvent, place_midi_recording_wrapping};
use transit_model::{ClipContent, TrackId};
use transit_time::Samples;

fn midi_engine() -> (Engine, TrackId) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi"})).unwrap();
    let t = e.session().tracks[0].id;
    (e, t)
}

/// A non-looping pass latched at session sample zero, no punch, no count-in, its end `end`.
fn plan(end: Samples) -> Recording {
    Recording {
        start: 0,
        pass: None,
        punch: None,
        rate: 48_000,
        takes: Vec::new(),
        midi_journal: None,
        midi_placed: false,
        cycle: None,
        end: Some(end),
        count_in: None,
        pass_id: None,
        punch_in: false,
        press: None,
        press_format: false,
        latch_id: None,
        midi_expected: false,
        midi_tracks: Vec::new(),
        unplaced: None,
        followed: None,
    }
}

/// Every note (pitch, start tick) and controller count on `t`, over all its MIDI clips.
fn placed(e: &Engine, t: TrackId) -> (Vec<u8>, usize) {
    let mut notes = Vec::new();
    let mut ctrls = 0;
    for c in e.session().track(t).unwrap().clips() {
        if let ClipContent::Midi { sequence } = &c.content {
            notes.extend(sequence.notes.iter().map(|n| n.pitch));
            ctrls += sequence.ctrls.len();
        }
    }
    (notes, ctrls)
}

/// Where `t` sends a note-on or a controller (status, data 1) in the first two seconds, through the
/// external-MIDI schedule playback uses (ADR 0052 decision 17's clip edges applied).
fn sent(e: &Engine, t: TrackId) -> Vec<(Samples, u8, u8)> {
    let mut s = e.session().clone();
    s.track_mut(t).unwrap().midi_output = transit_model::MidiOutput::External {
        port: transit_model::MidiOutPort::default(),
        channel: transit_model::MidiOutChannel::AsRecorded,
        offset_ms: 0.0,
    };
    let mut got = Vec::new();
    for pos in (0..96_000).step_by(512) {
        transit_mix::external_midi_events(&s, s.track(t).unwrap(), pos, 512, false, |m| {
            let b = m.message();
            if (b[0] & 0xF0 == 0x90 && b[2] > 0) || b[0] & 0xF0 == 0xB0 {
                got.push((pos + i64::try_from(m.offset).unwrap(), b[0] & 0xF0, b[1]));
            }
        });
    }
    got
}

// Audit 2026-12-12 A2-F4. A non-looping MIDI pass whose only event is stamped at offset 48,000
// (a live event 128 frames ahead of the consumed clock), finalized with the consumed endpoint
// 47,936 and the pass end the host computes from the event (48,001). The captured attack, or a
// controller in its place, is the user's and must be placed, and must play (ruling N-1: the clip runs
// through its next tick, 48,025); the same with the consumed endpoint exactly 48,000.
#[test]
fn a_last_event_stamped_at_the_pass_end_is_placed() {
    let mut lost = Vec::new();
    for stop in [47_936, 48_000] {
        for (what, msg) in [("note-on", Msg::NoteOn { pitch: 60, velocity: 100 }), ("controller", Msg::Cc { cc: 1, value: 64 })] {
            let (mut e, t) = midi_engine();
            let events = [RecEvent { track: t, channel: 0, offset: 48_000, tempo_shift: 0, msg }];
            let ids = place_midi_recording_wrapping(&mut e, &plan(48_001), &events, stop, None);
            let (notes, ctrls) = placed(&e, t);
            eprintln!("A2-F4 observed: stop {stop}, {what}: clips {}, notes {notes:?}, controllers {ctrls}", ids.len());
            let kept = match msg {
                Msg::NoteOn { .. } => notes == vec![60] && sent(&e, t) == vec![(48_000, 0x90, 60)],
                _ => ctrls == 1 && sent(&e, t) == vec![(48_000, 0xB0, 1)],
            };
            let end = e.session().track(t).unwrap().clips().iter().map(transit_model::Clip::end).max();
            if ids.len() != 1 || !kept || end != Some(48_025) {
                lost.push(format!("stop {stop}, {what}"));
            }
        }
    }
    assert!(lost.is_empty(), "the event at the pass end was not placed, or does not play: {lost:?}");
}

/// The control for the A2-F4 reproduction: the same lone note-on or controller one sample before
/// the consumed endpoint is placed, so the fixture places what it is given.
#[test]
fn a_last_event_before_the_consumed_endpoint_is_placed() {
    for msg in [Msg::NoteOn { pitch: 60, velocity: 100 }, Msg::Cc { cc: 1, value: 64 }] {
        let (mut e, t) = midi_engine();
        let events = [RecEvent { track: t, channel: 0, offset: 47_935, tempo_shift: 0, msg }];
        let ids = place_midi_recording_wrapping(&mut e, &plan(47_936), &events, 47_936, None);
        let (notes, ctrls) = placed(&e, t);
        assert_eq!((ids.len(), notes.len() + ctrls), (1, 1), "{msg:?}");
    }
}

// Audit 2026-12-12 A1-F2. Cycle [0, 51,200) at 48 kHz, 120 BPM. Record admission observed the
// playhead at the cycle start and planned whole laps (`pass` = 51,200), but the punch applied
// one 512-frame block later: the plan's start is the applied latch, 512. A note at capture offsets
// 50,988 to 51,088 was played 300 samples after the actual wrap; the pass ran 64,000 samples. The
// first lap must end at the cycle end (51,200), the second start at 0, and the note be placed on
// lap 1 at sample 300. The report's synthetic plan; how the host reaches it is not exercised.
#[test]
#[ignore = "audit 2026-12-12 A1-F2: reproduces a defect; unignore with the fix"]
fn a_whole_lap_plan_latched_after_the_cycle_start_cuts_its_laps_at_the_actual_wraps() {
    let (mut e, t) = midi_engine();
    let wrap = transit_time::Range::new(0, 51_200);
    let plan = Recording { start: 512, pass: Some(51_200), cycle: Some(wrap), ..plan(64_000) };
    let laps = transit_engine::take_laps::laps(512, Some(51_200), Some(wrap), 0, 51_088, 64_000).unwrap();
    let cut: Vec<(Samples, Samples, Samples, Samples)> =
        laps.laps.iter().map(|l| (l.window.start, l.window.end, l.range.start, l.range.end)).collect();
    let on = RecEvent { track: t, channel: 0, offset: 50_988, tempo_shift: 0, msg: Msg::NoteOn { pitch: 60, velocity: 100 } };
    let off = RecEvent { track: t, channel: 0, offset: 51_088, tempo_shift: 0, msg: Msg::NoteOff { pitch: 60, velocity: 0 } };
    let ids = place_midi_recording_wrapping(&mut e, &plan, &[on, off], 64_000, Some(wrap));
    let s = e.session();
    let mut at = Vec::new();
    for c in s.track(t).unwrap().playlists.iter().flat_map(|p| p.clips.iter()).filter(|c| ids.contains(&c.id)) {
        if let ClipContent::Midi { sequence } = &c.content {
            let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
            at.extend(sequence.notes.iter().map(|n| (c.start, c.end(), s.tempo.tick_to_samples(base + n.start, s.sample_rate))));
        }
    }
    eprintln!("A1-F2 observed: laps (window start, end, range start, end) {cut:?}; the note's clip and sample {at:?}");
    assert_eq!((cut[0].2, cut[0].3), (512, 51_200), "the first lap ends at the cycle end");
    assert_eq!(cut[1].2, 0, "the second lap starts at the cycle start");
    assert_eq!(at.iter().map(|a| a.2).collect::<Vec<_>>(), vec![300], "the note on lap 1 at sample 300");
}
