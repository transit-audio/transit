//! ADR 0073 rules 3.12 and 3.13 with the take-origin chunk (amendment 2026-12-13, parts 2, 4 and
//! 6): a crash at any point of a punch's press lead recovers the take with the audio its file
//! holds, placed from its verified origin: never early and unmarked, never dropped.
//!
//! The protocol's order on disk since the hold was removed: the plan prepared (P0: the format
//! declared, the pass's identity, no latch, no lead); at the latch the writer finalizes each take's
//! descriptor before any audio and streams the lead and everything after it at once; the plan
//! carrying the writer's decision and the lead's pieces (P1) lands whenever the autosave writes it,
//! and nothing waits for it. Each crash point is a pair (the plan on disk, what the file holds).
//! The real writer's bytes at every write prefix are enumerated in ui-studio's
//! `crash_enum_audio_tests`; this is the engine's own reading of the same pairs.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::io::Take;
use crate::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use serde_json::json;
use transit_audio_io::take_origin::{TakeOrigin, flags};
use transit_model::TrackId;

const LATCH: i64 = 48_000;
const LEAD: usize = 1_000;
const AFTER: usize = 4_800;
const PASS: u128 = 0x73;
const TRANSPORT: u64 = 7;
const OUTPUT_FRAME: u64 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// Prepared: the format declared, no latch, no lead.
    P0,
    /// The writer's decision and the lead's pieces written.
    P1,
    /// The writer's decision landed, its pieces not yet: the host writes the plan in two autosaves
    /// (the decision, then the pieces), so a crash between them leaves the latch's identity and the
    /// raw lead with no pieces (the independent read's F2).
    Decision,
    /// An older build's plan naming the lead's pieces, no format declared (the counterexample).
    Legacy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum File {
    /// The descriptor finalized, no audio yet.
    Empty,
    /// From the press: the lead, then the take.
    FromPress,
    /// From the press, cut off inside the lead (400 of its 1,000 frames).
    PartLead,
    /// From the press, cut off exactly at the latch (the whole lead, nothing after it).
    WholeLead,
    /// No chunk, from the latch (the earlier protocol's file; the counterexample).
    LegacyFromLatch,
}

/// Part 5's recovery message for a file holding `frames` of its 1,000-frame lead, in the record's
/// words.
fn recovered_lead(frames: usize) -> String {
    let end = if frames == LEAD { "at" } else { "before" };
    format!("Recovered {:.2} s from the beginning of this recording. The recording ended {end} the punch point.", frames as f64 / 48_000.0)
}

/// What a recovery left: each clip's (start, length, offset) and what was said.
fn recovered(tag: &str, plan: Plan, file: File) -> (Vec<(i64, i64, i64)>, Vec<String>) {
    recovered_with_start(tag, plan, file, LATCH)
}

/// [`recovered`] with the plan's `Recording.start` as written (`start`, the latch or an estimate).
fn recovered_with_start(tag: &str, plan: Plan, file: File, start: i64) -> (Vec<(i64, i64, i64)>, Vec<String>) {
    let dir = transit_test_support::TestDir::new(&format!("press-crash-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let path = takes.join("Vox_01.wav");
    let frames = match file {
        File::Empty => 0,
        File::FromPress => LEAD + AFTER,
        File::PartLead => 400,
        File::WholeLead => LEAD,
        File::LegacyFromLatch => AFTER,
    };
    let data: Vec<u8> = (0..frames).flat_map(|i| (i as f32 / 8_192.0).to_le_bytes()).collect();
    let header = if file == File::LegacyFromLatch {
        transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap()
    } else {
        let origin = TakeOrigin {
            flags: flags::FINALIZED,
            pass: transit_model::PassId::from_bits(PASS).bits().to_le_bytes(),
            member: 0,
            session_rate: 48_000,
            latch: LATCH,
            lead_frames: LEAD as u64,
            transport: TRANSPORT,
            latch_output_frame: OUTPUT_FRAME,
            track: vox.0,
            file_rate: 48_000,
        };
        transit_audio_io::take_origin::wav_float_header(1, 48_000, frames as u64, &origin.encode()).unwrap()
    };
    std::fs::write(&path, [header, data].concat()).unwrap();
    let mut take = Take::new(vox, path.clone(), 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    let pieces = vec![LeadPiece { at: LATCH - LEAD as i64, len: LEAD as i64 }];
    let mut p = Recording { rate: 48_000, count_in: Some(0), ..Recording::new(start) };
    match plan {
        Plan::P0 => {
            p.pass_id = Some(transit_model::PassId::from_bits(PASS));
            p.press_format = true;
        }
        Plan::P1 => {
            p.pass_id = Some(transit_model::PassId::from_bits(PASS));
            p.press_format = true;
            p.latch_id = Some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME });
            take.press_frames = Some(LEAD as u64);
            take.press_lead = pieces;
        }
        Plan::Decision => {
            p.pass_id = Some(transit_model::PassId::from_bits(PASS));
            p.press_format = true;
            p.latch_id = Some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME });
            take.press_frames = Some(LEAD as u64);
        }
        Plan::Legacy => take.press_lead = pieces,
    }
    p.takes = vec![take];
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(p));
    drop(w);
    let mut left = leftovers(&root);
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0));
    if file != File::Empty {
        assert!(result.as_ref().is_ok_and(|rec| rec.refused.is_none()), "recovery of {plan:?} with {file:?}: {result:?}");
    }
    let clips = r.session().tracks.iter().flat_map(|t| t.clips().iter()).filter_map(|c| match &c.content {
        transit_model::ClipContent::Audio { offset, .. } => Some((c.start, c.length, *offset)),
        transit_model::ClipContent::Midi { .. } => None,
    });
    let clips: Vec<_> = clips.collect();
    let said = r.messages_since(0).to_vec();
    let _ = std::fs::remove_dir_all(&dir);
    (clips, said)
}

/// The rule: every sample a file holds is recovered from the file's verified origin (the press,
/// 1,000 samples before the latch), never dropped, never moved; a file ending inside or at its
/// lead says part 5's recovery message once, never rule 3.3's notice beside it; only a file that
/// holds nothing recovers nothing.
fn consistent(file: File, clips: &[(i64, i64, i64)], said: &[String]) -> bool {
    let press = LATCH - LEAD as i64;
    let once = |m: &str| said.iter().filter(|s| s.as_str() == m).count() == 1;
    let rule_3_3 = said.iter().any(|s| s.contains("placed before the record start"));
    match (file, clips) {
        (File::Empty, []) => true,
        (File::FromPress, [(start, len, 0)]) => *start == press && *len == (LEAD + AFTER) as i64 && !rule_3_3,
        (File::PartLead, [(start, 400, 0)]) => *start == press && once(&recovered_lead(400)) && !rule_3_3,
        (File::WholeLead, [(start, len, 0)]) => *start == press && *len == LEAD as i64 && once(&recovered_lead(LEAD)) && !rule_3_3,
        _ => false,
    }
}

/// Every crash point the protocol can leave (the plan on disk, what the file holds).
const PROTOCOL: [(Plan, File); 12] = [
    // The latch placed, the descriptor written, no audio yet; neither plan write landed, the
    // decision alone landed, or both landed.
    (Plan::P0, File::Empty),
    (Plan::Decision, File::Empty),
    (Plan::P1, File::Empty),
    // Inside the lead's write.
    (Plan::P0, File::PartLead),
    (Plan::Decision, File::PartLead),
    (Plan::P1, File::PartLead),
    // Exactly at the latch.
    (Plan::P0, File::WholeLead),
    (Plan::Decision, File::WholeLead),
    (Plan::P1, File::WholeLead),
    // Past the latch.
    (Plan::P0, File::FromPress),
    (Plan::Decision, File::FromPress),
    (Plan::P1, File::FromPress),
];

#[test]
fn every_crash_point_of_the_press_lead_recovers_consistently() {
    let estimated = crate::take_origin::ESTIMATED;
    for (k, (plan, file)) in PROTOCOL.into_iter().enumerate() {
        let (clips, said) = recovered(&format!("p{k}"), plan, file);
        assert!(consistent(file, &clips, &said), "crash with {plan:?} on disk and the file {file:?}: recovered {clips:?}, said {said:?}");
        if file != File::Empty {
            // Without the plan's pieces (P0, or the decision alone: its pieces sum to nothing, not
            // the lead) the verified lead is placed linearly from the file's latch, marked and said
            // once; only P1 agrees.
            let n = said.iter().filter(|m| m.as_str() == estimated).count();
            assert_eq!(n, usize::from(plan != Plan::P1), "{plan:?} with {file:?}: the estimate said {n} times: {said:?}");
        }
    }
}

/// A mixed pass recovered beside a plan an older build wrote marking its audio lead dropped
/// (`press_dropped`, read backward-compatibly: ADR 0073 amendment 2026-12-13, part 6) and a take
/// file with no chunk from the latch, its MIDI press kept in the journal (header press, a note
/// pressed before the latch): the recovery says part 5's lost press once, and no other sentence of
/// the loss; the note is placed from the press.
#[test]
fn a_mixed_pass_whose_audio_lead_was_dropped_says_the_lost_press_once_and_places_its_midi() {
    let dir = transit_test_support::TestDir::new("press-crash-mixed-dropped");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let keys = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let path = takes.join("Vox_01.wav");
    let data: Vec<u8> = (0..AFTER).flat_map(|i| (i as f32 / 8_192.0).to_le_bytes()).collect();
    std::fs::write(&path, [transit_audio_io::wav_float_header(1, 48_000, AFTER as u64).unwrap(), data].concat()).unwrap();
    let mut take = Take::new(vox, path, 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    take.press_dropped = true;
    let journal = takes.join(format!("Keys.{}", crate::midi_journal::EXTENSION));
    let press = crate::take_placement::PassPress::new(vec![LeadPiece { at: LATCH - LEAD as i64, len: LEAD as i64 }]);
    let p = Recording {
        takes: vec![take],
        rate: 48_000,
        count_in: Some(0),
        press: Some(press),
        midi_journal: Some(journal.clone()),
        midi_expected: true,
        ..Recording::new(LATCH)
    };
    let latch = crate::midi_journal::Latch { output_frame: 100_000, position: LATCH, device_rate: 48_000, session_rate: 48_000 };
    let rec = |frame, msg, press| crate::midi_journal::Record {
        frame,
        track: keys,
        channel: 0,
        approximate: false,
        msg,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press,
    };
    use crate::midi_take::Msg;
    let records = [rec(99_800, Msg::NoteOn { pitch: 60, velocity: 90 }, true), rec(100_300, Msg::NoteOff { pitch: 60, velocity: 0 }, false)];
    let mut w = crate::midi_journal::Writer::new(journal);
    w.append(&crate::midi_journal::Header::new(latch, &p, None, vec![keys]), &records, records.len()).unwrap();
    w.flush().unwrap();
    drop(w);
    let a = Autosaver::new(root.clone());
    a.write(e.session_arc(), None, Some(p));
    drop(a);
    let mut left = leftovers(&root);
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0)).unwrap();
    assert!(result.refused.is_none(), "{result:?}");
    let midi: Vec<(i64, usize)> = r
        .session()
        .track(keys)
        .unwrap()
        .clips()
        .iter()
        .filter_map(|c| match &c.content {
            transit_model::ClipContent::Midi { sequence } => Some((c.start, sequence.notes.len())),
            transit_model::ClipContent::Audio { .. } => None,
        })
        .collect();
    assert_eq!(midi, vec![(LATCH - LEAD as i64, 1)], "one MIDI clip from the press with its note");
    let said = r.messages_since(0).to_vec();
    let lost = "Recording starts slightly after you pressed Record. The earlier audio was unavailable.";
    assert_eq!(said.iter().filter(|m| m.as_str() == lost).count(), 1, "the lost press said once, in part 5's words: {said:?}");
    assert!(!said.iter().any(|m| m.contains("was not kept")), "no other sentence of the same loss: {said:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// One pass, two takes: Vox's plan entry marks its lead dropped beside a file with no chunk (placed
/// from the plan's latch, unverified), Bass's file verifies a lost press (PRESS_LOST, zero lead).
/// Reconciliation says the lost press for Bass; recovery's own lost press for the dropped plan
/// entry is the same outcome of the same pass: part 5's text is said once, never twice, and the
/// unverified start once; both takes are placed from the latch, nothing dropped.
#[test]
fn a_dropped_plan_entry_beside_a_verified_lost_press_says_the_lost_press_once() {
    let dir = transit_test_support::TestDir::new("press-crash-dropped-beside-lost");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let mut track = |name: &str| TrackId(e.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let (vox, bass) = (track("Vox"), track("Bass"));
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let data: Vec<u8> = (0..AFTER).flat_map(|i| (i as f32 / 8_192.0).to_le_bytes()).collect();
    let vox_path = takes.join("Vox_01.wav");
    std::fs::write(&vox_path, [transit_audio_io::wav_float_header(1, 48_000, AFTER as u64).unwrap(), data.clone()].concat()).unwrap();
    let bass_path = takes.join("Bass_01.wav");
    let origin = TakeOrigin {
        flags: flags::FINALIZED | flags::PRESS_LOST,
        pass: transit_model::PassId::from_bits(PASS).bits().to_le_bytes(),
        member: 1,
        session_rate: 48_000,
        latch: LATCH,
        lead_frames: 0,
        transport: TRANSPORT,
        latch_output_frame: OUTPUT_FRAME,
        track: bass.0,
        file_rate: 48_000,
    };
    let header = transit_audio_io::take_origin::wav_float_header(1, 48_000, AFTER as u64, &origin.encode()).unwrap();
    std::fs::write(&bass_path, [header, data].concat()).unwrap();
    let mut a = Take::new(vox, vox_path, 1);
    a.placement = Some(ResolvedPlacement::ZERO);
    a.press_dropped = true;
    let mut b = Take::new(bass, bass_path, 1);
    b.placement = Some(ResolvedPlacement::ZERO);
    b.press_frames = Some(0);
    let p = Recording {
        takes: vec![a, b],
        rate: 48_000,
        count_in: Some(0),
        pass_id: Some(transit_model::PassId::from_bits(PASS)),
        press_format: true,
        latch_id: Some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME }),
        ..Recording::new(LATCH)
    };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(p));
    drop(w);
    let mut left = leftovers(&root);
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0)).unwrap();
    assert!(result.refused.is_none(), "{result:?}");
    let mut clips: Vec<(i64, i64)> = r.session().tracks.iter().flat_map(|t| t.clips().iter()).map(|c| (c.start, c.length)).collect();
    clips.sort_unstable();
    assert_eq!(clips, vec![(LATCH, AFTER as i64); 2], "both takes placed from the latch, every frame kept");
    let said = r.messages_since(0).to_vec();
    let count = |m: &str| said.iter().filter(|s| s.as_str() == m).count();
    assert_eq!(count(crate::take_origin::LOST), 1, "the lost press said once for the pass, never twice: {said:?}");
    assert_eq!(count(crate::take_origin::UNVERIFIED), 1, "the unverified start said once: {said:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Negative control (the old incorrect-placement counterexample, kept: amendment 2026-12-13, 9):
/// the earlier protocol dropped the lead and wrote from the latch at once, and rewrote the plan
/// after: a crash between the two leaves a plan naming the lead beside a file from the latch with
/// no chunk, which recovers early by the lead, unsaid. The rule above rejects it.
#[test]
fn the_immediate_rewrite_leaves_a_crash_point_that_recovers_early_and_unsaid() {
    let (clips, said) = recovered("immediate", Plan::Legacy, File::LegacyFromLatch);
    assert_eq!(clips, vec![(LATCH - LEAD as i64, AFTER as i64, 0)], "placed early by the lead");
    assert!(!consistent(File::LegacyFromLatch, &clips, &said));
}

/// The judge's finding C, discharged by the chunk: the plan prepared before the latch (P0) carries
/// the host's estimate of the start (`Recording.start` from the playhead when Record was admitted),
/// not the applied latch; the take file's descriptor carries the actual latch, so a crash before
/// any later plan write recovers the take from its true latch (48,000, its lead before it), not
/// from the estimate 47,900.
#[test]
fn a_crash_before_the_applied_start_is_written_recovers_at_the_true_latch() {
    let (clips, _) = recovered_with_start("p0-estimate", Plan::P0, File::FromPress, LATCH - 100);
    assert_eq!(clips, vec![(LATCH - LEAD as i64, (LEAD + AFTER) as i64, 0)], "placed from the true latch, not the P0 plan's estimate");
}

/// Test 8.1's matrix row "valid `L > 0`, plan says dropped: keep the lead present in the file":
/// a take whose file verifies a 1,000-frame lead beside a plan that marks the lead dropped is
/// placed from its verified origin, and recovery never says the press was lost (the file holds
/// its lead): only a take with no verified origin is.
#[test]
fn a_verified_lead_beside_a_plan_that_dropped_it_is_placed_and_never_said_lost() {
    let dir = transit_test_support::TestDir::new("press-crash-verified-dropped");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let path = takes.join("Vox_01.wav");
    let pass = transit_model::PassId::from_bits(PASS);
    let origin = TakeOrigin {
        flags: flags::FINALIZED,
        pass: pass.bits().to_le_bytes(),
        member: 0,
        session_rate: 48_000,
        latch: LATCH,
        lead_frames: LEAD as u64,
        transport: TRANSPORT,
        latch_output_frame: OUTPUT_FRAME,
        track: vox.0,
        file_rate: 48_000,
    };
    let frames = LEAD + AFTER;
    let data: Vec<u8> = (0..frames).flat_map(|i| (i as f32 / 8_192.0).to_le_bytes()).collect();
    let header = transit_audio_io::take_origin::wav_float_header(1, 48_000, frames as u64, &origin.encode()).unwrap();
    std::fs::write(&path, [header, data].concat()).unwrap();
    let mut take = Take::new(vox, path, 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    take.press_dropped = true;
    let p = Recording { takes: vec![take], rate: 48_000, count_in: Some(0), pass_id: Some(pass), press_format: true, ..Recording::new(LATCH) };
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(p));
    drop(w);
    let mut left = leftovers(&root);
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0)).unwrap();
    assert!(result.refused.is_none(), "{result:?}");
    let clips: Vec<(i64, i64)> = r.session().track(vox).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
    assert_eq!(clips, vec![(LATCH - LEAD as i64, frames as i64)], "placed from its verified origin, its lead kept");
    let said = r.messages_since(0).to_vec();
    assert!(
        !said.iter().any(|m| m.contains("was not kept") || m.contains("The earlier audio was unavailable")),
        "the kept lead is never said lost: {said:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
