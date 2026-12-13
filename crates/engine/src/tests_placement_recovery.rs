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
            unmapped: false,
        };
        let off = |frame, pitch| Record {
            frame,
            track: midi,
            channel: 0,
            approximate: false,
            msg: crate::midi_take::Msg::NoteOff { pitch, velocity: 0 },
            lead: 0,
            unmapped: false,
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
/// `shift_of` treating a missing shift as present says nothing.
#[test]
fn a_take_recovered_without_its_shift_is_placed_at_zero_and_said() {
    for (tag, placement) in [("missing", Some(ResolvedPlacement { reference: None, shift: None })), ("older", None)] {
        let s = scene(&format!("unlatched-{tag}"), None);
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
