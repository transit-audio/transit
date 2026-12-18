//! ADR 0073 amendment 2026-12-13, test 8.1 (the crash-prefix enumeration), group 1: an audio-only
//! punch take. Every prefix of the writes the REAL take writer makes (its creation header with the
//! descriptor pending, the finalized descriptor, audio blocks, periodic header rewrites, the last
//! rewrite at Stop; each write whole, and torn inside it) is crossed with every plan the disk can
//! hold at that point and recovered through the real autosave recovery. The oracle is absolute:
//! the clips placed (start, length, file offset), the recovered sample values, what is said (each
//! reason once), and, when nothing is placed, that the file is kept and named with its path.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::json;
use std::path::PathBuf;
use transit_audio_io::take_origin::{self, flags};
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, leftovers, recover};
use transit_engine::io::{Recording, Take};
use transit_engine::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use transit_model::{ClipContent, PassId, TrackId};
use transit_playback::record::press::{PassOrigin, PressDecision};
use transit_playback::record::write_log::{PunchTake, Step, WriteCall, punch_take_writes};

pub(crate) const RATE: u32 = 48_000;
pub(crate) const CHANNELS: usize = 2;
pub(crate) const LATCH: i64 = 48_000;
pub(crate) const LEAD: u64 = 1_000;
pub(crate) const TRANSPORT: u64 = 7;
pub(crate) const OUTPUT_FRAME: u64 = 100_000;
pub(crate) const PASS: u128 = 0x0073_0005_0008_0001_0000_0000_0000_0001;
pub(crate) const OTHER_PASS: u128 = 0x0073_0005_0008_0001_0000_0000_0000_0002;
/// What the writer's estimate of the start was when the plan was prepared (finding C): never the
/// anchor of a verified file.
pub(crate) const ESTIMATE: i64 = LATCH - 100;

const ESTIMATED: &str = transit_engine::take_placement::PRESS_ESTIMATED_NOTE;
const LOST: &str = "Recording starts slightly after you pressed Record. The earlier audio was unavailable.";

/// File frame `f`, channel `c`: distinct, signs mixed, exact in `f32`.
pub(crate) fn sample(f: u64, c: usize) -> f32 {
    let v = (f * 4 + c as u64 + 1) as f32 / 65_536.0;
    if (f + c as u64).is_multiple_of(3) { -v } else { v }
}

/// The real writer's writes for a punch take of track `track` with `decision`.
pub(crate) fn writes(track: TrackId, decision: &PressDecision, steps: &[Step]) -> Vec<WriteCall> {
    let origin = PassOrigin { pass: PassId::from_bits(PASS), session_rate: RATE };
    let take = PunchTake { track, channels: CHANNELS, file_rate: RATE, member: 0, origin, decision: *decision };
    punch_take_writes(&take, steps, sample).expect("the writer accepts the script")
}

/// The file after the first `k` writes, and `torn` bytes of write `k` when given.
pub(crate) fn prefix(calls: &[WriteCall], k: usize, torn: Option<usize>) -> Vec<u8> {
    let mut file = Vec::new();
    let mut put = |w: &WriteCall, n: usize| {
        let at = usize::try_from(w.at).unwrap();
        if file.len() < at + n {
            file.resize(at + n, 0);
        }
        file[at..at + n].copy_from_slice(&w.bytes[..n]);
    };
    for w in &calls[..k] {
        put(w, w.bytes.len());
    }
    if let Some(n) = torn {
        put(&calls[k], n);
    }
    file
}

/// What a prefix holds, read from the bytes the writer wrote (not from the file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Desc {
    /// The creation header is not wholly on disk.
    NoHeader,
    Pending,
    /// The payload is the finalized one.
    Final,
    /// Neither: a torn payload write.
    Torn,
}

pub(crate) fn state(calls: &[WriteCall], file: &[u8]) -> (Desc, u64) {
    let header = &calls[0].bytes;
    if file.len() < header.len() {
        return (Desc::NoHeader, 0);
    }
    let at = header.len() - 8 - take_origin::PAYLOAD_LEN;
    let payload = &file[at..at + take_origin::PAYLOAD_LEN];
    let published = calls.iter().find(|w| w.at == at as u64 && w.bytes.len() == take_origin::PAYLOAD_LEN).map(|w| &w.bytes);
    let desc = if payload == take_origin::pending() {
        Desc::Pending
    } else if published.is_some_and(|p| p.as_slice() == payload) {
        Desc::Final
    } else {
        Desc::Torn
    };
    (desc, ((file.len() - header.len()) / (4 * CHANNELS)) as u64)
}

/// The plans the disk can hold at a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    /// Prepared (P0): the format declared, the pass's identity, no latch, no lead; its start the
    /// host's estimate. Also what is on disk when every later plan write failed.
    Prepared,
    /// The decision landed (P1): the latch's identity, the raw lead and its pieces.
    Decided,
    /// The decision landed, its pieces not yet (the host writes the plan in two autosaves: the
    /// decision, then the pieces; the independent read's F2): the latch's identity and the raw
    /// lead, no pieces. It does not agree (its pieces sum to nothing): placed linearly from the
    /// file's latch, estimated.
    DecisionOnly,
    /// P1 with a lead one frame longer (a disagreeing length).
    WrongLength,
    /// P1 with another transport run's latch identity (a stale latch).
    StaleLatch,
    /// P1 of another pass, the same length (a same-length wrong pass).
    OtherPass,
    /// The lead marked dropped (P2: written only by the removed hold, when it expired or the plan
    /// naming the lead was refused; read backward-compatibly, ADR 0073 amendment part 6).
    Dropped,
    /// No plan at all (the autosave holds the session only).
    Missing,
}

pub(crate) const PLANS: [Plan; 8] =
    [Plan::Prepared, Plan::Decided, Plan::DecisionOnly, Plan::WrongLength, Plan::StaleLatch, Plan::OtherPass, Plan::Dropped, Plan::Missing];

pub(crate) fn plan(kind: Plan, take: Take, lead: u64) -> Option<Recording> {
    let decided = !matches!(kind, Plan::Prepared | Plan::Missing);
    let len = i64::try_from(lead).unwrap() + i64::from(kind == Plan::WrongLength);
    let mut take = take;
    take.placement = Some(ResolvedPlacement::ZERO);
    if decided && kind != Plan::Dropped {
        take.press_frames = Some(lead + u64::from(kind == Plan::WrongLength));
        if len > 0 && kind != Plan::DecisionOnly {
            take.press_lead = vec![LeadPiece { at: LATCH - len, len }];
        }
    }
    take.press_dropped = kind == Plan::Dropped;
    let pass = if kind == Plan::OtherPass { OTHER_PASS } else { PASS };
    let transport = if kind == Plan::StaleLatch { TRANSPORT + 1 } else { TRANSPORT };
    (kind != Plan::Missing).then(|| Recording {
        takes: vec![take],
        rate: RATE,
        count_in: Some(0),
        pass_id: Some(PassId::from_bits(pass)),
        press_format: true,
        latch_id: decided.then_some(LatchId { transport, output_frame: OUTPUT_FRAME }),
        ..Recording::new(if decided { LATCH } else { ESTIMATE })
    })
}

/// What a recovery left.
#[derive(Debug)]
pub(crate) struct Recovered {
    /// The audio clips: (start, length, file offset).
    pub clips: Vec<(i64, i64, i64)>,
    pub said: Vec<String>,
    /// The recording notices said: "<class>: <subject>".
    pub notices: Vec<String>,
    pub missing: Vec<String>,
    pub unplaced: Vec<String>,
    pub refused: Option<String>,
    /// The file's bytes after recovery (None: gone).
    pub after: Option<Vec<u8>>,
    pub path: PathBuf,
}

/// The id the track Vox gets in a fresh engine (the descriptor names its track).
pub(crate) fn vox_id() -> TrackId {
    let mut e = Engine::default();
    TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap())
}

/// A session with the track Vox, the take file `bytes` in its recording folder (none: never
/// created), the plan `p` in the autosave beside it, recovered by a fresh engine.
pub(crate) fn recover_with(tag: &str, bytes: Option<&[u8]>, p: impl FnOnce(TrackId, PathBuf) -> Option<Recording>) -> Recovered {
    let dir = transit_test_support::TestDir::new(&format!("crash-enum-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let vox = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("Vox_01.wav");
    if let Some(b) = bytes {
        std::fs::write(&path, b).unwrap();
    }
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, p(vox, path.clone()));
    drop(w);
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one leftover");
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0)).unwrap_or_else(|e| panic!("{tag}: recovery failed: {e}"));
    let clips = r
        .session()
        .tracks
        .iter()
        .flat_map(|t| t.clips().iter())
        .filter_map(|c| match &c.content {
            ClipContent::Audio { offset, .. } => Some((c.start, c.length, *offset)),
            ClipContent::Midi { .. } => None,
        })
        .collect();
    let unplaced = r.session().unplaced_takes.iter().map(|u| format!("{u:?}")).collect();
    let out = Recovered {
        clips,
        said: r.messages_since(0).to_vec(),
        notices: r.notices().events().map(|ev| format!("{}: {}", ev.class.id.0, ev.subject.name())).collect(),
        missing: result.missing.clone(),
        unplaced,
        refused: result.refused.clone(),
        after: std::fs::read(&path).ok(),
        path: path.clone(),
    };
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Part 5's recovery message (ADR 0073 amendment 2026-12-13), in the record's words, for a file of
/// `frames` complete frames holding its `lead`-frame press lead or its beginning (`0 < F <= L`):
/// `placed` session samples recovered at `rate`, the recording ending at the punch point when
/// `F = L`, before it when `F < L`.
pub(crate) fn recovered_lead(placed: i64, rate: u32, frames: u64, lead: u64) -> String {
    let end = if frames == lead { "at" } else { "before" };
    format!("Recovered {:.2} s from the beginning of this recording. The recording ended {end} the punch point.", placed as f64 / f64::from(rate))
}

/// At recovery of a verified lead, rule 3.3's lead-only notice is never said: part 5's recovery
/// message replaces it, said once exactly when the file ends before or at its latch (`F <= L`),
/// in no other form (L1 of the delta read).
pub(crate) fn recovered_lead_said(said: &[String], placed: i64, rate: u32, frames: u64, lead: u64, ctx: &str) {
    let notice = said.iter().filter(|m| m.contains("placed before the record start")).count();
    assert_eq!(notice, 0, "rule 3.3's notice is replaced at recovery: {ctx}");
    let want = recovered_lead(placed, rate, frames, lead);
    let exact = said.iter().filter(|m| **m == want).count();
    assert_eq!(exact, usize::from(frames <= lead), "part 5's recovery message exactly when F <= L ({want}): {ctx}");
    let any = said.iter().filter(|m| m.contains(" from the beginning of this recording. ")).count();
    assert_eq!(any, exact, "in no other form: {ctx}");
}

/// A file holding audio that recovery did not place is said once with its full path AND listed
/// once (review N6: ruling A requires the listing, so a sentence alone no longer passes); with no
/// plan, listed for discovery with its reason. (The listed entry's path is matched by the file's
/// name: the entry is shown with `Debug`, which doubles a Windows path's separators.)
pub(crate) fn named(r: &Recovered, kind: Plan) -> bool {
    let p = r.path.display().to_string();
    let file = r.path.file_name().unwrap().to_string_lossy().into_owned();
    let said = r.said.iter().filter(|s| s.contains(&p)).count();
    let listed: Vec<&String> = r.unplaced.iter().filter(|u| u.contains(&format!("{file}\", reason"))).collect();
    let reason = kind != Plan::Missing || listed.iter().all(|u| u.contains(transit_engine::autosave::DISCOVERED_TAKE));
    said == 1 && listed.len() == 1 && reason
}

/// The recovered file's samples, decoded, against what the writer wrote for its first `frames`.
pub(crate) fn samples_hold(r: &Recovered, frames: u64) -> bool {
    let Some(bytes) = &r.after else { return false };
    let Ok((_, d)) = transit_audio_io::decode(bytes, Some("wav")) else { return false };
    d.channels.len() == CHANNELS
        && d.channels.iter().all(|ch| ch.len() as u64 >= frames)
        && (0..frames).all(|f| (0..CHANNELS).all(|c| d.channels[c][f as usize] == sample(f, c)))
}

/// The writer's script for the take: its descriptor first, audio in blocks, the size fields
/// rewritten twice while recording and once at Stop (the real writer's order; its periodic
/// rewrite's timing is the wall clock's, so the enumeration places it between blocks).
pub(crate) const SCRIPT: [Step; 10] = [
    Step::Publish,
    Step::Audio(256),
    Step::Audio(256),
    Step::Header,
    Step::Audio(256),
    Step::Audio(256),
    Step::Audio(256),
    Step::Header,
    Step::Audio(320),
    Step::Header,
];

/// Every crash point: each write whole, and each torn (half its bytes, plus 4 so an audio write
/// leaves a partial frame).
pub(crate) fn crash_points(calls: &[WriteCall]) -> Vec<(usize, Option<usize>)> {
    let mut v: Vec<_> = (0..=calls.len()).map(|k| (k, None)).collect();
    for (k, w) in calls.iter().enumerate() {
        if w.bytes.len() > 8 {
            v.push((k, Some(w.bytes.len() / 2 + 4)));
        }
    }
    v
}

/// The expected outcome for a file holding `frames` complete frames under `desc`, the descriptor's
/// lead `lead` (frames) and `lost` (PRESS_LOST), recovered with `kind` on disk.
fn check(tag: &str, kind: Plan, desc: Desc, frames: u64, lead: u64, lost: bool, r: &Recovered) {
    let ctx = format!("{tag}: {kind:?}, descriptor {desc:?}, {frames} frames: recovered {r:?}");
    let ctx = ctx.as_str();
    // Nothing recovery read is ever deleted (the file that existed still exists, its audio intact).
    if desc != Desc::NoHeader {
        assert!(r.after.is_some(), "the take file is kept: {ctx}");
    }
    // A creation header not wholly on disk (or no file) under a plan naming it is reported in
    // `missing` once, and only there (ruling A: sufficient, nothing recorded); with no plan,
    // nothing names it.
    let reported = r.missing.iter().filter(|m| m.contains(&r.path.display().to_string())).count();
    assert_eq!(
        reported,
        usize::from(desc == Desc::NoHeader && kind != Plan::Missing),
        "reported missing exactly for a cut header under a plan: {ctx}"
    );
    let placeable = desc == Desc::Final && frames > 0 && !matches!(kind, Plan::OtherPass | Plan::Missing);
    if !placeable {
        assert!(r.clips.is_empty(), "no clip is invented: {ctx}");
        if frames > 0 {
            // A file holding audio is kept, said with its path and listed, never a silent empty
            // success. A file with no complete frame holds nothing recorded (part 2.7).
            assert!(named(r, kind), "the kept file is said with its path and listed once: {ctx}");
        }
        return;
    }
    let origin = LATCH - i64::try_from(lead).unwrap();
    assert_eq!(r.clips, vec![(origin, i64::try_from(frames).unwrap(), 0)], "placed from its verified origin, every frame it holds: {ctx}");
    assert!(samples_hold(r, frames), "the recovered samples are the ones written: {ctx}");
    assert!(r.refused.is_none(), "{ctx}");
    let once = |s: &str| r.said.iter().filter(|m| m.as_str() == s).count();
    let exact = kind == Plan::Decided && !lost;
    if lost {
        assert_eq!(once(LOST), 1, "the loss is said once: {ctx}");
        assert_eq!(once(ESTIMATED), 0, "{ctx}");
    } else if exact {
        assert_eq!(once(ESTIMATED), 0, "an agreeing plan says nothing estimated: {ctx}");
    } else {
        assert_eq!(once(ESTIMATED), 1, "a placement without its agreeing plan is said estimated once: {ctx}");
    }
    // A file ending before or at its origin's latch: part 5's recovery message, once.
    recovered_lead_said(&r.said, i64::try_from(frames).unwrap(), RATE, frames, lead, ctx);
    // The lost press only in part 5's words, once; no other sentence of the loss.
    let not_kept = r.said.iter().filter(|m| m.contains("was not kept")).count();
    assert_eq!(not_kept, 0, "no other sentence of a lost lead: {ctx}");
    if lead == 0 {
        assert_eq!(once(LOST), 1, "the lost press is said once: {ctx}");
    }
}

/// Every crash point of `steps` crossed with every plan of `plans` (each naming a lead of
/// `plan_lead` frames), checked; returns the recoveries made and the complete frame counts the
/// finalized descriptor's crash points reached, in order, each once.
fn enumerate(tag: &str, decision: &PressDecision, steps: &[Step], plans: &[Plan], plan_lead: u64) -> (usize, Vec<u64>) {
    let mut n = 0;
    let mut reached = Vec::new();
    let calls = writes(vox_id(), decision, steps);
    for (k, torn) in crash_points(&calls) {
        let file = prefix(&calls, k, torn);
        let (desc, frames) = state(&calls, &file);
        if desc == Desc::Final && !reached.contains(&frames) {
            reached.push(frames);
        }
        for &kind in plans {
            let t = format!("{tag}-{k}-{}-{kind:?}", torn.unwrap_or(0));
            let bytes = (k > 0 || torn.is_some()).then_some(file.as_slice());
            let r = recover_with(&t, bytes, |vox, path| plan(kind, Take::new(vox, path, CHANNELS), plan_lead));
            check(&t, kind, desc, frames, decision.lead_frames, decision.flags & flags::PRESS_LOST != 0, &r);
            n += 1;
        }
    }
    reached.sort_unstable();
    (n, reached)
}

/// A punch take written from its press (lead 1,000 frames, then 600 after the latch): every write
/// prefix against every plan.
#[test]
fn every_prefix_of_a_punch_take_written_from_its_press_recovers_by_its_verified_origin() {
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let (n, _) = enumerate("lead", &decision, &SCRIPT, &PLANS, LEAD);
    assert_eq!(n, 208, "every crash point of the script against every plan (review N6: exact, so a shrinking enumeration fails)");
}

/// Review N6, the 0-byte row: the writer creates the take file (`create_new`) before its first
/// write, so a crash between the two leaves an EXISTING file of no bytes (the enumerations above
/// model "nothing written" as no file). Against every plan: nothing placed or refused, the file kept
/// (still 0 bytes, never deleted); under a plan naming it, reported in `missing` once as not a take
/// (as a cut creation header is: ruling A, it holds nothing recorded) and listed nowhere; beside no
/// plan, named nowhere (as a cut header beside no plan). Nothing is said of it under any plan: under
/// the dropped plan (P2, the removed hold's) the lost-press sentence ("Recording starts slightly after
/// you pressed Record...") was once said of it, a sentence about a recording that placed nothing
/// (the coordinator's R1, 2026-12-16): the dropped plan's sentence is said only of a take that placed
/// a clip.
#[test]
fn an_existing_take_file_of_no_bytes_against_every_plan_is_kept_and_placed_nowhere() {
    for kind in PLANS {
        let tag = format!("empty-{kind:?}");
        let r = recover_with(&tag, Some(&[]), |vox, path| plan(kind, Take::new(vox, path, CHANNELS), LEAD));
        let ctx = format!("{tag}: {r:?}");
        assert!(r.clips.is_empty() && r.refused.is_none(), "nothing placed or refused: {ctx}");
        assert_eq!(r.after.as_deref(), Some(&[][..]), "the file kept, still empty: {ctx}");
        assert!(r.unplaced.is_empty(), "listed nowhere: {ctx}");
        let not_a_take = format!("{}: not a take transit recorded", r.path.display());
        let expected: Vec<String> = if kind == Plan::Missing { vec![] } else { vec![not_a_take] };
        assert_eq!(r.missing, expected, "reported missing as not a take exactly under a plan: {ctx}");
        assert!(r.said.is_empty() && r.notices.is_empty(), "nothing said of a take that placed nothing: {ctx}");
    }
}

/// The script that crosses the latch one frame at a time (independent read B1): whole writes end
/// the file at exactly `LEAD - 1`, `LEAD` and `LEAD + 1` frames, the prefixes ADR 0073 part 2.7
/// names ("`0 < F = L` gives the entire surviving lead. At `F = L + 1` the first post-latch file
/// frame is retained exactly once").
pub(crate) const BOUNDARY: [Step; 8] =
    [Step::Publish, Step::Audio(744), Step::Audio(255), Step::Audio(1), Step::Audio(1), Step::Header, Step::Audio(599), Step::Header];

/// Group 1 across the latch: every prefix of [`BOUNDARY`] against every plan, and at F = L - 1,
/// L and L + 1 under every placeable plan: one clip at the press, its length F from file offset 0
/// (file frame L, the first after the latch, inside it exactly once: neither dropped nor
/// duplicated), the file decoding to exactly F frames, each the writer's, and the lead-only notice
/// exactly when F <= L.
#[test]
fn every_prefix_crossing_the_latch_frame_by_frame_keeps_the_first_post_latch_frame_exactly_once() {
    let decision = PressDecision { flags: flags::FINALIZED, lead_frames: LEAD, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let (n, reached) = enumerate("edge", &decision, &BOUNDARY, &PLANS, LEAD);
    assert_eq!(reached, vec![0, 372, 744, 872, LEAD - 1, LEAD, LEAD + 1, 1_301, 1_600], "the complete frame counts the script reaches");
    // Eleven writes (the creation header, the descriptor, five audio writes, two header rewrites
    // of two writes each: the header up to the descriptor, then the 8-byte `data` chunk header):
    // twelve whole prefixes and seven torn (an 8-byte write, one frame or the `data` chunk header,
    // is not torn: it has no half plus four bytes).
    let calls = writes(vox_id(), &decision, &BOUNDARY);
    assert_eq!(crash_points(&calls).len(), 19, "the crash points of the script");
    assert_eq!(n, 19 * PLANS.len(), "every crash point of the script against every plan");
    for f in [LEAD - 1, LEAD, LEAD + 1] {
        let k = (0..=calls.len()).find(|&k| state(&calls, &prefix(&calls, k, None)) == (Desc::Final, f)).expect("a whole write ends there");
        let file = prefix(&calls, k, None);
        for kind in [Plan::Decided, Plan::DecisionOnly, Plan::Prepared, Plan::WrongLength, Plan::StaleLatch, Plan::Dropped] {
            let tag = format!("edge-{f}-{kind:?}");
            let r = recover_with(&tag, Some(&file), |vox, path| plan(kind, Take::new(vox, path, CHANNELS), LEAD));
            let len = i64::try_from(f).unwrap();
            assert_eq!(r.clips, vec![(LATCH - i64::try_from(LEAD).unwrap(), len, 0)], "{tag}: one clip at the press, every frame once: {r:?}");
            let (_, d) = transit_audio_io::decode(r.after.as_deref().unwrap(), Some("wav")).unwrap();
            for (c, ch) in d.channels.iter().enumerate() {
                assert_eq!(ch.len() as u64, f, "{tag}: the file holds exactly {f} frames on channel {c}");
                assert!((0..f).all(|i| ch[i as usize] == sample(i, c)), "{tag}: each frame the writer's, in order, on channel {c}");
            }
            // "before" at F = 999, "at" at F = 1,000, nothing at F = 1,001.
            recovered_lead_said(&r.said, len, RATE, f, LEAD, &format!("{tag}: {:?}", r.said));
        }
    }
}

/// A punch take whose lead was refused (the writer finalized a zero lead, press lost): every prefix
/// against the plans the disk can hold then (prepared; dropped; missing).
#[test]
fn every_prefix_of_a_punch_take_whose_lead_was_refused_recovers_at_its_latch_said_once() {
    let decision = PressDecision {
        flags: flags::FINALIZED | flags::PRESS_LOST,
        lead_frames: 0,
        latch: LATCH,
        transport: TRANSPORT,
        latch_output_frame: OUTPUT_FRAME,
    };
    let steps = [Step::Publish, Step::Audio(300), Step::Header, Step::Audio(300), Step::Header];
    let (n, _) = enumerate("lost", &decision, &steps, &[Plan::Prepared, Plan::Dropped, Plan::Missing], 0);
    assert_eq!(n, 45, "every crash point of the script against every plan (review N6: exact)");
}

/// Independent read N4 (built before the hold was removed): the decided plan (P1, naming the press's
/// lead of 1,000 frames with its pieces) beside a file whose writer finalized a ZERO lead (the
/// press lost). Under the hold only a race left this pair; with the hold gone it is the ordinary
/// crash outcome. The file is authoritative: placed from its latch, every frame, the plan's
/// pieces ignored (the 4.3 row "valid `L = 0`, plan names a positive lead"), the loss said once,
/// nothing estimated. The script crosses F = L + 1 = 1 (the first post-latch frame).
#[test]
fn every_prefix_of_a_zero_lead_take_beside_a_decided_plan_naming_a_lead_recovers_at_its_latch_said_once() {
    let decision = PressDecision {
        flags: flags::FINALIZED | flags::PRESS_LOST,
        lead_frames: 0,
        latch: LATCH,
        transport: TRANSPORT,
        latch_output_frame: OUTPUT_FRAME,
    };
    let steps = [Step::Publish, Step::Audio(1), Step::Audio(299), Step::Header, Step::Audio(300), Step::Header];
    let plans = [Plan::Decided, Plan::DecisionOnly, Plan::WrongLength, Plan::StaleLatch];
    let (n, reached) = enumerate("lost-p1", &decision, &steps, &plans, LEAD);
    assert_eq!(reached, vec![0, 1, 151, 300, 450, 600], "the complete frame counts the script reaches");
    assert_eq!(n, 16 * plans.len(), "every crash point against every decided plan");
}

/// The SHORTENED take's writer: its history began 400 frames after the press, so the file's lead
/// is 600 frames (ADR 0073 rule 3.13: never refused, marked).
const SHORT: u64 = 600;

/// Independent read N4: a file whose lead was SHORTENED (600 of the press's 1,000 frames
/// retained), every prefix of the real writer's bytes (crossing F = 599, 600 and 601), beside the
/// decided plan agreeing with it (placed by its pieces, the shortened beginning said once), beside a
/// decided plan naming the press's full 1,000 frames (disagreeing: linear from the file's verified
/// latch, the shortened beginning and the estimate said once, in one message), beside the prepared
/// plan (the same), and beside none (kept, named with its path). Never placed earlier than the
/// file's own origin, LATCH - 600.
#[test]
fn every_prefix_of_a_shortened_take_beside_a_decided_plan_recovers_from_its_own_origin_said_once() {
    // Part 5's texts, as the record gives them.
    const PRESS_SHORTENED_NOTE: &str = "The beginning of this recording was unavailable. Everything from the earliest available audio was kept.";
    const PRESS_SHORTENED_ESTIMATED_NOTE: &str = "The beginning of this recording was unavailable. Everything from the earliest available audio was kept. Its timing was estimated. Check the start and any loop crossings.";
    let decision = PressDecision {
        flags: flags::FINALIZED | flags::SHORTENED,
        lead_frames: SHORT,
        latch: LATCH,
        transport: TRANSPORT,
        latch_output_frame: OUTPUT_FRAME,
    };
    let steps = [Step::Publish, Step::Audio(599), Step::Audio(1), Step::Audio(1), Step::Header, Step::Audio(399), Step::Header];
    let calls = writes(vox_id(), &decision, &steps);
    let mut reached = Vec::new();
    let mut n = 0;
    // (plan, the lead it names, placed by its own agreeing pieces)
    let plans = [
        (Plan::Decided, SHORT, true),
        (Plan::Decided, LEAD, false),
        (Plan::DecisionOnly, SHORT, false),
        (Plan::Prepared, SHORT, false),
        (Plan::Missing, SHORT, false),
    ];
    for (k, torn) in crash_points(&calls) {
        let file = prefix(&calls, k, torn);
        let (desc, frames) = state(&calls, &file);
        if desc == Desc::Final && !reached.contains(&frames) {
            reached.push(frames);
        }
        for (kind, named_lead, agreeing) in plans {
            let tag = format!("short-{k}-{}-{kind:?}-{named_lead}", torn.unwrap_or(0));
            let bytes = (k > 0 || torn.is_some()).then_some(file.as_slice());
            let r = recover_with(&tag, bytes, |vox, path| plan(kind, Take::new(vox, path, CHANNELS), named_lead));
            n += 1;
            let ctx = format!("{tag}: descriptor {desc:?}, {frames} frames: recovered {r:?}");
            if desc != Desc::NoHeader {
                assert!(r.after.is_some(), "the take file is kept: {ctx}");
            }
            if desc != Desc::Final || frames == 0 || kind == Plan::Missing {
                assert!(r.clips.is_empty(), "no clip is invented: {ctx}");
                if frames > 0 {
                    assert!(named(&r, kind), "the kept file is said with its path and listed once: {ctx}");
                }
                continue;
            }
            let short = i64::try_from(SHORT).unwrap();
            assert_eq!(r.clips, vec![(LATCH - short, i64::try_from(frames).unwrap(), 0)], "placed from the file's own origin: {ctx}");
            assert!(samples_hold(&r, frames), "the recovered samples are the ones written: {ctx}");
            assert!(r.refused.is_none(), "{ctx}");
            let count = |s: &str| r.said.iter().filter(|m| m.as_str() == s).count();
            let (said, unsaid) = if agreeing {
                (PRESS_SHORTENED_NOTE, PRESS_SHORTENED_ESTIMATED_NOTE)
            } else {
                (PRESS_SHORTENED_ESTIMATED_NOTE, PRESS_SHORTENED_NOTE)
            };
            assert_eq!(count(said), 1, "the shortened beginning said once: {ctx}");
            assert_eq!(count(unsaid), 0, "{ctx}");
            assert_eq!(count(ESTIMATED), 0, "the estimate is said inside the shortened message, never apart: {ctx}");
            assert_eq!(count(LOST), 0, "a shortened lead is not a lost press: {ctx}");
            assert!(!r.said.iter().any(|m| m.contains("was not kept")), "{ctx}");
            recovered_lead_said(&r.said, i64::try_from(frames).unwrap(), RATE, frames, SHORT, &ctx);
        }
    }
    reached.sort_unstable();
    assert_eq!(reached, vec![0, 300, 599, 600, 601, 801, 1_000], "the complete frame counts the script reaches");
    assert_eq!(n, 17 * plans.len(), "every crash point against every plan");
}
