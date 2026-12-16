//! ADR 0073 amendment 2026-12-13, test 8.1 at the recovery level for consecutive punches and a
//! cancelled then rearmed punch (the N7 judgment's capture row "cancel, rearm and consecutive
//! punches", carried to recovery): two passes' take files in one recording folder, the later pass's
//! file at every write prefix of the REAL take writer, under its decided or prepared plan, beside
//! the earlier pass's file in each state it can be in at the crash: placed and in the autosave,
//! placed but its autosave never landed, or cancelled before its latch (its creation header only).
//! Each pass is recovered by its own identity and nothing of one is placed as the other's. The
//! oracle is absolute: every clip's start, length and file offset, what is said once, the files.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{
    CHANNELS, Desc, LATCH, LEAD, OTHER_PASS, OUTPUT_FRAME, PASS, RATE, SCRIPT, TRANSPORT, crash_points, prefix, sample, state,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use transit_audio_io::take_origin::flags;
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, leftovers, recover};
use transit_engine::io::{Recording, Take};
use transit_engine::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use transit_model::{ClipContent, PassId, TrackId};
use transit_playback::record::press::{PassOrigin, PressDecision};
use transit_playback::record::write_log::{PunchTake, Step, WriteCall, punch_take_writes};

const ESTIMATED: &str = transit_engine::take_placement::PRESS_ESTIMATED_NOTE;
/// The earlier pass: its own identity, transport run and latch, 1,600 frames from its press.
const A_LATCH: i64 = 20_000;
const A_TRANSPORT: u64 = TRANSPORT - 1;
const A_OUTPUT_FRAME: u64 = OUTPUT_FRAME - 40_000;
const A_STEPS: [Step; 5] = [Step::Publish, Step::Audio(1_000), Step::Header, Step::Audio(600), Step::Header];

/// The earlier pass's state at the crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Earlier {
    /// Placed at its Stop, the autosave holding its clip landed before the later pass began.
    Saved,
    /// Placed at its Stop, but no autosave holding it landed: the disk has its file, and the later
    /// pass's plan.
    Unsaved,
    /// Cancelled before its latch, the later pass rearmed: its creation header only (the writer had
    /// not ended, so the file was not yet removed).
    Cancelled,
}

fn take_writes(track: TrackId, pass: u128, latch: i64, transport: u64, output_frame: u64, steps: &[Step]) -> Vec<WriteCall> {
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch, transport, latch_output_frame: output_frame };
    let origin = PassOrigin { pass: PassId::from_bits(pass), session_rate: RATE };
    let take = PunchTake { track, channels: CHANNELS, file_rate: RATE, member: 0, origin, decision };
    punch_take_writes(&take, steps, sample).expect("the writer accepts the script")
}

fn plan(take: Take, pass: u128, latch: i64, transport: u64, output_frame: u64, decided: bool) -> Recording {
    let mut take = take;
    take.placement = Some(ResolvedPlacement::ZERO);
    if decided {
        take.press_frames = Some(LEAD);
        take.press_lead = vec![LeadPiece { at: latch - LEAD as i64, len: LEAD as i64 }];
    }
    Recording {
        takes: vec![take],
        rate: RATE,
        count_in: Some(0),
        pass_id: Some(PassId::from_bits(pass)),
        press_format: true,
        latch_id: decided.then_some(LatchId { transport, output_frame }),
        ..Recording::new(if decided { latch } else { latch - 100 })
    }
}

/// What a recovery left: the audio clips as (start, length, file offset, file name).
#[derive(Debug)]
struct Recovered {
    clips: Vec<(i64, i64, i64, String)>,
    said: Vec<String>,
    unplaced: Vec<String>,
    refused: Option<String>,
    a_after: Option<Vec<u8>>,
    b_after: Option<Vec<u8>>,
    a_path: String,
}

fn clips(e: &Engine) -> Vec<(i64, i64, i64, String)> {
    let names: std::collections::HashMap<_, _> = e.session().sources.iter().map(|s| (s.id, s.path.clone())).collect();
    let mut v: Vec<_> = e
        .session()
        .tracks
        .iter()
        .flat_map(|t| t.clips().iter())
        .filter_map(|c| match &c.content {
            ClipContent::Audio { source, offset, .. } => {
                let file = names.get(source).map(|p| Path::new(p).file_name().unwrap().to_string_lossy().into_owned()).unwrap_or_default();
                Some((c.start, c.length, *offset, file))
            }
            ClipContent::Midi { .. } => None,
        })
        .collect();
    v.sort();
    v
}

fn canonical_shown(p: &Path) -> String {
    let c = std::fs::canonicalize(p).map_or_else(|_| p.display().to_string(), |c| c.display().to_string());
    c.strip_prefix(r"\\?\").map_or(c.clone(), str::to_string)
}

/// The earlier pass's file in state `a`, the later pass's file `b` (none: not created) under its
/// decided or prepared plan, recovered by a fresh engine.
fn recover_with(tag: &str, a: Earlier, b: Option<&[u8]>, decided: bool) -> Recovered {
    let dir = transit_test_support::TestDir::new(&format!("crash-enum-passes-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let a_path: PathBuf = folder.join("Vox_01.wav");
    let b_path: PathBuf = folder.join("Vox_02.wav");
    let a_calls = take_writes(vox, OTHER_PASS, A_LATCH, A_TRANSPORT, A_OUTPUT_FRAME, &A_STEPS);
    let a_bytes = if a == Earlier::Cancelled { prefix(&a_calls, 1, None) } else { prefix(&a_calls, a_calls.len(), None) };
    std::fs::write(&a_path, &a_bytes).unwrap();
    let mut session = e.session_arc();
    if a == Earlier::Saved {
        // The earlier pass placed and its autosave landed: recovered from its own plan, then
        // autosaved again (the same folder) with the later pass's plan.
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan(Take::new(vox, a_path.clone(), CHANNELS), OTHER_PASS, A_LATCH, A_TRANSPORT, A_OUTPUT_FRAME, true)));
        drop(w);
        let mut first = Engine::default();
        let earlier = leftovers(&root).remove(0);
        let r = recover(&mut first, &earlier).unwrap();
        assert!(r.refused.is_none() && r.missing.is_empty(), "{tag}: the earlier pass placed: {r:?}");
        assert_eq!(clips(&first), vec![(A_LATCH - LEAD as i64, 1_600, 0, "Vox_01.wav".to_string())], "{tag}: the earlier pass");
        session = first.session_arc();
        // The live session's autosave folder holds only its latest write (removed whole, nothing retired).
        std::fs::remove_dir_all(&earlier.dir).unwrap();
    }
    if let Some(b) = b {
        std::fs::write(&b_path, b).unwrap();
    }
    let w = Autosaver::new(root.clone());
    w.write(session, None, Some(plan(Take::new(vox, b_path.clone(), CHANNELS), PASS, LATCH, TRANSPORT, OUTPUT_FRAME, decided)));
    drop(w);
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one leftover");
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0)).unwrap_or_else(|e| panic!("{tag}: recovery failed: {e}"));
    let out = Recovered {
        clips: clips(&r),
        said: r.messages_since(0).to_vec(),
        unplaced: r.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect(),
        refused: result.refused.clone(),
        a_after: std::fs::read(&a_path).ok(),
        b_after: std::fs::read(&b_path).ok(),
        a_path: canonical_shown(&a_path),
    };
    assert_eq!(out.a_after.as_deref(), Some(a_bytes.as_slice()), "{tag}: the earlier pass's file is never changed");
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The later pass's clip from its verified origin (47,000), every frame it holds.
fn later(frames: u64) -> (i64, i64, i64, String) {
    (LATCH - LEAD as i64, i64::try_from(frames).unwrap(), 0, "Vox_02.wav".to_string())
}

fn enumerate(a: Earlier) -> usize {
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let calls = take_writes(vox, PASS, LATCH, TRANSPORT, OUTPUT_FRAME, &SCRIPT);
    let mut n = 0;
    for (k, torn) in crash_points(&calls) {
        let file = prefix(&calls, k, torn);
        let (desc, frames) = state(&calls, &file);
        for decided in [true, false] {
            let tag = format!("{a:?}-{k}-{}-{decided}", torn.unwrap_or(0));
            let bytes = (k > 0 || torn.is_some()).then_some(file.as_slice());
            let r = recover_with(&tag, a, bytes, decided);
            let ctx = format!("{tag}: descriptor {desc:?}, {frames} frames: {r:?}");
            let ctx = ctx.as_str();
            assert!(r.refused.is_none(), "{ctx}");
            if desc != Desc::NoHeader {
                // Kept (recovery repairs only its size fields, as for any take).
                assert_eq!(r.b_after.as_ref().map(Vec::len), Some(file.len()), "the later pass's file is kept: {ctx}");
            }
            let mut expected = Vec::new();
            if a == Earlier::Saved {
                expected.push((A_LATCH - LEAD as i64, 1_600, 0, "Vox_01.wav".to_string()));
            }
            let placed = desc == Desc::Final && frames > 0;
            if placed {
                expected.push(later(frames));
            }
            expected.sort();
            assert_eq!(r.clips, expected, "each pass by its own identity, the earlier never as the later's: {ctx}");
            let said = |path: &str| r.said.iter().filter(|m| m.contains(path)).count();
            // The earlier pass's file: accounted for by the autosave when saved (nothing said); found
            // and said once with its path when its autosave never landed; its cancelled header holds
            // nothing recorded and is said once as found (pinned as observed).
            assert_eq!(
                said(&r.a_path),
                usize::from(a != Earlier::Saved),
                "the earlier pass's file said once exactly when nothing accounts for it: {ctx}"
            );
            // Review N6, pinned as observed (no specific ruling; a task line): said as an UNPLACED
            // RECORDING, in part 5's words, and listed once for discovery, though the cancelled
            // pass's header holds nothing recorded.
            if a != Earlier::Saved {
                let unplaced = format!("A recording could not be placed automatically. Its file was kept at {}.", r.a_path);
                assert_eq!(r.said.iter().filter(|m| **m == unplaced).count(), 1, "said as an unplaced recording: {ctx}");
                let listed = r.unplaced.iter().filter(|u| u.contains("Vox_01.wav\", reason")).collect::<Vec<_>>();
                assert!(listed.len() == 1 && listed[0].contains(transit_engine::autosave::DISCOVERED_TAKE), "listed once for discovery: {ctx}");
            }
            let estimated = r.said.iter().filter(|m| m.as_str() == ESTIMATED).count();
            assert_eq!(estimated, usize::from(placed && !decided), "estimated once exactly for the prepared plan: {ctx}");
            if placed {
                crate::crash_enum_audio_tests::recovered_lead_said(&r.said, i64::try_from(frames).unwrap(), RATE, frames, LEAD, ctx);
            }
            n += 1;
        }
    }
    n
}

#[test]
fn a_later_punchs_every_prefix_beside_an_earlier_pass_placed_and_saved_recovers_each_by_its_own_identity() {
    assert_eq!(enumerate(Earlier::Saved), 52, "every crash point (review N6: exact)");
}

#[test]
fn a_later_punchs_every_prefix_beside_an_earlier_pass_whose_autosave_never_landed_places_only_the_later() {
    assert_eq!(enumerate(Earlier::Unsaved), 52, "every crash point (review N6: exact)");
}

#[test]
fn a_rearmed_punchs_every_prefix_beside_its_cancelled_passs_header_places_only_the_rearmed() {
    assert_eq!(enumerate(Earlier::Cancelled), 52, "every crash point (review N6: exact)");
}
