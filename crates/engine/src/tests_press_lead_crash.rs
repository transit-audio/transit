//! ADR 0073 rules 3.12 and 3.13, the coordinator's ruling 1: a crash at any point of a punch's
//! press lead protocol recovers the take either with a lead its file holds, or at its latch marked
//! approximate (said), or not at all (the writer held everything): never early and unmarked.
//!
//! The protocol's order on disk, as built: the plan prepared (P0, no lead) while the writer holds
//! every sample; the plan naming the lead (P1); then either Main confirms once P1 has landed and
//! the file is written from the press (C), or the hold expires and Main rewrites the plan without
//! the lead, marked dropped (P2), and only once P2 has landed is the writer released to write
//! from the latch (R) (`record::press`, `host::press`). Each crash point is a pair (the plan on
//! disk, what the file holds); every pair the protocol can leave is recovered here.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::io::Take;
use crate::take_placement::{LeadPiece, ResolvedPlacement};
use serde_json::json;
use transit_model::TrackId;

const LATCH: i64 = 48_000;
const LEAD: usize = 1_000;
const AFTER: usize = 4_800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// Prepared: no lead.
    P0,
    /// Names the lead.
    P1,
    /// Rewritten without the lead, marked dropped.
    P2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum File {
    /// Nothing written (the writer holds).
    Empty,
    /// From the press: the lead, then the take.
    FromPress,
    /// From the latch.
    FromLatch,
    /// From the press, cut off inside the lead (400 of its 1,000 frames).
    PartLead,
}

/// What a recovery left: each clip's (start, length, offset) and whether the dropped lead was said.
fn recovered(tag: &str, plan: Plan, file: File) -> (Vec<(i64, i64, i64)>, bool) {
    recovered_with_start(tag, plan, file, LATCH)
}

/// [`recovered`] with the plan's `Recording.start` as written (`start`, the latch or an estimate).
fn recovered_with_start(tag: &str, plan: Plan, file: File, start: i64) -> (Vec<(i64, i64, i64)>, bool) {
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
        File::FromLatch => AFTER,
        File::PartLead => 400,
    };
    let data: Vec<u8> = (0..frames).flat_map(|i| (i as f32 / 8_192.0).to_le_bytes()).collect();
    std::fs::write(&path, [transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap(), data].concat()).unwrap();
    let mut take = Take::new(vox, path.clone(), 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    match plan {
        Plan::P0 => {}
        Plan::P1 => take.press_lead = vec![LeadPiece { at: LATCH - LEAD as i64, len: LEAD as i64 }],
        Plan::P2 => take.press_dropped = true,
    }
    let p = Recording { takes: vec![take], rate: 48_000, count_in: Some(0), ..Recording::new(start) };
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
    let dropped = crate::take_placement::press_dropped_note(&["Vox".to_string()], None, false);
    let said = r.messages_since(0).contains(&dropped);
    let _ = std::fs::remove_dir_all(&dir);
    (clips, said)
}

/// The rule: every sample a file holds is recovered, never dropped: with its lead where the file
/// holds it (the clip from the file's first sample at the press), or at its latch and said; only a
/// file that holds nothing recovers nothing (a crash while the writer held everything loses that
/// audio); an early clip unsaid never is.
fn consistent(file: File, clips: &[(i64, i64, i64)], said: bool) -> bool {
    match (file, clips) {
        (File::Empty, []) => true,
        (File::FromPress, [(start, len, 0)]) => *start == LATCH - LEAD as i64 && *len == (LEAD + AFTER) as i64,
        (File::PartLead, [(start, 400, 0)]) => *start == LATCH - LEAD as i64,
        (File::FromLatch, [(start, len, 0)]) => *start == LATCH && *len == AFTER as i64 && said,
        _ => false,
    }
}

/// Every crash point the protocol can leave (the plan on disk, what the file holds).
const PROTOCOL: [(Plan, File); 6] = [
    // Before P1 lands: the writer holds.
    (Plan::P0, File::Empty),
    // P1 landed, not yet confirmed, or the hold expired and P2 is not yet on disk.
    (Plan::P1, File::Empty),
    // Confirmed: the lead written.
    (Plan::P1, File::FromPress),
    // Confirmed, the crash inside the lead's write.
    (Plan::P1, File::PartLead),
    // P2 landed, the writer not yet released.
    (Plan::P2, File::Empty),
    // Released: written from the latch.
    (Plan::P2, File::FromLatch),
];

#[test]
fn every_crash_point_of_the_press_lead_recovers_consistently() {
    for (k, (plan, file)) in PROTOCOL.into_iter().enumerate() {
        let (clips, said) = recovered(&format!("p{k}"), plan, file);
        assert!(consistent(file, &clips, said), "crash with {plan:?} on disk and the file {file:?}: recovered {clips:?}, said {said}");
    }
}

/// A mixed pass recovered with its audio lead dropped (P2, the file from the latch) and its MIDI
/// press kept in the journal (header press, a note pressed before the latch): the recovery says
/// once which audio was not kept, on which track, and that the MIDI from the press was kept (N7
/// judgment section 3: one report per pass, each reason once); the note is placed from the press.
#[test]
fn a_mixed_pass_whose_audio_lead_was_dropped_says_which_audio_and_that_its_midi_was_kept() {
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
    let rec =
        |frame, msg, press| crate::midi_journal::Record { frame, track: keys, channel: 0, approximate: false, msg, lead: 0, unmapped: false, press };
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
    let want = crate::take_placement::press_dropped_note(&["Vox".to_string()], None, true);
    assert_eq!(
        want, "The audio on Vox starts at the punch: the audio from the Record press was not kept. The MIDI from the Record press was kept.",
        "the exact text"
    );
    assert_eq!(said.iter().filter(|m| **m == want).count(), 1, "said once: {said:?}");
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        crate::take_placement::press_dropped_note(&["Vox".to_string(), "Gtr".to_string()], Some("the recovery plan could not be written"), false),
        "The audio on Vox, Gtr starts at the punch: the audio from the Record press was not kept (the recovery plan could not be written).",
        "audio only, two tracks, with the reason"
    );
}

/// Negative control: the earlier protocol dropped the lead and wrote from the latch at once, and
/// rewrote the plan after: a crash between the two leaves P1 beside a file from the latch, which
/// recovers early by the lead, unsaid. The rule above rejects it.
#[test]
fn the_immediate_rewrite_leaves_a_crash_point_that_recovers_early_and_unsaid() {
    let (clips, said) = recovered("immediate", Plan::P1, File::FromLatch);
    assert_eq!(clips, vec![(LATCH - LEAD as i64, AFTER as i64, 0)], "placed early by the lead");
    assert!(!said);
    assert!(!consistent(File::FromLatch, &clips, said));
}

/// The judge's finding C: the plan prepared before the latch (P0) carries the host's estimate of
/// the start (`Recording.start` from the playhead when Record was admitted, `host/recording.rs`),
/// not the applied latch, which only a later plan write carries (`host/autosave.rs`). A crash
/// before that write leaves a file whose anchor is nowhere on disk, and the take lands at the
/// estimate. The requirement stated here (placed at the true latch, 48,000, not at the estimate
/// 47,900) cannot hold until the take file carries its latch: the chunk the judge recommends for
/// rule 3.12, pending its amendment and the maintainer's word. Ignored until then; it fails today.
#[test]
#[ignore = "fails until the take file carries its latch (ADR 0073 rule 3.12 amendment, the press-lead chunk): the P0 plan's start is the host's estimate"]
fn a_crash_before_the_applied_start_is_written_recovers_at_the_true_latch() {
    let (clips, _) = recovered_with_start("p0-estimate", Plan::P0, File::FromLatch, LATCH - 100);
    assert_eq!(clips, vec![(LATCH, AFTER as i64, 0)], "placed at the true latch, not the P0 plan's estimate");
}

/// Test 8.1's matrix row "valid `L > 0`, plan says dropped: keep the lead present in the file":
/// a take whose file verifies a 1,000-frame lead beside a plan that marks the lead dropped is
/// placed from its verified origin, and recovery never says the audio from the press was not
/// kept (the file holds it): only a take with no verified origin is named by that notice.
#[test]
fn a_verified_lead_beside_a_plan_that_dropped_it_is_placed_and_never_said_not_kept() {
    use transit_audio_io::take_origin::{TakeOrigin, flags};
    let dir = transit_test_support::TestDir::new("press-crash-verified-dropped");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&takes).unwrap();
    let path = takes.join("Vox_01.wav");
    let pass = transit_model::PassId::from_bits(0x73);
    let origin = TakeOrigin {
        flags: flags::FINALIZED,
        pass: pass.bits().to_le_bytes(),
        member: 0,
        session_rate: 48_000,
        latch: LATCH,
        lead_frames: LEAD as u64,
        transport: 7,
        latch_output_frame: 100_000,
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
    assert!(!said.iter().any(|m| m.contains("was not kept")), "the kept lead is never said not kept: {said:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
