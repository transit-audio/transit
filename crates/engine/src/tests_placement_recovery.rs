//! ADR 0073 rule 3.12 (step S1): crash recovery reads the same placement fields as completion, so
//! a recovered take lands where Stop would have placed it; and a zero-shift journal written by S1
//! reads back as one without the field, also by a reader that predates it. Nonzero shifts are
//! injected here only.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::io::Take;
use crate::take_placement::{ResolvedPlacement, Shifts, TrackShift};
use serde_json::json;
use transit_model::TrackId;
use transit_time::Samples;

struct Scene {
    dir: transit_test_support::TestDir,
    root: PathBuf,
    e: Engine,
    audio: TrackId,
    midi: TrackId,
    take: PathBuf,
    journal: PathBuf,
}

/// A session with an audio and a MIDI track, a take file of 4,800 frames in the folder it records
/// into, and a journal of one note at `o` = 1,400 and one at 10,000, its header carrying `shifts`.
fn scene(tag: &str, shift: Option<Samples>) -> Scene {
    let dir = transit_test_support::TestDir::new(&format!("placement-recovery-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = |e: &mut Engine, args| TrackId(e.execute("track.new", &args).unwrap()["tracks"][0].as_u64().unwrap());
    let audio = track(&mut e, json!({"name": "Vox", "format": "mono"}));
    let midi = track(&mut e, json!({"kind": "midi", "name": "Keys"}));
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let take = takes.join("Vox_01.wav");
    let frames: Vec<u8> = (0..4_800).flat_map(|i| (i as f32 / 8_192.0).to_le_bytes()).collect();
    std::fs::write(&take, [transit_audio_io::wav_float_header(1, 48_000, 4_800).unwrap(), frames].concat()).unwrap();
    let journal = takes.join("Song_1.midijournal");
    {
        use crate::midi_journal::{Header, Latch, Record, Writer};
        let latch = Latch { output_frame: 0, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
        let mut w = Writer::new(journal.clone());
        let on = |frame, pitch| Record {
            frame,
            track: midi,
            channel: 0,
            approximate: false,
            msg: crate::midi_take::Msg::NoteOn { pitch, velocity: 90 },
            lead: 0,
            tempo_shift: 0,
            unmapped: false,
            press: false,
        };
        let off = |frame, pitch| Record {
            frame,
            track: midi,
            channel: 0,
            approximate: false,
            msg: crate::midi_take::Msg::NoteOff { pitch, velocity: 0 },
            lead: 0,
            tempo_shift: 0,
            unmapped: false,
            press: false,
        };
        let mut header = Header::new(latch, &Recording { count_in: Some(0), ..Recording::new(48_000) }, None, vec![midi]);
        if let Some(s) = shift {
            header = header.with_shifts(vec![TrackShift { track: midi, shift: s }]);
        }
        w.append(&header, &[on(1_400, 60), off(1_900, 60), on(10_000, 64), off(12_000, 64)], 4).unwrap();
        w.flush().unwrap();
    }
    Scene { dir, root, e, audio, midi, take, journal }
}

fn plan(s: &Scene, shift: Option<Samples>) -> Recording {
    let mut take = Take::new(s.audio, s.take.clone(), 1);
    take.placement = shift.map(|s| ResolvedPlacement { reference: None, shift: Some(s) });
    Recording { takes: vec![take], midi_journal: Some(s.journal.clone()), rate: 48_000, count_in: Some(0), ..Recording::new(48_000) }
}

/// What a musician sees of the two tracks: each clip's start, length and offset (audio), and its
/// notes (MIDI).
fn seen(e: &Engine, audio: TrackId, midi: TrackId) -> Vec<String> {
    let mut out = Vec::new();
    for t in [audio, midi] {
        for c in e.session().track(t).unwrap().clips() {
            match &c.content {
                transit_model::ClipContent::Audio { offset, .. } => out.push(format!("audio {} {} {offset}", c.start, c.length)),
                transit_model::ClipContent::Midi { sequence } => {
                    let notes: Vec<_> = sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
                    out.push(format!("midi {} {notes:?}", c.start));
                }
            }
        }
    }
    out
}

/// Completion (Stop's `place_pass` with the plan and the journal's events and shifts) and crash
/// recovery (the autosaved plan and the journal, read back) place the same clips, with no shift
/// and with an injected one. Negative control: `Take.placement` not written to the plan
/// (`skip_serializing`) recovers the shifted audio take at offset 0, the completion at 2,400.
#[test]
fn recovery_places_a_take_as_completion_does() {
    for shift in [None, Some(0), Some(2_400)] {
        let tag = format!("{shift:?}").to_lowercase().replace(['(', ')'], "");
        let s = scene(&tag, shift);
        let p = plan(&s, shift);
        // Completion, in a copy of the session.
        let mut live = Engine::default();
        *live.session_mut() = s.e.session().clone();
        let pass = crate::midi_journal::read_pass(&s.journal, p.takes.clone()).unwrap();
        let shifts: Vec<TrackShift> = shift.map(|x| vec![TrackShift { track: s.midi, shift: x }]).unwrap_or_default();
        assert_eq!(pass.shifts, shifts, "the header's shifts read back");
        let midi = crate::io::MidiPass { shifts: Shifts(&shifts), plan: &p, events: &pass.events, stop: pass.stop, wrap: None, held: &[] };
        let placed = crate::io::place_pass(&mut live, &p, vec![(s.audio, s.take.clone())], true, Some(midi));
        assert!(placed.refused.is_none(), "{:?}", placed.refused);
        // Recovery.
        let w = Autosaver::new(s.root.clone());
        w.write(s.e.session_arc(), None, Some(p.clone()));
        drop(w);
        let mut left = leftovers(&s.root);
        assert_eq!(left.len(), 1);
        let mut recovered = Engine::default();
        let rec = recover(&mut recovered, &left.remove(0)).unwrap();
        assert!(rec.refused.is_none(), "{rec:?}");
        let (want, got) = (seen(&live, s.audio, s.midi), seen(&recovered, s.audio, s.midi));
        assert_eq!(got, want, "shift {shift:?}");
        if shift == Some(2_400) {
            assert!(want.contains(&"audio 48000 2400 2400".to_string()), "the origin at the latch: {want:?}");
        } else {
            assert!(want.contains(&"audio 48000 4800 0".to_string()), "as before: {want:?}");
        }
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

/// A placement latched without its shift (a crash between the two writes) recovers with 0 and
/// says so; a plan without placement (written before S1) says nothing. Negative control:
/// `shift_of` treating a missing shift as present says nothing. An External Instrument's return
/// (reference SENT, the amendment of 2026-12-16) says it in the amendment's terms instead: one
/// notice on its track ("Vox"), never the plug-in-delay sentence; the other takes never say it. A
/// hardware insert's return (Vox recording the input a hardware insert returns on) says it in the
/// insert's terms, never naming an External Instrument.
#[test]
fn a_take_recovered_without_its_shift_is_placed_at_zero_and_said() {
    use crate::take_placement::{HARDWARE_RETURN_RECOVERED_NOTE, RETURN_RECOVERED_NOTE, Reference};
    let sent = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: None });
    let cases = [("missing", Some(ResolvedPlacement { reference: None, shift: None })), ("older", None), ("sent", sent), ("sent-hardware", sent)];
    for (tag, placement) in cases {
        let mut s = scene(&format!("unlatched-{tag}"), None);
        if tag == "sent-hardware" {
            let vox = s.e.session_mut().track_mut(s.audio).unwrap();
            vox.mixer.input = transit_model::Route::Hardware("In 2".into());
            vox.mixer.inserts[0] = Some(transit_model::Insert::hardware("Out 3", "In 2"));
        }
        let note = if tag == "sent-hardware" { HARDWARE_RETURN_RECOVERED_NOTE } else { RETURN_RECOVERED_NOTE };
        let mut p = plan(&s, None);
        p.takes[0].placement = placement;
        let w = Autosaver::new(s.root.clone());
        w.write(s.e.session_arc(), None, Some(p));
        drop(w);
        let mut left = leftovers(&s.root);
        let mut r = Engine::default();
        recover(&mut r, &left.remove(0)).unwrap();
        assert!(seen(&r, s.audio, s.midi).contains(&"audio 48000 4800 0".to_string()));
        let said = r.messages_since(0).iter().any(|m| m == crate::take_placement::MISSING_SHIFT_NOTE);
        assert_eq!(said, tag == "missing", "{tag}");
        let want: Vec<TrackId> = if tag == "missing" { vec![s.audio] } else { Vec::new() };
        assert_eq!(shift_notices(&r), want, "{tag}: the missing-shift notice on the take's track, once");
        let returns: Vec<(String, String)> = r
            .notices()
            .events()
            .filter(|ev| ev.class.id == crate::recording_notice::LATENCY_NOT_APPLIED.id)
            .map(|ev| (format!("{:?}", ev.subject), ev.reason.clone()))
            .collect();
        let returned = tag.starts_with("sent");
        let want = if returned {
            vec![(format!("{:?}", crate::notice::Subject::Track { id: s.audio, name: "Vox".into() }), note.to_string())]
        } else {
            Vec::new()
        };
        assert_eq!(returns, want, "{tag}: the return's notice names its track, once");
        let logged = r.messages_since(0).iter().filter(|m| *m == note).count();
        assert_eq!(logged, usize::from(returned), "{tag}: logged once");
        let other = if note == RETURN_RECOVERED_NOTE { HARDWARE_RETURN_RECOVERED_NOTE } else { RETURN_RECOVERED_NOTE };
        assert!(!r.messages_since(0).iter().any(|m| m == other), "{tag}: never the other kind of return's sentence");
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

/// A zero-shift journal as S1 writes it reads back with the same events as one without the field,
/// and its header parses with a reader that predates the field (the header as it was, every field
/// it had). Negative control: `deny_unknown_fields` on the older header refuses it.
#[test]
fn a_zero_shift_journal_reads_as_before() {
    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct BaseHeader {
        version: u32,
        output_frame: u64,
        position: Samples,
        device_rate: u32,
        session_rate: u32,
        plan_start: Samples,
        pass: Option<Samples>,
        punch: Option<transit_time::Range>,
        loop_range: Option<transit_time::Range>,
        tracks: Vec<TrackId>,
        #[serde(default)]
        count_in: Option<Samples>,
    }
    let with = scene("journal-zero", Some(0));
    let without = scene("journal-none", None);
    let read = |p: &Path| match crate::midi_journal::read_journal(p) {
        crate::midi_journal::Reading::Complete(j) => j,
        _ => panic!("a complete journal"),
    };
    let (a, b) = (read(&with.journal), read(&without.journal));
    assert_eq!(a.events(), b.events());
    assert_eq!(a.header.shifts, vec![TrackShift { track: with.midi, shift: 0 }]);
    assert!(b.header.shifts.is_empty());
    let first = std::fs::read_to_string(&with.journal).unwrap().lines().next().unwrap().to_string();
    assert!(first.contains("\"shifts\""), "{first}");
    let old: BaseHeader = serde_json::from_str(&first).unwrap();
    assert_eq!((old.plan_start, old.tracks), (48_000, vec![with.midi]));
    let _ = std::fs::remove_dir_all(&with.dir);
    let _ = std::fs::remove_dir_all(&without.dir);
}

/// Stop's pass end finds a take's lead by the take's identity (its track), never by the form of
/// its path: the recorder may name a file one way and the plan another, and a silent lead of 0
/// would end the pass `s` late. Negative control: the lookup by path equality gives 4,800.
#[test]
fn the_pass_end_finds_a_takes_lead_by_its_track_not_its_path_form() {
    let s = scene("lead-by-track", None);
    let mut p = plan(&s, Some(2_400));
    let folder = s.take.parent().unwrap();
    let other_form = folder.join("..").join(folder.file_name().unwrap()).join(s.take.file_name().unwrap());
    p.takes[0].path = other_form;
    assert_ne!(p.takes[0].path, s.take, "the two forms differ");
    let end = crate::io::audio_end(&s.e, &p, std::iter::once((s.audio, s.take.as_path())));
    assert_eq!(end, Some(4_800 - 2_400));
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// ADR 0073 rule 3.3 (N7) through recovery: a take whose 4,800-frame file holds no more than its
/// lead (an injected shift of 6,000) is placed whole where it was played, at 42,000 from file
/// frame 0, by completion and by crash recovery alike. Negative control: today's emptiness test
/// drops it in both.
#[test]
fn recovery_places_a_take_that_holds_only_its_lead_as_completion_does() {
    let shift = Some(6_000);
    let s = scene("lead-only", shift);
    let p = plan(&s, shift);
    let mut live = Engine::default();
    *live.session_mut() = s.e.session().clone();
    let pass = crate::midi_journal::read_pass(&s.journal, p.takes.clone()).unwrap();
    let shifts = vec![TrackShift { track: s.midi, shift: 6_000 }];
    let midi = crate::io::MidiPass { shifts: Shifts(&shifts), plan: &p, events: &pass.events, stop: pass.stop, wrap: None, held: &[] };
    let placed = crate::io::place_pass(&mut live, &p, vec![(s.audio, s.take.clone())], true, Some(midi));
    assert!(placed.refused.is_none(), "{:?}", placed.refused);
    let w = Autosaver::new(s.root.clone());
    w.write(s.e.session_arc(), None, Some(p.clone()));
    drop(w);
    let mut left = leftovers(&s.root);
    let mut recovered = Engine::default();
    let rec = recover(&mut recovered, &left.remove(0)).unwrap();
    assert!(rec.refused.is_none(), "{rec:?}");
    let (want, got) = (seen(&live, s.audio, s.midi), seen(&recovered, s.audio, s.midi));
    assert_eq!(got, want);
    assert!(want.contains(&"audio 42000 4800 0".to_string()), "placed whole where it was played: {want:?}");
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// Completion and crash recovery of the scene, each as a musician sees it ([`seen`]).
fn placed_both(tag: &str, shift: Option<Samples>) -> (Vec<String>, Vec<String>) {
    let s = scene(tag, shift);
    let p = plan(&s, shift);
    let mut live = Engine::default();
    *live.session_mut() = s.e.session().clone();
    let pass = crate::midi_journal::read_pass(&s.journal, p.takes.clone()).unwrap();
    let midi = crate::io::MidiPass { shifts: Shifts(&pass.shifts), plan: &p, events: &pass.events, stop: pass.stop, wrap: None, held: &[] };
    let placed = crate::io::place_pass(&mut live, &p, vec![(s.audio, s.take.clone())], true, Some(midi));
    assert!(placed.refused.is_none(), "{:?}", placed.refused);
    let w = Autosaver::new(s.root.clone());
    w.write(s.e.session_arc(), None, Some(p));
    drop(w);
    let mut left = leftovers(&s.root);
    let mut recovered = Engine::default();
    let rec = recover(&mut recovered, &left.remove(0)).unwrap();
    assert!(rec.refused.is_none(), "{rec:?}");
    let both = (seen(&live, s.audio, s.midi), seen(&recovered, s.audio, s.midi));
    let _ = std::fs::remove_dir_all(&s.dir);
    both
}

/// The review's case (c) of the pass end (R1 finding 1), asserted on each path on its own, never
/// only against the other: at a shift of 2,400 the journal's note 64 (on 10,000, off 12,000) is
/// placed at 7,600 since the latch with its release (tick 304, 80 ticks long), and note 60 at
/// -1,000 is hidden lead; at no shift both sound where played. Before the fix the recovered end
/// counted the journal where placed (12,000 - 2,400 + 1 = 9,601) while the pass-end filter reads
/// offsets as captured, so both paths dropped note 64 alike. Negative control: `pass_end`'s MIDI
/// term less the shift again drops note 64 from both.
#[test]
fn a_shifted_take_keeps_its_last_note_and_release_on_completion_and_recovery() {
    for (tag, shift, midi) in [
        ("abs-none", None, "midi 48000 [(60, 56, 20), (64, 400, 80)]"),
        ("abs-zero", Some(0), "midi 48000 [(60, 56, 20), (64, 400, 80)]"),
        ("abs-2400", Some(2_400), "midi 48000 [(60, -40, 20), (64, 304, 80)]"),
    ] {
        let (completed, recovered) = placed_both(tag, shift);
        assert!(completed.contains(&midi.to_string()), "completion, shift {shift:?}: {completed:?}");
        assert!(recovered.contains(&midi.to_string()), "recovery, shift {shift:?}: {recovered:?}");
    }
}

/// Round 3's L2 at the External Instrument return's shift: the recovered pass end counts the audio
/// term as captured (the file from the latch, `len − L_p`), as it counts the journal, never placed
/// (`len − L_p − s`): a MIDI track recorded beside the return in a loop would otherwise get its
/// laps through an end `s` short of Stop's, and a note held at a crash just after a wrap would be
/// carried one lap less. 4,800 at a shift of 2,400 as at none; Stop's own end is unchanged
/// (`audio_end`, the lead-by-track test above). Red before: 2,400.
#[test]
fn the_recovered_pass_end_counts_a_shifted_take_as_captured() {
    for shift in [None, Some(2_400)] {
        let s = scene(&format!("audio-end-{}", shift.unwrap_or(0)), shift);
        let mut p = plan(&s, shift);
        p.midi_journal = None;
        if let Some(t) = p.takes[0].placement.as_mut() {
            t.reference = Some(crate::take_placement::Reference::Sent);
        }
        assert_eq!(crate::io::pass_end(&s.e, &p), Some(4_800), "shift {shift:?}");
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

/// The pass end recovery finds (R1 finding 1, case (c)) counts each journaled MIDI event where it
/// was captured, `offset + 1` unshifted, as Stop's `played` term does, so no event of the journal
/// lies at or past it: 12,001 at a shift of 2,400 as at none; the audio term (4,800, the file as
/// captured, L2) is smaller. Negative control: the term less the shift gives 9,601.
#[test]
fn the_recovered_pass_end_counts_the_journal_as_captured() {
    for shift in [None, Some(2_400)] {
        let s = scene(&format!("end-{}", shift.unwrap_or(0)), shift);
        let p = plan(&s, shift);
        assert_eq!(crate::io::pass_end(&s.e, &p), Some(12_001), "shift {shift:?}");
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

/// The tracks the recovery's missing-shift notices name, in order (ADR 0073 rule 3.12 as a
/// per-track notice, the S5 inventory's L3), with the record's sentence as each one's text.
fn shift_notices(r: &Engine) -> Vec<TrackId> {
    r.notices()
        .events()
        .filter(|ev| ev.class.id == crate::recording_notice::SHIFT_NOT_APPLIED.id)
        .map(|ev| {
            assert_eq!(ev.reason, crate::take_placement::MISSING_SHIFT_NOTE);
            match &ev.subject {
                crate::notice::Subject::Track { id, .. } => *id,
                other => panic!("a track's notice: {other:?}"),
            }
        })
        .collect()
}

/// The scene's journal rewritten as an activated HEARD pass writes it when `D_L` is not known at
/// its first update: the header names the MIDI track `pending` (no shift, placed by arrival), its
/// events follow, and the [`crate::midi_journal::Latched`] line with `latched`'s shift only when it
/// arrived before the crash.
fn rewrite_pending(s: &Scene, latched: Option<Samples>) {
    use crate::midi_journal::{Latched, Reading, Writer, read_journal};
    let Reading::Complete(j) = read_journal(&s.journal) else { panic!("a complete journal") };
    let header = j.header.with_arrival(vec![s.midi]).with_pending(vec![s.midi]);
    std::fs::remove_file(&s.journal).unwrap();
    let mut w = Writer::new(s.journal.clone());
    w.append(&header, &j.records[..2], 2).unwrap();
    assert_eq!(w.pending(), &[s.midi], "the written header waits for its line");
    if let Some(shift) = latched {
        let line = Latched { latched: vec![TrackShift { track: s.midi, shift }], press: Vec::new() };
        w.latch(&header, &line).unwrap();
        w.latch(&header, &line).unwrap();
        assert!(w.pending().is_empty());
    }
    w.append(&header, &j.records[2..], 4).unwrap();
    w.flush().unwrap();
}

/// Item 4 of the journal window (rule 3.12): a HEARD track whose `D_L` was not known when the header
/// was written is `pending`; its one latched line, appended when `D_L` arrives (between events), puts
/// its shift beside the header's: recovery places it at 2,400 exactly as a header written with the
/// shift does, and says nothing. Without the line (a crash before `D_L`) it recovers at its arrival
/// with 0 and says the missing-shift note once. The line is written once (a second `latch` is a
/// no-op). Control: the missing-shift check by the header's shifts alone (an empty `shifts` reads as
/// a pre-S1 journal) says nothing for the unlatched pass.
#[test]
fn a_pending_heard_track_takes_its_latched_line_or_recovers_unshifted_and_said() {
    for (tag, latched) in [("latched", Some(2_400)), ("unlatched", None)] {
        let s = scene(&format!("pending-{tag}"), None);
        rewrite_pending(&s, latched);
        let text = std::fs::read_to_string(&s.journal).unwrap();
        assert_eq!(text.lines().filter(|l| l.contains("\"latched\"")).count(), usize::from(latched.is_some()), "{text}");
        let pass = crate::midi_journal::read_pass(&s.journal, Vec::new()).unwrap();
        let want: Vec<TrackShift> = latched.map(|x| vec![TrackShift { track: s.midi, shift: x }]).unwrap_or_default();
        assert_eq!(pass.shifts, want, "{tag}: the line joins the header's shifts");
        assert_eq!(pass.unlatched, if latched.is_some() { Vec::new() } else { vec![s.midi] }, "{tag}");
        let p = plan(&s, Some(0));
        let w = Autosaver::new(s.root.clone());
        w.write(s.e.session_arc(), None, Some(p));
        drop(w);
        let mut left = leftovers(&s.root);
        let mut r = Engine::default();
        let rec = recover(&mut r, &left.remove(0)).unwrap();
        assert!(rec.refused.is_none(), "{rec:?}");
        let notes = if latched.is_some() { "midi 48000 [(60, -40, 20), (64, 304, 80)]" } else { "midi 48000 [(60, 56, 20), (64, 400, 80)]" };
        let seen = seen(&r, s.audio, s.midi);
        assert!(seen.contains(&notes.to_string()), "{tag}: {seen:?}");
        let said = r.messages_since(0).iter().filter(|m| *m == crate::take_placement::MISSING_SHIFT_NOTE).count();
        assert_eq!(said, usize::from(latched.is_none()), "{tag}: the missing-shift note");
        let want: Vec<TrackId> = if latched.is_none() { vec![s.midi] } else { Vec::new() };
        assert_eq!(shift_notices(&r), want, "{tag}: the missing-shift notice on the MIDI track, once");
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

/// The latched line joins the header's press: the pending track's own press pieces replace the
/// pass's for it; a line for a track the header does not hold pending changes nothing; a header
/// written before `pending` existed (no field) reads back with none, and the field is absent from a
/// header without it.
#[test]
fn a_latched_line_joins_the_press_pieces_and_an_older_header_reads_back() {
    use crate::midi_journal::{Header, Latch, Latched, Reading, Writer, read_journal};
    use crate::take_placement::{LeadPiece, PassPress, TrackPieces};
    let s = scene("pending-press", None);
    let (keys, other) = (s.midi, TrackId(999));
    let latch = Latch { output_frame: 0, position: 48_000, device_rate: 48_000, session_rate: 48_000 };
    let mut plan = Recording { count_in: Some(0), ..Recording::new(48_000) };
    plan.press = Some(PassPress::new(vec![LeadPiece { at: 47_000, len: 1_000 }]));
    let old = Header::new(latch, &plan, None, vec![keys]);
    let text = serde_json::to_string(&old).unwrap();
    assert!(!text.contains("pending"), "{text}");
    assert!(serde_json::from_str::<Header>(&text).unwrap().pending.is_empty(), "an older header reads back");
    let header = old.with_arrival(vec![keys]).with_pending(vec![keys]);
    std::fs::remove_file(&s.journal).unwrap();
    let mut w = Writer::new(s.journal.clone());
    w.append(&header, &[], 0).unwrap();
    let walked = vec![LeadPiece { at: 44_600, len: 1_000 }];
    let line = Latched {
        latched: vec![TrackShift { track: keys, shift: 2_400 }, TrackShift { track: other, shift: 7 }],
        press: vec![TrackPieces { track: keys, pieces: walked.clone() }, TrackPieces { track: other, pieces: walked.clone() }],
    };
    w.latch(&header, &line).unwrap();
    w.flush().unwrap();
    let Reading::Complete(j) = read_journal(&s.journal) else { panic!("a complete journal") };
    assert!(j.header.pending.is_empty());
    assert_eq!(j.header.shifts, vec![TrackShift { track: keys, shift: 2_400 }], "the line's other track is not taken");
    let press = j.header.press.unwrap();
    assert_eq!(press.pieces_of(keys), walked.as_slice());
    assert_eq!(press.pieces_of(other), &[LeadPiece { at: 47_000, len: 1_000 }], "the pass's pieces for any other track");
    let _ = std::fs::remove_dir_all(&s.dir);
}
