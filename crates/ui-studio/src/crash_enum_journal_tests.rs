//! ADR 0073 amendment 2026-12-13, test 8.1, the MIDI journal's prefixes (the N7 judgment's added
//! groups 2, 3, 4, 6, 7 and 9): the journal the REAL writer writes for a pass (its header, created and
//! flushed first; the controller snapshot line; four note records), cut at every line boundary and
//! torn inside every line, crossed with the plans the disk can hold (naming the journal; expecting
//! MIDI and naming none, so found by the pass's identity; another pass's plan; no plan), for a
//! MIDI-only pass and for a mixed pass whose audio take is the real take writer's file (whole, or
//! holding no frame). Recovered through the real autosave recovery by a fresh engine. The oracle is
//! absolute: each note's position, pitch and length, the snapshot's value once, the cut-off said once
//! with its count, the audio clip's start, length and offset, and, when nothing is placed, the journal
//! kept byte for byte and its pass refused or the outcome pinned as observed.
//!
//! What reaches the disk (read from `midi_journal::Writer`): the header line is flushed when the file
//! is created; later lines sit in a buffer until the periodic flush (250 ms), a buffer spill or Stop's
//! final drain, so a process crash leaves the header alone or the header and every line up to a flush
//! (a spill can tear a line). The enumeration covers every line boundary and a tear inside every line,
//! a superset of those.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{CHANNELS, LATCH, LEAD, OUTPUT_FRAME, PASS, RATE, SCRIPT, TRANSPORT, prefix, writes};
use serde_json::json;
use std::path::Path;
use transit_audio_io::take_origin::flags;
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, leftovers, recover};
use transit_engine::io::{Recording, Take};
use transit_engine::midi_journal::{EXTENSION, Header, Latch, Record, Writer, cut_off_note};
use transit_engine::midi_take::{Held, Msg};
use transit_engine::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use transit_model::{ClipContent, PassId, TrackId};
use transit_playback::record::press::PressDecision;

const OTHER_PASS: u128 = crate::crash_enum_audio_tests::OTHER_PASS;
/// 120 bpm at 48 kHz: a beat is 24,000 samples and 960 ticks.
pub(crate) const SAMPLES_PER_TICK: i64 = 25;
/// The journal's notes: (output frame, pitch, on).
const NOTES: [(u64, u8, bool); 4] =
    [(OUTPUT_FRAME + 200, 60, true), (OUTPUT_FRAME + 700, 60, false), (OUTPUT_FRAME + 1_000, 64, true), (OUTPUT_FRAME + 1_500, 64, false)];
pub(crate) const VOLUME: u8 = 100;

/// The plans the disk can hold beside the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    /// The plan names the journal (its header was published, then the plan naming it landed).
    Named,
    /// The plan expects MIDI and names no journal (the crash came before the plan naming it landed).
    Found,
    /// Another pass's plan, expecting MIDI and naming none.
    OtherPass,
    /// No plan at all.
    Missing,
}

const PLANS: [Plan; 4] = [Plan::Named, Plan::Found, Plan::OtherPass, Plan::Missing];

/// The whole journal the real writer writes for the pass `pass` on `keys` (header, snapshot, the
/// four notes), and where each of its lines ends.
pub(crate) fn journal_bytes(dir: &Path, keys: TrackId, pass: u128, transport: u64) -> (Vec<u8>, Vec<usize>) {
    journal_bytes_with(dir, keys, Some(pass), Some(transport))
}

/// [`journal_bytes`] with either identity absent, as a journal written before it existed.
fn journal_bytes_with(dir: &Path, keys: TrackId, pass: Option<u128>, transport: Option<u64>) -> (Vec<u8>, Vec<usize>) {
    let path = dir.join(format!("whole.{EXTENSION}"));
    let latch = Latch { output_frame: OUTPUT_FRAME, position: LATCH, device_rate: RATE, session_rate: RATE };
    let plan = Recording { count_in: Some(0), pass_id: pass.map(PassId::from_bits), ..Recording::new(LATCH) };
    let mut header = Header::new(latch, &plan, None, vec![keys]);
    if let Some(transport) = transport {
        header = header.with_latch(LatchId { transport, output_frame: OUTPUT_FRAME });
    }
    let records: Vec<Record> = NOTES
        .iter()
        .map(|&(frame, pitch, on)| Record {
            frame,
            track: keys,
            channel: 0,
            approximate: false,
            msg: if on { Msg::NoteOn { pitch, velocity: 90 } } else { Msg::NoteOff { pitch, velocity: 0 } },
            lead: 0,
            unmapped: false,
            press: false,
        })
        .collect();
    let held = [Held { track: keys, channel: 0, msg: Msg::Cc { cc: 7, value: VOLUME }, order: 0 }];
    let mut w = Writer::new(path.clone());
    // The host's order (`journal_midi`): the snapshot (creating the file with its header), then the records.
    w.snapshot(&header, &held).unwrap();
    w.append(&header, &records, records.len()).unwrap();
    w.flush().unwrap();
    drop(w);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let ends = bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1).collect();
    (bytes, ends)
}

/// Every cut of a journal whose lines end at `ends`: (bytes kept, whole lines, torn).
pub(crate) fn cuts(ends: &[usize]) -> Vec<(usize, usize, bool)> {
    let mut v = vec![(0, 0, true), (ends[0] / 2, 0, true), (ends[0] - 1, 0, true)];
    for (i, &end) in ends.iter().enumerate() {
        if i > 0 {
            v.push(((ends[i - 1] + end) / 2, i, true));
        }
        v.push((end, i + 1, false));
    }
    v
}

/// What a recovery left.
#[derive(Debug)]
pub(crate) struct Recovered {
    /// Every placed note: (position in samples, pitch, length in samples).
    pub notes: Vec<(i64, u8, i64)>,
    /// The snapshot's volume value, each time a MIDI clip carries it.
    pub volumes: usize,
    /// Where each of those volume values lies, in samples.
    pub volume_at: Vec<i64>,
    /// How many MIDI clips the recovery made.
    pub midi_clips: usize,
    pub audio: Vec<(i64, i64, i64)>,
    pub said: Vec<String>,
    /// The recording notices said: "<class>: <subject>".
    pub notices: Vec<String>,
    pub missing: Vec<String>,
    pub unplaced: Vec<String>,
    pub refused: Option<String>,
    pub journal_after: Option<Bytes>,
    /// The journal's path as recovery shows it (canonical, without a verbatim prefix).
    journal: String,
}

/// A file's bytes, shown by their length.
pub(crate) struct Bytes(pub Vec<u8>);

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes", self.0.len())
    }
}

/// The ids of Keys and Vox in a fresh engine that makes them in that order, as [`recover_with`] does
/// (the descriptor and the journal name their tracks).
pub(crate) fn ids() -> (TrackId, TrackId) {
    let mut e = Engine::default();
    let mut new = |v: serde_json::Value| TrackId(e.execute("track.new", &v).unwrap()["tracks"][0].as_u64().unwrap());
    let keys = new(json!({"name": "Keys", "kind": "midi"}));
    (keys, new(json!({"name": "Vox", "format": "stereo"})))
}

/// Recover a session holding Keys (and Vox when `take` is given: the take file's bytes), the
/// journal `journal` in the recording folder, and the plan `plan`, which names Keys as the pass's
/// armed MIDI track (as this build's host writes it at preparation).
pub(crate) fn recover_with(tag: &str, kind: Plan, journal: &[u8], take: Option<&[u8]>) -> Recovered {
    recover_inner(tag, kind, journal, take, true, false, |_, _, _| {})
}

/// [`recover_with`], the plan naming Keys as its armed MIDI track when `tracks` (else naming none, as
/// a plan an older build wrote), Vox deleted from the session before the crash when `gone` (a
/// destination deleted while the pass recorded), then `after` given the leftover and the journal's
/// path before the folder goes.
fn recover_inner(
    tag: &str,
    kind: Plan,
    journal: &[u8],
    take: Option<&[u8]>,
    tracks: bool,
    gone: bool,
    after: impl FnOnce(&mut Engine, &transit_engine::autosave::Leftover, &Path),
) -> Recovered {
    let dir = transit_test_support::TestDir::new(&format!("crash-enum-journal-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let keys = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let jpath = folder.join(format!("Untitled_1.{EXTENSION}"));
    std::fs::write(&jpath, journal).unwrap();
    let mut takes = Vec::new();
    if let Some(b) = take {
        let path = folder.join("Vox_01.wav");
        std::fs::write(&path, b).unwrap();
        let mut t = Take::new(vox, path, CHANNELS);
        t.placement = Some(ResolvedPlacement::ZERO);
        t.press_frames = Some(LEAD);
        t.press_lead = vec![LeadPiece { at: LATCH - LEAD as i64, len: LEAD as i64 }];
        takes.push(t);
    }
    if gone {
        e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
    }
    let pass = if kind == Plan::OtherPass { OTHER_PASS } else { PASS };
    let plan = (kind != Plan::Missing).then(|| Recording {
        takes,
        rate: RATE,
        count_in: Some(0),
        midi_journal: (kind == Plan::Named).then(|| jpath.clone()),
        midi_expected: true,
        midi_tracks: if tracks { vec![keys] } else { Vec::new() },
        pass_id: Some(PassId::from_bits(pass)),
        press_format: true,
        latch_id: Some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME }),
        ..Recording::new(LATCH)
    });
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, plan);
    drop(w);
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one leftover");
    let left = left.remove(0);
    let mut r = Engine::default();
    let result = recover(&mut r, &left).unwrap_or_else(|e| panic!("{tag}: recovery failed: {e}"));
    let mut notes = Vec::new();
    let mut volumes = 0;
    let mut volume_at = Vec::new();
    let mut midi_clips = 0;
    let mut audio = Vec::new();
    for c in r.session().tracks.iter().flat_map(|t| t.clips().iter()) {
        match &c.content {
            ClipContent::Midi { sequence } => {
                notes.extend(sequence.notes.iter().map(|n| (c.start + n.start * SAMPLES_PER_TICK, n.pitch, n.length * SAMPLES_PER_TICK)));
                let volume = |x: &&transit_midi::CtrlEvent| x.kind == transit_midi::CtrlKind::Cc(7) && x.value == i32::from(VOLUME);
                volumes += sequence.ctrls.iter().filter(volume).count();
                volume_at.extend(sequence.ctrls.iter().filter(volume).map(|x| c.start + x.tick * SAMPLES_PER_TICK));
                midi_clips += 1;
            }
            ClipContent::Audio { offset, .. } => audio.push((c.start, c.length, *offset)),
        }
    }
    notes.sort_unstable();
    let out = Recovered {
        notes,
        volumes,
        volume_at,
        midi_clips,
        audio,
        said: r.messages_since(0).to_vec(),
        notices: r.notices().events().map(|ev| format!("{}: {}", ev.class.id.0, ev.subject.name())).collect(),
        missing: result.missing.clone(),
        unplaced: r.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect(),
        refused: result.refused.clone(),
        journal_after: std::fs::read(&jpath).ok().map(Bytes),
        journal: shown(&jpath),
    };
    after(&mut r, &left, &jpath);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The notes the first `records` complete records hold, placed: a note whose release is not among
/// them ends where the journal's held notes end (a quarter second after its last event).
fn expected_notes(records: usize) -> Vec<(i64, u8, i64)> {
    let offset = |frame: u64| LATCH + i64::try_from(frame - OUTPUT_FRAME).unwrap();
    let kept = &NOTES[..records];
    let stop = kept.iter().map(|n| offset(n.0)).max().map_or(0, |m| m + i64::from(RATE) / 4);
    let mut v: Vec<_> = kept
        .iter()
        .filter(|n| n.2)
        .map(|&(frame, pitch, _)| {
            let end = kept.iter().find(|m| !m.2 && m.1 == pitch).map_or(stop, |m| offset(m.0));
            (offset(frame), pitch, end - offset(frame))
        })
        .collect();
    v.sort_unstable();
    v
}

/// The take file `file` of a refused pass is listed once, tagged with its pass (review N6: ruling A
/// requires the listing, so a mention in some other sentence no longer passes; the refusal's
/// sentence names the folder, "Take files remain in Audio Files"). The entry is matched by its
/// path's end, as `Debug` shows it.
fn named(r: &Recovered, file: &str) -> bool {
    let entries: Vec<&String> = r.unplaced.iter().filter(|u| u.contains(&format!("{file}\", reason"))).collect();
    entries.len() == 1 && entries[0].contains(&format!("pass: Some(PassId({PASS}))"))
}

/// The outcome of one cut (`kept` bytes holding `lines` whole lines, `torn` when it ends inside a
/// line) under `kind`, the audio take `audio` frames long when the pass is mixed.
fn check(tag: &str, kind: Plan, whole: &[u8], kept: usize, lines: usize, torn: bool, audio: Option<u64>, r: &Recovered) {
    let ctx = format!("{tag}: {kind:?}, {kept} bytes, {lines} whole lines, torn {torn}, audio {audio:?}: {r:?}");
    let ctx = ctx.as_str();
    assert_eq!(r.journal_after.as_ref().map(|b| b.0.as_slice()), Some(&whole[..kept]), "the journal is never changed by recovery: {ctx}");
    let header = lines > 0 || (kept > 0 && kept == whole.iter().position(|b| *b == b'\n').unwrap());
    let ours = matches!(kind, Plan::Named | Plan::Found);
    // Every file here is readable or listed: nothing is reported missing (a mention there no longer
    // stands in for the listing, review N6).
    assert!(r.missing.is_empty(), "nothing reported missing: {ctx}");
    let once = |s: &str| r.said.iter().filter(|m| m.as_str() == s).count();
    // The MIDI loss of a start-from-stop pass is said exactly when its plan expects MIDI, no journal
    // was found by the pass's identity, and a journal with no readable header lies in its folder (R1,
    // below), never in another row. Without a readable header, another pass's plan is the same on
    // disk as the pass's own (the journal's identity is in the header), so it is said there too.
    let lost = matches!(kind, Plan::Found | Plan::OtherPass) && !header;
    let noticed = r.notices.iter().filter(|n| n.starts_with(&format!("{}: ", transit_engine::recording_notice::MIDI_UNRECOVERED.id.0))).count();
    assert_eq!(
        (once(transit_engine::autosave::MIDI_NOT_RECOVERED), noticed),
        (usize::from(lost), usize::from(lost)),
        "the MIDI loss said and noticed exactly in its row: {ctx}"
    );
    // Listed once: by its refused pass when the plan names it and it cannot be read; for discovery
    // only when no plan accounts for it (the judge's ruling A); never when it is the pass's own.
    // An entry whose path is the journal (a refused take's reason can name the journal too).
    let listed = r.unplaced.iter().filter(|u| u.contains(&format!("Untitled_1.{EXTENSION}\", reason"))).count();
    let accounted = matches!(kind, Plan::Named) || (kind == Plan::Found && header);
    assert_eq!(listed, usize::from(!accounted || (kind == Plan::Named && !header)), "the journal listed once exactly when needed: {ctx}");
    if !accounted {
        let why = if header { transit_engine::autosave::DISCOVERED_JOURNAL } else { transit_engine::autosave::DISCOVERED_UNREADABLE_JOURNAL };
        assert!(r.unplaced.iter().any(|u| u.contains(&format!("{why:?}"))), "listed for discovery with its reason: {ctx}");
        assert_eq!(r.said.iter().filter(|m| m.contains(&r.journal)).count(), 1, "said once with its full path: {ctx}");
    }
    if !ours {
        // Nothing of the pass is placed from a journal no plan of this leftover associates with it.
        assert!(r.notes.is_empty(), "no MIDI from an unassociated journal: {ctx}");
        assert!(r.refused.is_none(), "{ctx}");
        assert!(r.audio.is_empty(), "no audio placed under another pass's plan or none: {ctx}");
        return;
    }
    if !header {
        if kind == Plan::Named {
            // A required journal with no readable header: the pass is refused, never placed without it.
            assert!(r.notes.is_empty() && r.audio.is_empty(), "nothing placed without its required journal: {ctx}");
            assert!(r.refused.is_some(), "the pass is refused, saying why: {ctx}");
            if audio.is_some_and(|f| f > 0) {
                assert!(named(r, "Vox_01.wav"), "the take file is kept, named and listed once: {ctx}");
            }
        } else {
            // Found by identity, the header unreadable: no identity, so no journal is found; this pass
            // is no punch (a start from stop, ADR 0039 O.5.3), so nothing is refused, and the file
            // is listed for discovery (above).
            assert!(r.notes.is_empty(), "{ctx}");
            // The coordinator's R1 (2026-12-16, on review N6's pinned outcome): the pass's take is
            // placed as before (from its verified origin, every frame, not estimated: a usable
            // recording is kept and placed), AND the MIDI loss is said, next to the journal's own
            // sentence: once in the log and status ("No MIDI was recovered from this recording..."),
            // and as a recording notice on each armed MIDI track the plan names (Keys). No MIDI clip
            // is made; the journal stays kept and listed as unreadable (above).
            // Why a punch differs (ADR 0073 part 7.8, unchanged: a mixed punch in this state is
            // refused whole, `midi_unrecovered`): a punch's audio depends on its MIDI context for the
            // take's meaning (the punch replaces both together over its range), while a start-from-
            // stop pass's audio stands alone on the timeline.
            assert_eq!(r.midi_clips, 0, "{ctx}");
            if let Some(frames) = audio.filter(|f| *f > 0) {
                assert_eq!(r.audio, vec![(LATCH - LEAD as i64, i64::try_from(frames).unwrap(), 0)], "the take placed from its origin: {ctx}");
            } else {
                assert!(r.audio.is_empty(), "{ctx}");
            }
            let journal_line = format!("A recording could not be placed automatically. Its file was kept at {}.", r.journal);
            assert_eq!(
                r.said,
                vec![journal_line, transit_engine::autosave::MIDI_NOT_RECOVERED.to_string()],
                "the journal's line, then the MIDI loss: {ctx}"
            );
            assert_eq!(
                r.notices,
                vec![format!("{}: Keys", transit_engine::recording_notice::MIDI_UNRECOVERED.id.0)],
                "a notice on the armed MIDI track: {ctx}"
            );
            assert!(!r.unplaced.iter().any(|u| u.contains("Vox_01.wav")), "the take not listed: {ctx}");
            assert!(r.refused.is_none(), "{ctx}");
        }
        return;
    }
    // The header holds: the pass is the journal's.
    assert!(r.refused.is_none(), "a readable journal's pass is not refused: {ctx}");
    let records = lines.saturating_sub(2);
    assert_eq!(r.notes, expected_notes(records), "every complete note record placed where it was played: {ctx}");
    // The snapshot is a punch's entry state (`punch_edges::entry`); this pass has no punch range, so
    // it is read and never placed as an event, whole or torn (never twice).
    assert_eq!(r.volumes, 0, "the snapshot is never placed as a timed event: {ctx}");
    assert_eq!(once(&cut_off_note(records)), usize::from(torn), "the cut-off said once with its count exactly when the last line is torn: {ctx}");
    if let Some(frames) = audio.filter(|f| *f > 0) {
        assert_eq!(r.audio, vec![(LATCH - LEAD as i64, i64::try_from(frames).unwrap(), 0)], "the audio placed from its origin: {ctx}");
    } else {
        assert!(r.audio.is_empty(), "{ctx}");
    }
}

fn enumerate(tag: &str, audio: Option<(&[u8], u64)>) -> usize {
    let probe = transit_test_support::TestDir::new(&format!("crash-enum-journal-{tag}-probe"));
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, _) = ids();
    let (whole, ends) = journal_bytes(&probe, keys, PASS, TRANSPORT);
    assert_eq!(ends.len(), 6, "header, snapshot, four records");
    let mut n = 0;
    for (kept, lines, torn) in cuts(&ends) {
        for kind in PLANS {
            let t = format!("{tag}-{kept}-{kind:?}");
            let r = recover_with(&t, kind, &whole[..kept], audio.map(|a| a.0));
            check(&t, kind, &whole, kept, lines, torn && kept > 0, audio.map(|a| a.1), &r);
            n += 1;
        }
    }
    n
}

#[test]
fn every_prefix_of_a_midi_only_passs_journal_crossed_with_every_plan_recovers_its_complete_records() {
    let n = enumerate("midi", None);
    assert_eq!(n, 14 * 4, "{n} recoveries");
}

/// A mixed pass: the take file whole (written from its press), holding no frame (the descriptor
/// final, the crash before the first audio write), and its creation header only, the descriptor
/// still PENDING (review N6: the crash before the decision published it; nothing recorded, part
/// 2.7): beside a valid journal its MIDI is placed and nothing of the audio, the pass not refused.
#[test]
fn every_prefix_of_a_mixed_passs_journal_beside_its_take_recovers_both_or_refuses_the_pass_whole() {
    let (_, vox) = ids();
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let calls = writes(vox, &decision, &SCRIPT);
    let full = prefix(&calls, calls.len(), None);
    let frames = SCRIPT.iter().map(|s| if let transit_playback::record::write_log::Step::Audio(n) = s { *n } else { 0 }).sum::<u64>();
    let empty = prefix(&calls, 2, None);
    let pending = prefix(&calls, 1, None);
    assert_eq!(crate::crash_enum_audio_tests::state(&calls, &pending), (crate::crash_enum_audio_tests::Desc::Pending, 0), "the pending row");
    let mut n = enumerate("mixed-full", Some((&full, frames)));
    n += enumerate("mixed-empty", Some((&empty, 0)));
    n += enumerate("mixed-pending", Some((&pending, 0)));
    assert_eq!(n, 3 * 14 * 4, "{n} recoveries");
}

/// The coordinator's R1, the case where the armed MIDI tracks cannot be known: a start-from-stop
/// pass's journal found with no readable header beside a plan that expects MIDI but names no MIDI
/// track (a plan an older build wrote; this build's plan names them at preparation). What is known
/// then: the plan says the pass recorded MIDI, and a MIDI journal no header of which can be read lies
/// in its folder; not which tracks, whether the pass latched, or whether anything was played. So the
/// loss is said once without a track name, never guessed onto a track: the same sentence, no
/// recording notice; the audio placed and the journal kept and listed as in the enumeration.
#[test]
fn a_found_journal_with_no_readable_header_beside_a_plan_naming_no_midi_track_says_the_loss_once_unnamed() {
    let probe = transit_test_support::TestDir::new("crash-enum-journal-unnamed-probe");
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, vox) = ids();
    let (whole, ends) = journal_bytes(&probe, keys, PASS, TRANSPORT);
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let calls = writes(vox, &decision, &SCRIPT);
    let full = prefix(&calls, calls.len(), None);
    let frames = SCRIPT.iter().map(|s| if let transit_playback::record::write_log::Step::Audio(n) = s { *n } else { 0 }).sum::<u64>();
    // No header line readable: nothing written, and the header torn (the whole line without its
    // newline already reads).
    for kept in [0, ends[0] / 2, ends[0] - 2] {
        for take in [None, Some(full.as_slice())] {
            let tag = format!("unnamed-{kept}-{}", take.is_some());
            let r = recover_inner(&tag, Plan::Found, &whole[..kept], take, false, false, |_, _, _| {});
            let ctx = format!("{tag}: {r:?}");
            let journal_line = format!("A recording could not be placed automatically. Its file was kept at {}.", r.journal);
            assert_eq!(r.said, vec![journal_line, transit_engine::autosave::MIDI_NOT_RECOVERED.to_string()], "said once, unnamed: {ctx}");
            assert!(r.notices.is_empty(), "no track named by a guess: {ctx}");
            assert!(r.notes.is_empty() && r.midi_clips == 0 && r.refused.is_none(), "{ctx}");
            let audio = if take.is_some() { vec![(LATCH - LEAD as i64, i64::try_from(frames).unwrap(), 0)] } else { Vec::new() };
            assert_eq!(r.audio, audio, "the audio placed as with named tracks: {ctx}");
            assert!(
                r.unplaced.iter().any(|u| u.contains(&format!("{:?}", transit_engine::autosave::DISCOVERED_UNREADABLE_JOURNAL))),
                "the journal listed: {ctx}"
            );
        }
    }
}

/// Review delta2 section 2 (D: a refusal never swallows a prepared loss notice): R1's case (a
/// start-from-stop pass expecting MIDI, its journal found with no readable header) whose audio
/// track was deleted while it recorded: the pass is refused and kept, and the MIDI loss is still said
/// once, with its notice on Keys; the journal stays listed. Base: the refusal suppressed both.
#[test]
fn a_refused_pass_whose_journal_cannot_be_read_still_says_no_midi_was_recovered() {
    let probe = transit_test_support::TestDir::new("crash-enum-journal-refused-r1-probe");
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, vox) = ids();
    let (whole, ends) = journal_bytes(&probe, keys, PASS, TRANSPORT);
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let calls = writes(vox, &decision, &SCRIPT);
    let full = prefix(&calls, calls.len(), None);
    let r = recover_inner("refused-r1", Plan::Found, &whole[..ends[0] / 2], Some(&full), true, true, |_, _, _| {});
    let ctx = format!("{r:?}");
    assert!(r.refused.is_some() && r.audio.is_empty(), "the pass is refused: {ctx}");
    let said = r.said.iter().filter(|m| m.as_str() == transit_engine::autosave::MIDI_NOT_RECOVERED).count();
    let keys_notice = format!("{}: Keys", transit_engine::recording_notice::MIDI_UNRECOVERED.id.0);
    assert_eq!((said, r.notices.iter().filter(|n| **n == keys_notice).count()), (1, 1), "the MIDI loss said and noticed once: {ctx}");
    assert!(
        r.unplaced.iter().any(|u| u.contains(&format!("{:?}", transit_engine::autosave::DISCOVERED_UNREADABLE_JOURNAL))),
        "the journal listed: {ctx}"
    );
}

/// The path `p` as recovery shows it: canonical, without Windows' verbatim prefix.
fn shown(p: &Path) -> String {
    let c = std::fs::canonicalize(p).map_or_else(|_| p.display().to_string(), |c| c.display().to_string());
    c.strip_prefix(r"\\?\").map_or(c.clone(), str::to_string)
}

/// The one sentence a pass refused for its journal's identity says ("Warnings and errors" in the
/// design language: a warning in plain text; the refused-pass sentence's form, `refused_note`).
fn conflict_note(what: &str, journal: &str) -> String {
    format!("Recording kept but not placed: its MIDI journal identifies a different {what}. The journal was kept at {journal}.")
}

/// The identity rows (groups 7 and 9; the judge's ruling B, 2026-12-15): a journal whose header
/// names another pass, or this pass under another transport run's latch, contradicts the plan that
/// names it (or that found it by the pass's identity). The pass is refused whole: no MIDI and no
/// audio placed, the journal kept byte for byte and listed, the take file kept and listed, one
/// sentence naming which identity differs and where the journal is; a cleanup of the leftover
/// never retires the journal. The writer cannot produce either file (a plan names only the journal
/// its own pass created, under a unique name): a damaged or replaced file.
#[test]
fn a_journal_whose_header_names_another_pass_or_another_latch_refuses_its_pass_whole_and_is_kept() {
    let probe = transit_test_support::TestDir::new("crash-enum-journal-identity-probe");
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, vox) = ids();
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let calls = writes(vox, &decision, &SCRIPT);
    let take = prefix(&calls, calls.len(), None);
    let rows = [
        ("foreign", Plan::Named, OTHER_PASS, TRANSPORT, "recording"),
        ("stale", Plan::Named, PASS, TRANSPORT + 1, "transport latch"),
        ("stale-found", Plan::Found, PASS, TRANSPORT + 1, "transport latch"),
    ];
    for (tag, kind, pass, transport, what) in rows {
        let (whole, _) = journal_bytes(&probe, keys, pass, transport);
        for audio in [None, Some(take.as_slice())] {
            let tag = format!("{tag}-{}", if audio.is_some() { "mixed" } else { "midi" });
            let mut after = None;
            let r = recover_inner(&tag, kind, &whole, audio, true, false, |_, left, jpath| {
                transit_engine::autosave::discard(left);
                after = std::fs::read(jpath).ok();
            });
            assert_eq!(r.journal_after.as_ref().map(|b| b.0.as_slice()), Some(whole.as_slice()), "{tag}: kept: {r:?}");
            assert!(r.notes.is_empty() && r.audio.is_empty(), "{tag}: neither MIDI nor audio placed: {r:?}");
            let note = conflict_note(what, &r.journal);
            assert_eq!(r.said.iter().filter(|m| **m == note).count(), 1, "{tag}: said once: {note}: {r:?}");
            assert_eq!(r.said.len(), 1, "{tag}: nothing else said: {r:?}");
            assert!(r.refused.is_some(), "{tag}: the pass is refused: {r:?}");
            assert!(r.unplaced.iter().any(|u| u.contains(&format!("Untitled_1.{EXTENSION}"))), "{tag}: the journal listed: {r:?}");
            if audio.is_some() {
                assert!(r.unplaced.iter().any(|u| u.contains("Vox_01.wav")), "{tag}: the take file listed: {r:?}");
            }
            assert_eq!(after.as_deref(), Some(whole.as_slice()), "{tag}: never retired by a cleanup: {r:?}");
        }
    }
}

/// A journal written before the identities existed (neither in its header) beside a plan that has
/// both is this pass's, as before: nothing to compare, every note placed, nothing said.
#[test]
fn a_journal_without_identity_fields_beside_a_plan_with_them_is_placed_as_before() {
    let probe = transit_test_support::TestDir::new("crash-enum-journal-legacy-probe");
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, _) = ids();
    let (whole, _) = journal_bytes_with(&probe, keys, None, None);
    let r = recover_with("legacy", Plan::Named, &whole, None);
    assert_eq!(r.notes, expected_notes(4), "every note placed: {r:?}");
    assert!(r.refused.is_none() && r.said.is_empty(), "nothing refused or said: {r:?}");
}

/// Item 3's group 7 row, fixed by the judge's ruling A (approved 2026-12-15): a journal no plan of
/// the leftover associates (beside another pass's plan, expecting MIDI, or beside no plan: a
/// prepared plan that never landed beside the session's earlier autosave), whole or with its
/// header torn (unreadable), is kept byte for byte and placed nowhere, said once with its full
/// path and listed once for discovery only, with the reason for a readable or an unreadable
/// journal: untagged, no source, no member, never retried. After the recovered document is saved,
/// the leftover discarded and the file reopened, it is still listed with its reason and nothing is
/// placed; the journal is still on disk.
#[test]
fn a_journal_beside_another_passs_plan_or_none_is_kept_and_listed_for_discovery_through_cleanup_and_reopen() {
    let probe = transit_test_support::TestDir::new("crash-enum-journal-unnamed-probe");
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, _) = ids();
    let (whole, ends) = journal_bytes(&probe, keys, PASS, TRANSPORT);
    let torn = &whole[..ends[0] / 2];
    let file = format!("Untitled_1.{EXTENSION}");
    for kind in [Plan::OtherPass, Plan::Missing] {
        for (bytes, why) in
            [(whole.as_slice(), transit_engine::autosave::DISCOVERED_JOURNAL), (torn, transit_engine::autosave::DISCOVERED_UNREADABLE_JOURNAL)]
        {
            let tag = format!("unnamed-{kind:?}-{}", bytes.len());
            let mut reopened = None;
            let r = recover_inner(&tag, kind, bytes, None, true, false, |e, left, jpath| {
                let song = jpath.parent().unwrap().parent().unwrap().parent().unwrap().parent().unwrap().join("Song");
                std::fs::create_dir_all(&song).unwrap();
                let saved = song.join("Song.transit");
                e.execute("session.save", &json!({"path": saved.to_string_lossy()})).unwrap();
                transit_engine::autosave::discard(left);
                let mut again = Engine::default();
                again.execute("session.open", &json!({"path": saved.to_string_lossy()})).unwrap();
                let listed: Vec<String> = again.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
                let clips: usize = again.session().tracks.iter().map(|t| t.clips().len()).sum();
                reopened = Some((listed, clips, std::fs::read(jpath).ok()));
            });
            assert_eq!(r.journal_after.as_ref().map(|b| b.0.as_slice()), Some(bytes), "{tag}: kept byte for byte: {r:?}");
            assert!(r.notes.is_empty() && r.audio.is_empty() && r.refused.is_none(), "{tag}: nothing placed or refused: {r:?}");
            let entry = |u: &String| {
                u.contains(&file)
                    && u.contains(&format!("{why:?}"))
                    && u.contains("pass: None")
                    && u.contains("source: None")
                    && u.contains("member: None")
                    && u.contains("retry_on_open: false")
            };
            assert_eq!(r.unplaced.iter().filter(|u| u.contains(&file)).count(), 1, "{tag}: listed once: {r:?}");
            assert!(r.unplaced.iter().any(entry), "{tag}: discovery only, with its reason: {r:?}");
            assert_eq!(r.said.iter().filter(|m| m.contains(&r.journal)).count(), 1, "{tag}: said once with its full path: {r:?}");
            let (listed, clips, after) = reopened.unwrap();
            assert!(listed.iter().filter(|u| entry(u)).count() == 1, "{tag}: still listed after cleanup and reopen: {listed:?}");
            assert_eq!(clips, 0, "{tag}: nothing placed or retried on open");
            assert_eq!(after.as_deref(), Some(bytes), "{tag}: still on disk after cleanup: {r:?}");
        }
    }
}

/// The recovery report carries the full path of a recording found and listed for discovery (the
/// judge's ruling A: the status assembly forwards what the engine says of it), once. A readable
/// journal no plan names is said as hedged as its listing's reason: its notes may already be in
/// the session (Stop may have placed them), never that it could not be placed (independent read
/// N3); one that cannot be read keeps part 5's "could not be placed automatically".
#[test]
fn the_recovery_report_names_a_found_recordings_full_path_once() {
    let probe = transit_test_support::TestDir::new("crash-enum-journal-report-probe");
    std::fs::create_dir_all(&*probe).unwrap();
    let (keys, _) = ids();
    let (whole, _) = journal_bytes(&probe, keys, PASS, TRANSPORT);
    let unplaced = "A recording could not be placed automatically. Its file was kept at ";
    for (tag, bytes, readable) in [("report", &whole[..], true), ("report-torn", &whole[..5], false)] {
        let mut status = String::new();
        let r = recover_inner(tag, Plan::Missing, bytes, None, true, false, |_, left, _| {
            let mut app = crate::StudioApp::new(Engine::default(), None, crate::Services::default());
            app.autosave_dir = left.dir.parent().map(Path::to_path_buf);
            app.recover(left);
            status = app.status.to_string();
        });
        let hedged = format!("A MIDI recording journal was found and kept at {}. Its notes may already be in the session.", r.journal);
        let (said, unsaid) = if readable { (hedged, format!("{unplaced}{}.", r.journal)) } else { (format!("{unplaced}{}.", r.journal), hedged) };
        assert_eq!(status.matches(&said).count(), 1, "{tag}: the report names the path once: {status}");
        assert_eq!(status.matches(&unsaid).count(), 0, "{tag}: {status}");
        assert_eq!(status.matches(r.journal.as_str()).count(), 1, "{tag}: the path said once in all: {status}");
    }
}
