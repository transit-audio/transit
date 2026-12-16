//! ADR 0073 amendment 2026-12-13, test 8.1, group 1's converted-rate and wrap variants (the N7
//! judgment's "converted rates both directions, 1, 147, 1,000, 1,919 and 4,410 frames ... and wrap"):
//! every write prefix of the REAL take writer's punch take, its file at 44.1 kHz under a 48 kHz
//! session and at 48 kHz under a 44.1 kHz session, and a lead that crosses the loop's wrap, crossed
//! with the plans the disk can hold, recovered through the real autosave recovery. The oracle is
//! absolute: each clip's start, length and file offset, the file's samples, what is said once.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{CHANNELS, Desc, OUTPUT_FRAME, PASS, TRANSPORT, crash_points, prefix, sample, state};
use serde_json::json;
use std::path::PathBuf;
use transit_audio_io::take_origin::flags;
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, leftovers, recover};
use transit_engine::io::{Recording, Take};
use transit_engine::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use transit_model::{ClipContent, PassId, TrackId};
use transit_playback::record::press::{PassOrigin, PressDecision};
use transit_playback::record::write_log::{PunchTake, Step, WriteCall, punch_take_writes};
use transit_time::{Range, SampleRate};

const ESTIMATED: &str = transit_engine::take_placement::PRESS_ESTIMATED_NOTE;

/// The plans of this group: the decision landed (agreeing pieces), prepared (no latch, the host's
/// estimate as its start), and none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    Decided,
    Prepared,
    Missing,
}

/// One pass: the file's and the session's rate, the latch (session samples), the raw lead (file
/// frames), the plan's agreeing pieces (session samples) and the loop.
struct Pass {
    name: String,
    file_rate: u32,
    session_rate: u32,
    latch: i64,
    lead: u64,
    pieces: Vec<LeadPiece>,
    cycle: Option<Range>,
}

fn writes(track: TrackId, p: &Pass, steps: &[Step]) -> Vec<WriteCall> {
    let decision =
        PressDecision { flags: flags::FINALIZED, lead_frames: p.lead, latch: p.latch, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let origin = PassOrigin { pass: PassId::from_bits(PASS), session_rate: p.session_rate };
    let take = PunchTake { track, channels: CHANNELS, file_rate: p.file_rate, member: 0, origin, decision };
    punch_take_writes(&take, steps, sample).expect("the writer accepts the script")
}

/// What a recovery left: the audio clips as (file offset, start, length), a take's clips that
/// continue one another merged into one span.
#[derive(Debug)]
struct Recovered {
    clips: Vec<(i64, i64, i64)>,
    said: Vec<String>,
    named: bool,
    refused: Option<String>,
    after: Option<Vec<u8>>,
}

fn new_session(session_rate: u32) -> (Engine, TrackId) {
    let mut e = Engine::default();
    e.session_mut().sample_rate = SampleRate::new(session_rate).unwrap();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    (e, vox)
}

fn recover_with(tag: &str, p: &Pass, kind: Plan, bytes: Option<&[u8]>) -> Recovered {
    let dir = transit_test_support::TestDir::new(&format!("crash-enum-rates-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let (e, vox) = new_session(p.session_rate);
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let path: PathBuf = folder.join("Vox_01.wav");
    if let Some(b) = bytes {
        std::fs::write(&path, b).unwrap();
    }
    let decided = kind == Plan::Decided;
    let mut take = Take::new(vox, path.clone(), CHANNELS);
    take.placement = Some(ResolvedPlacement::ZERO);
    if decided {
        take.press_frames = Some(p.lead);
        take.press_lead.clone_from(&p.pieces);
    }
    let plan = (kind != Plan::Missing).then(|| Recording {
        takes: vec![take],
        rate: p.file_rate,
        count_in: Some(0),
        cycle: p.cycle,
        pass_id: Some(PassId::from_bits(PASS)),
        press_format: true,
        latch_id: decided.then_some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME }),
        ..Recording::new(if decided { p.latch } else { p.latch - 100 })
    });
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, plan);
    drop(w);
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one leftover");
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0)).unwrap_or_else(|e| panic!("{tag}: recovery failed: {e}"));
    let mut v: Vec<(Option<u32>, i64, i64, i64)> = r
        .session()
        .tracks
        .iter()
        .flat_map(|t| t.playlists.iter().flat_map(|pl| pl.clips.iter()))
        .filter(|c| matches!(c.content, ClipContent::Audio { .. }))
        .map(|c| (c.take, c.start, c.length, c.source_offset()))
        .collect();
    v.sort_unstable();
    let mut clips: Vec<(Option<u32>, i64, i64, i64)> = Vec::new();
    for c in v {
        match clips.last_mut() {
            Some(m) if m.0 == c.0 && m.1 + m.2 == c.1 && m.3 + m.2 == c.3 => m.2 += c.2,
            _ => clips.push(c),
        }
    }
    let shown = path.display().to_string();
    let said = r.messages_since(0).to_vec();
    let unplaced: Vec<String> = r.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
    let named = said.iter().chain(&result.missing).chain(&unplaced).any(|s| s.contains(&shown));
    let mut clips: Vec<(i64, i64, i64)> = clips.into_iter().map(|c| (c.3, c.1, c.2)).collect();
    clips.sort_by_key(|c| c.0);
    let out = Recovered { clips, said, named, refused: result.refused.clone(), after: std::fs::read(&path).ok() };
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The file's samples, decoded at its own rate, are the writer's for its first `frames`.
fn samples_hold(r: &Recovered, frames: u64) -> bool {
    let Some(bytes) = &r.after else { return false };
    let Ok((_, d)) = transit_audio_io::decode(bytes, Some("wav")) else { return false };
    d.channels.len() == CHANNELS && (0..frames).all(|f| (0..CHANNELS).all(|c| d.channels[c].get(f as usize) == Some(&sample(f, c))))
}

/// Every crash point of `steps` under every plan, each checked against `expected` (the clips a
/// placeable file of `frames` frames gives under the decided plan, and under a plan that places it
/// linearly from its verified origin).
fn enumerate(p: &Pass, steps: &[Step], expected: &dyn Fn(Plan, u64) -> Vec<(i64, i64, i64)>) -> usize {
    let (_, vox) = new_session(p.session_rate);
    let calls = writes(vox, p, steps);
    let mut n = 0;
    for (k, torn) in crash_points(&calls) {
        let file = prefix(&calls, k, torn);
        let (desc, frames) = state(&calls, &file);
        for kind in [Plan::Decided, Plan::Prepared, Plan::Missing] {
            let tag = format!("{}-{k}-{}-{kind:?}", p.name, torn.unwrap_or(0));
            let bytes = (k > 0 || torn.is_some()).then_some(file.as_slice());
            let r = recover_with(&tag, p, kind, bytes);
            let ctx = format!("{tag}: descriptor {desc:?}, {frames} frames: {r:?}");
            if desc != Desc::NoHeader {
                assert!(r.after.is_some(), "the take file is kept: {ctx}");
            }
            assert!(r.refused.is_none(), "{ctx}");
            let placeable = desc == Desc::Final && frames > 0 && kind != Plan::Missing;
            if !placeable {
                assert!(r.clips.is_empty(), "no clip invented: {ctx}");
                if frames > 0 {
                    assert!(r.named, "the kept file is named with its path: {ctx}");
                }
            } else {
                assert_eq!(r.clips, expected(kind, frames), "placed from its verified origin: {ctx}");
                assert!(samples_hold(&r, frames), "the file's samples are the writer's: {ctx}");
                let estimated = r.said.iter().filter(|m| m.as_str() == ESTIMATED).count();
                assert_eq!(estimated, usize::from(kind != Plan::Decided), "estimated said once exactly without the agreeing plan: {ctx}");
                let placed = r.clips.iter().map(|c| c.2).sum();
                crate::crash_enum_audio_tests::recovered_lead_said(&r.said, placed, p.session_rate, frames, p.lead, &ctx);
                assert!(!r.said.iter().any(|m| m.contains("was not kept")), "{ctx}");
            }
            n += 1;
        }
    }
    n
}

/// `n` file frames at `from` in a session at `to`, rounded to the nearest session sample (half
/// up), as `take_origin::q` converts; checked against the values its own test pins.
fn q(n: u64, from: u32, to: u32) -> i64 {
    i64::try_from((u128::from(n) * u128::from(to) * 2 + u128::from(from)) / (u128::from(from) * 2)).unwrap()
}

#[test]
fn the_oracles_conversion_is_the_pinned_one() {
    for (n, up, down) in [(1, 1, 1), (147, 160, 135), (1_000, 1_088, 919), (1_919, 2_089, 1_763), (4_410, 4_800, 4_052)] {
        assert_eq!((q(n, 44_100, 48_000), q(n, 48_000, 44_100)), (up, down), "{n}");
    }
}

/// The five lead lengths, each direction: the clip starts at the latch less the lead's session
/// length (never the raw frames), its length the file's converted length, from file offset zero.
#[test]
fn every_prefix_of_a_converted_rate_punch_take_recovers_from_its_converted_origin_in_both_directions() {
    let mut n = 0;
    for (file_rate, session_rate) in [(44_100, 48_000), (48_000, 44_100)] {
        for lead in [1, 147, 1_000, 1_919, 4_410] {
            let latch = 48_000;
            let len = q(lead, file_rate, session_rate);
            let p = Pass {
                name: format!("{file_rate}-{lead}"),
                file_rate,
                session_rate,
                latch,
                lead,
                pieces: vec![LeadPiece { at: latch - len, len }],
                cycle: None,
            };
            // One frame after the lead (independent read B1): the file ends at exactly L and at L + 1
            // frames, the first post-latch file frame retained exactly once (part 2.7).
            let steps = [Step::Publish, Step::Audio(lead), Step::Audio(1), Step::Header, Step::Audio(600), Step::Header];
            let (_, vox) = new_session(session_rate);
            let calls = writes(vox, &p, &steps);
            let reached: Vec<u64> =
                (0..=calls.len()).map(|k| state(&calls, &prefix(&calls, k, None))).filter(|s| s.0 == Desc::Final).map(|s| s.1).collect();
            assert!(reached.contains(&lead) && reached.contains(&(lead + 1)), "{file_rate}-{lead}: F = L and F = L + 1 reached: {reached:?}");
            let expected = |_: Plan, frames: u64| {
                // The converted length of what the file holds.
                vec![(0, latch - len, q(frames, file_rate, session_rate))]
            };
            n += enumerate(&p, &steps, &expected);
        }
    }
    assert_eq!(n, 474, "every recovery of both directions (review N6: exact)");
}

/// A lead across the loop's wrap (the N7 judgment's counterexample, the audio side whole): loop
/// [48,000, 96,000), press at 95,000, latch at 48,100. The decided plan maps the lead's first 1,000
/// frames to the loop's end and the rest from its start; a plan without the pieces places the file
/// linearly from its verified latch (47,000) and says it is estimated.
#[test]
fn every_prefix_of_a_punch_take_whose_lead_crosses_the_wrap_recovers_its_pieces_or_linearly_said_once() {
    let p = Pass {
        name: "wrap".to_string(),
        file_rate: 48_000,
        session_rate: 48_000,
        latch: 48_100,
        lead: 1_100,
        pieces: vec![LeadPiece { at: 95_000, len: 1_000 }, LeadPiece { at: 48_000, len: 100 }],
        cycle: Some(Range::new(48_000, 96_000)),
    };
    let steps = [Step::Publish, Step::Audio(1_000), Step::Audio(100), Step::Header, Step::Audio(900), Step::Header];
    let expected = |kind: Plan, frames: u64| {
        let f = i64::try_from(frames).unwrap();
        match kind {
            Plan::Decided if f <= 1_000 => vec![(0, 95_000, f)],
            Plan::Decided => vec![(0, 95_000, 1_000), (1_000, 48_000, f - 1_000)],
            _ => vec![(0, 47_000, f)],
        }
    };
    assert_eq!(enumerate(&p, &steps, &expected), 51, "every crash point (review N6: exact)");
}
