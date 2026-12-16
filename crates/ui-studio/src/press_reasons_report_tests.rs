//! ADR 0073 amendment 2026-12-13, part 5 (independent read N1): the reasons a press lead's
//! reconciliation gives reach the musician, through the pass's report on the status line, once
//! each, at completion (Stop) and at crash recovery; a second recovery of the same leftover says
//! each once again, never twice. The take files are the REAL writer's bytes (its write log), or,
//! for a file whose origin cannot be verified, the recorder's plain header without the chunk.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{CHANNELS, LATCH, OUTPUT_FRAME, PASS, RATE, TRANSPORT, prefix, sample, writes};
use crate::{Services, StudioApp};
use serde_json::json;
use std::path::PathBuf;
use transit_audio_io::take_origin::flags;
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, leftovers};
use transit_engine::io::{Recording, Take};
use transit_engine::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use transit_model::{PassId, TrackId};
use transit_playback::record::press::PressDecision;
use transit_playback::record::write_log::Step;

// Part 5's texts, as the record gives them.
const ESTIMATED: &str = "Your recording was kept from the Record press. Its timing was estimated. Check the start and any loop crossings.";
const SHORTENED: &str = "The beginning of this recording was unavailable. Everything from the earliest available audio was kept.";
const SHORTENED_ESTIMATED: &str = "The beginning of this recording was unavailable. Everything from the earliest available audio was kept. \
     Its timing was estimated. Check the start and any loop crossings.";
const LOST: &str = "Recording starts slightly after you pressed Record. The earlier audio was unavailable.";
const UNVERIFIED: &str = "The recording was kept, but its original start could not be verified. Check its position.";

/// The file a punch take's writer left: `lead` frames of lead under `flags`, then 400 after the
/// latch, the size fields rewritten at Stop.
fn written(track: TrackId, flags: u16, lead: u64) -> Vec<u8> {
    let decision =
        PressDecision { flags: flags::FINALIZED | flags, lead_frames: lead, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let steps = [Step::Publish, Step::Audio(lead.max(1)), Step::Audio(400), Step::Header];
    let calls = writes(track, &decision, &steps);
    prefix(&calls, calls.len(), None)
}

/// The file a punch take's writer left when the process ended before the latch: `frames` of its
/// 1,000-frame lead and nothing after.
fn lead_only(track: TrackId, frames: u64) -> Vec<u8> {
    let decision =
        PressDecision { flags: flags::FINALIZED, lead_frames: 1_000, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let calls = writes(track, &decision, &[Step::Publish, Step::Audio(frames), Step::Header]);
    prefix(&calls, calls.len(), None)
}

/// A take file with no take-origin chunk (stripped, or written without one): the recorder's
/// plain header, then 1,000 frames.
fn chunkless() -> Vec<u8> {
    let mut bytes = transit_audio_io::wav_float_header(CHANNELS, RATE, 1_000).unwrap();
    for f in 0..1_000u64 {
        for c in 0..CHANNELS {
            bytes.extend_from_slice(&sample(f, c).to_le_bytes());
        }
    }
    bytes
}

/// What the plan says of the pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// The decision landed: the latch's identity, the raw lead `lead` and its pieces.
    Decided(u64),
    /// Prepared: the format declared, no latch, the host's estimate as its start.
    Prepared,
    /// Prepared, then the latch's identity written, the lead marked dropped (the hold era's P2).
    Dropped,
}

fn plan(kind: Plan, track: TrackId, path: PathBuf) -> Recording {
    let mut take = Take::new(track, path, CHANNELS);
    take.placement = Some(ResolvedPlacement::ZERO);
    let latch = !matches!(kind, Plan::Prepared);
    if let Plan::Decided(lead) = kind {
        take.press_frames = Some(lead);
        let len = i64::try_from(lead).unwrap();
        if len > 0 {
            take.press_lead = vec![LeadPiece { at: LATCH - len, len }];
        }
    }
    take.press_dropped = kind == Plan::Dropped;
    Recording {
        takes: vec![take],
        rate: RATE,
        count_in: Some(0),
        pass_id: Some(PassId::from_bits(PASS)),
        press_format: true,
        latch_id: latch.then_some(LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME }),
        ..Recording::new(if latch { LATCH } else { LATCH - 100 })
    }
}

fn vox(app: &mut StudioApp) -> TrackId {
    TrackId(app.run("track.new", json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap())
}

/// The status line after Stop placed the take `file(track)` of the pass `kind` planned.
fn at_completion(tag: &str, file: impl Fn(TrackId) -> Vec<u8>, kind: Plan) -> String {
    completed(tag, file, kind).status.to_string()
}

/// The app after Stop placed the take `file(track)` of the pass `kind` planned.
fn completed(tag: &str, file: impl Fn(TrackId) -> Vec<u8>, kind: Plan) -> StudioApp {
    let dir = transit_test_support::TestDir::created(&format!("press-reasons-stop-{tag}"));
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let track = vox(&mut app);
    let path = dir.join("Vox_01.wav");
    std::fs::write(&path, file(track)).unwrap();
    app.record_start = LATCH;
    app.take_plan = Some(plan(kind, track, path.clone()));
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(LATCH + 2_000, None, None);
    app.finished_test_takes = Some((vec![(track, path)], None));
    app.stop_play();
    assert!(app.take_plan.is_none(), "{tag}: the pass was placed: {}", app.status);
    app
}

/// The status lines of two recoveries, in one app, of the same leftover: the take `file(track)`
/// of the pass `kind` planned (no autosave folder is set, so the leftover stays for the second).
fn at_recovery(tag: &str, file: impl Fn(TrackId) -> Vec<u8>, kind: Plan) -> [String; 2] {
    let (_dir, left) = leftover(tag, file, kind);
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.recover(&left);
    let first = app.status.to_string();
    app.recover(&left);
    let second = app.status.to_string();
    [first, second]
}

/// The leftover a crash of the pass `kind` planned leaves, its take `file(track)`, with the folder
/// holding it (removed when dropped: keep it until the leftover is recovered).
fn leftover(tag: &str, file: impl Fn(TrackId) -> Vec<u8>, kind: Plan) -> (transit_test_support::TestDir, transit_engine::autosave::Leftover) {
    let dir = transit_test_support::TestDir::new(&format!("press-reasons-recovery-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let track = TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("Vox_01.wav");
    std::fs::write(&path, file(track)).unwrap();
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan(kind, track, path)));
    drop(w);
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one leftover");
    (dir, left.remove(0))
}

/// `said` holds each of `once` exactly once and none of `never`.
fn says(tag: &str, said: &str, once: &[&str], never: &[&str]) {
    for m in once {
        assert_eq!(said.matches(m).count(), 1, "{tag}: said once: {m}\nstatus: {said}");
    }
    for m in never {
        assert_eq!(said.matches(m).count(), 0, "{tag}: never said: {m}\nstatus: {said}");
    }
}

/// A shortened lead beside the plan that agrees with it: the shortened beginning, once, at each
/// of two recoveries (completion's host has no writer decision to agree with in this seam: there
/// the estimate joins it, below).
#[test]
fn a_shortened_lead_is_said_once_at_each_recovery() {
    for (k, said) in at_recovery("shortened", |t| written(t, flags::SHORTENED, 600), Plan::Decided(600)).iter().enumerate() {
        says(&format!("shortened, recovery {k}"), said, &[SHORTENED], &[SHORTENED_ESTIMATED, ESTIMATED, LOST, UNVERIFIED]);
    }
}

/// A shortened lead placed without its agreeing plan: the shortened beginning followed by the
/// estimate, one message, once, at Stop and at each of two recoveries.
#[test]
fn a_shortened_lead_placed_by_an_estimate_is_said_once_at_stop_and_at_each_recovery() {
    let file = |t| written(t, flags::SHORTENED, 600);
    // SHORTENED is a substring of the combined message: counted by occurrence, it appears exactly
    // once, so the shortened text is never also said on its own beside the combined one.
    let stop = at_completion("shortened-estimated", file, Plan::Prepared);
    says("shortened-estimated, stop", &stop, &[SHORTENED_ESTIMATED, SHORTENED], &[ESTIMATED, LOST, UNVERIFIED]);
    for (k, said) in at_recovery("shortened-estimated", file, Plan::Prepared).iter().enumerate() {
        says(&format!("shortened-estimated, recovery {k}"), said, &[SHORTENED_ESTIMATED, SHORTENED], &[ESTIMATED, LOST, UNVERIFIED]);
    }
}

/// A later pass's report holds none of an earlier pass's reasons (the delta read's item 4): in one
/// app, a recovery of a pass that said its shortened beginning, then a recovery of another pass
/// whose full lead agrees with its plan, which gives no reason at all.
#[test]
fn a_later_passs_report_holds_none_of_an_earlier_passs_reasons() {
    let (_earlier_dir, earlier) = leftover("earlier-pass", |t| written(t, flags::SHORTENED, 600), Plan::Decided(600));
    let (_later_dir, later) = leftover("later-pass", |t| written(t, 0, 1_000), Plan::Decided(1_000));
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.recover(&earlier);
    says("the earlier pass", &app.status.to_string(), &[SHORTENED], &[SHORTENED_ESTIMATED, ESTIMATED, LOST, UNVERIFIED]);
    app.recover(&later);
    says("the later pass", &app.status.to_string(), &[], &[ESTIMATED, SHORTENED, LOST, UNVERIFIED]);
}

/// No press lead survived (the writer finalized a zero lead, the press lost): the lost press,
/// once, at Stop and at each of two recoveries, also beside a decided plan that named a lead.
#[test]
fn a_lost_press_is_said_once_at_stop_and_at_each_recovery() {
    let file = |t| written(t, flags::PRESS_LOST, 0);
    for kind in [Plan::Prepared, Plan::Decided(1_000)] {
        let stop = at_completion(&format!("lost-{kind:?}"), file, kind);
        says(&format!("lost {kind:?}, stop"), &stop, &[LOST], &[ESTIMATED, SHORTENED, UNVERIFIED]);
        for (k, said) in at_recovery(&format!("lost-{kind:?}"), file, kind).iter().enumerate() {
            says(&format!("lost {kind:?}, recovery {k}"), said, &[LOST], &[ESTIMATED, SHORTENED, UNVERIFIED]);
        }
    }
}

/// A declared punch's file with no verifiable origin beside a plan holding the latch: placed from
/// the latch, the unverified start said once, at Stop and at each of two recoveries.
#[test]
fn an_unverified_start_is_said_once_at_stop_and_at_each_recovery() {
    let file = |_| chunkless();
    let stop = at_completion("unverified", file, Plan::Decided(1_000));
    says("unverified, stop", &stop, &[UNVERIFIED], &[ESTIMATED, SHORTENED, LOST]);
    for (k, said) in at_recovery("unverified", file, Plan::Decided(1_000)).iter().enumerate() {
        says(&format!("unverified, recovery {k}"), said, &[UNVERIFIED], &[ESTIMATED, SHORTENED, LOST]);
    }
}

/// L1 of the delta read (ADR 0073 amendment 2026-12-13, part 5): a crash between the press and the
/// latch leaves the writer's file holding its verified press lead, or its beginning, and nothing
/// after; recovery places it from the press and the status line says part 5's recovery message
/// once at each of two recoveries, "before" the punch point at 600 of 1,000 frames and "at" it at
/// 1,000, never rule 3.3's notice beside it.
#[test]
fn a_recovered_lead_only_take_says_part_5s_recovery_message_on_the_status_line() {
    for (frames, end) in [(600u64, "before"), (1_000, "at")] {
        let want = format!(
            "Recovered {:.2} s from the beginning of this recording. The recording ended {end} the punch point.",
            frames as f64 / f64::from(RATE)
        );
        for (k, said) in at_recovery(&format!("lead-only-{frames}"), move |t| lead_only(t, frames), Plan::Decided(1_000)).iter().enumerate() {
            says(
                &format!("lead only {frames}, recovery {k}"),
                said,
                &[&want],
                &["placed before the record start", ESTIMATED, SHORTENED, LOST, UNVERIFIED],
            );
        }
    }
}

/// A plan marking the lead dropped beside a file verifying no origin (`press_dropped`, read
/// backward-compatibly: amendment part 6): recovery says part 5's lost press, once at each of two
/// recoveries, beside the unverified start (two reasons, each once), and no other sentence of the
/// loss (the step 7 brief, item 5: the dropped sentence goes, part 5's text says it).
#[test]
fn a_dropped_lead_in_the_plan_is_said_as_the_lost_press_once_at_each_recovery() {
    for (k, said) in at_recovery("dropped", |_| chunkless(), Plan::Dropped).iter().enumerate() {
        says(&format!("dropped, recovery {k}"), said, &[LOST, UNVERIFIED], &[ESTIMATED, SHORTENED, "was not kept", "starts at the punch"]);
    }
}

/// No reason is held back pass-wide because of another sentence in the report (the delta read's
/// item 4: a take's lost press was dropped whenever another take's dropped-lead sentence was
/// there): whatever the report already says, each reason this pass gave is carried, once.
#[test]
fn no_reason_is_held_back_because_of_another_sentence_in_the_report() {
    use transit_engine::recording_notice::{Reason, Said};
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let track = vox(&mut app);
    let mark = app.lap_mark();
    // The pass's outcomes as the engine says them (each take's its own notice); the log's text
    // alone no longer reaches the status line (the recording-notice rulings of 2026-12-15).
    app.engine.say_recording_outcomes(Some(PassId::from_bits(PASS)), &[Said::new(track, Reason::Lost), Said::new(track, Reason::Unverified)]);
    let mut report = "Recorded 2 clips. The audio on Vox starts at the punch: the audio from the Record press was not kept".to_string();
    app.report_lap_notes(&mut report, mark);
    says("another sentence", &report, &[UNVERIFIED, LOST], &[ESTIMATED, SHORTENED]);
}

/// Landing condition L2 (ADR 0073 rule 3.3, said "with the status line"): a take holding only
/// what was played before the record start, placed at Stop (the writer's lead and nothing after
/// the latch), says the rule's notice on the status line once, in the rule's words, and never
/// part 5's recovery message (recovery's alone). Asserted by the sentence's fixed parts.
#[test]
fn a_lead_only_take_placed_at_stop_says_rule_3_3s_notice_on_the_status_line_once() {
    let status = at_completion("lead-only", |t| lead_only(t, 1_000), Plan::Decided(1_000));
    let says = |s: &str| status.matches(s).count();
    assert_eq!(says("The take on Vox contains only "), 1, "said once: {status}");
    assert_eq!(says(" of material placed before the record start. It was kept at "), 1, "said once: {status}");
    assert_eq!(says(" from the beginning of this recording. "), 0, "never part 5's recovery message at Stop: {status}");
}

/// Landing condition L2, once: the same lead-only notice said twice while one pass is placed (an
/// audio take and a MIDI take on one track can give the same sentence) reaches the report once;
/// two tracks' notices are each said. (Said as the pass's notices since review finding 6: the
/// status line no longer reads the engine's messages for it.)
#[test]
fn a_lead_only_notice_said_twice_for_one_pass_is_reported_once() {
    use transit_engine::recording_notice::{Reason, Said};
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let (voice, bass_track) = (vox(&mut app), TrackId(app.run("track.new", json!({"name": "Bass"})).unwrap()["tracks"][0].as_u64().unwrap()));
    let mark = app.lap_mark();
    let vox = transit_engine::take_placement::lead_only_note("Vox", 0.5, "1.1.1");
    let bass = transit_engine::take_placement::lead_only_note("Bass", 0.5, "1.1.1");
    let pass = Some(PassId::from_bits(PASS));
    app.engine.say_recording_outcomes(pass, &[Said::new(voice, Reason::LeadOnly(vox.clone()))]);
    app.engine
        .say_recording_outcomes(pass, &[Said::new(voice, Reason::LeadOnly(vox.clone())), Said::new(bass_track, Reason::LeadOnly(bass.clone()))]);
    let mut report = "Recorded 2 clips".to_string();
    app.report_lap_notes(&mut report, mark);
    says("twice", &report, &[vox.trim_end_matches('.'), bass.trim_end_matches('.')], &[]);
}

/// The step 7 review's Stop agreement (ADR 0073 amendment 2026-12-13, parts 5 and 6): a latch placed
/// after the writer's bounded buffer let go of the press lead's start, run through the PRODUCTION
/// writer (`transit_playback::record::late_latch`), leaves a SHORTENED take and decision; the plan
/// carrying that decision and its lead's pieces (as `plan_press_decision` and the pieces at Stop give
/// it) agrees with the file, so Stop says the shortened beginning alone, once, and places every
/// frame the buffer held once, from the earliest one on.
#[test]
fn a_late_latch_placed_at_stop_with_its_agreeing_plan_says_the_shortened_beginning_alone() {
    use transit_playback::record::late_latch;
    let dir = transit_test_support::TestDir::created("press-reasons-stop-late-latch");
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let track = vox(&mut app);
    let path = dir.join("Vox_01.wav");
    let l = late_latch::latch_with_held(&path, track, PassId::from_bits(PASS), LATCH, 1_000);
    let d = l.decision;
    assert_eq!((d.flags & flags::SHORTENED != 0, d.flags & flags::PRESS_LOST != 0, d.lead_frames), (true, false, 1_000), "{d:?}");
    assert_eq!(d.latch, LATCH);
    let lead = i64::try_from(d.lead_frames).unwrap();
    let mut take = Take::new(track, path.clone(), 1);
    take.placement = Some(ResolvedPlacement::ZERO);
    take.press_frames = Some(d.lead_frames);
    take.press_lead = vec![LeadPiece { at: d.latch - lead, len: lead }];
    app.take_plan = Some(Recording {
        takes: vec![take],
        rate: RATE,
        count_in: Some(0),
        pass_id: Some(PassId::from_bits(PASS)),
        press_format: true,
        latch_id: Some(LatchId { transport: d.transport, output_frame: d.latch_output_frame }),
        ..Recording::new(d.latch)
    });
    app.test_press_lead = Some(l.lead);
    app.record_start = d.latch;
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(LATCH + 2_000, None, None);
    app.finished_test_takes = Some((vec![(track, path)], None));
    app.stop_play();
    assert!(app.take_plan.is_none(), "the pass was placed: {}", app.status);
    says("late latch, stop", &app.status.to_string(), &[SHORTENED], &[SHORTENED_ESTIMATED, ESTIMATED, LOST, UNVERIFIED]);
    let s = app.engine.session();
    let clips: Vec<(i64, i64)> = s.track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
    let held = i64::try_from(l.held.len()).unwrap();
    assert_eq!(clips, [(LATCH - lead, held)], "every frame held, once, from the earliest one");
}

/// The recording-notice rulings of 2026-12-15 on the status line: twelve tracks shortened in one
/// pass and one estimated (an audio take and a MIDI track's estimate, two events of one class).
/// The report LEADS with each outcome, then its tracks, worst first, so no width hides the loss:
/// "<shortened> Tracks: Track 0, Track 1 and 10 more. <estimated> Tracks: Synth, Vox."; each
/// reason once (the order changed by review finding 2, K6); the
/// complete message (`notice::report`) names every track with its reason.
#[test]
fn a_loss_on_many_tracks_leads_the_status_line_and_the_full_message_names_every_track() {
    use transit_engine::recording_notice::{Reason, Said};
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let shortened: Vec<TrackId> = (0..12)
        .map(|k| TrackId(app.run("track.new", json!({"name": format!("Track {k}"), "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap()))
        .collect();
    let voice = vox(&mut app);
    let synth = TrackId(app.run("track.new", json!({"name": "Synth", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mark = app.lap_mark();
    let mut said: Vec<Said> = vec![Said::new(synth, Reason::Estimated)];
    said.extend(shortened.iter().map(|&track| Said::new(track, Reason::Shortened)));
    said.push(Said::new(voice, Reason::Estimated));
    app.engine.say_recording_outcomes(Some(PassId::from_bits(PASS)), &said);
    let mut report = "Recorded 14 clips".to_string();
    app.report_lap_notes(&mut report, mark);
    let lead = format!("{SHORTENED} Tracks: Track 0, Track 1 and 10 more. {ESTIMATED} Tracks: Synth, Vox. Recorded 14 clips");
    assert!(report.starts_with(&lead), "{report}");
    says("many tracks", &report, &[SHORTENED, ESTIMATED], &[LOST, UNVERIFIED]);
    let full = transit_engine::notice::report(app.engine.notices().events());
    for k in 0..12 {
        assert!(full.contains(&format!("Track {k}: {SHORTENED}")), "{full}");
    }
    assert!(full.contains(&format!("Vox: {ESTIMATED}")) && full.contains(&format!("Synth: {ESTIMATED}")), "{full}");
    assert!(!report.contains("recording.") && !full.contains("recording."), "no class id: {report}\n{full}");
}

/// The recording events said so far: (track or file name, reason).
fn said_events(app: &StudioApp) -> Vec<(String, String)> {
    app.engine
        .notices()
        .events()
        .filter(|e| transit_engine::recording_notice::is_recording(e))
        .map(|e| (e.subject.name().to_string(), e.reason.clone()))
        .collect()
}

/// K4 (review finding 9): the same leftover recovered twice in one run is one event of its pass and
/// track, never "Vox (2 takes)"; each recovery's status line still says it (above).
#[test]
fn the_same_leftover_recovered_twice_is_one_event() {
    let (_dir, left) = leftover("same-identity", |t| written(t, flags::SHORTENED, 600), Plan::Decided(600));
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.recover(&left);
    app.recover(&left);
    assert_eq!(said_events(&app), [("Vox".to_string(), SHORTENED.to_string())]);
    let events: Vec<&transit_engine::notice::Event> = app.engine.notices().events().collect();
    let groups = transit_engine::notice::grouped(events.iter().copied());
    assert_eq!(transit_engine::notice::subjects_text(&groups[0]), "Vox");
}

/// The file the real writer leaves for take `member` of the pass `pass` on `track`: a decision of
/// `lead` frames under `flags`, then the audio blocks `audio` (lead first), the header rewritten.
fn punch_file(track: TrackId, member: u32, pass: u128, flags: u16, lead: u64, audio: &[u64]) -> Vec<u8> {
    use transit_playback::record::press::PassOrigin;
    use transit_playback::record::write_log::{PunchTake, punch_take_writes};
    let decision =
        PressDecision { flags: flags::FINALIZED | flags, lead_frames: lead, latch: LATCH, transport: TRANSPORT, latch_output_frame: OUTPUT_FRAME };
    let origin = PassOrigin { pass: PassId::from_bits(pass), session_rate: RATE };
    let take = PunchTake { track, channels: CHANNELS, file_rate: RATE, member, origin, decision };
    let mut steps = vec![Step::Publish];
    steps.extend(audio.iter().map(|&n| Step::Audio(n)));
    steps.push(Step::Header);
    let calls = punch_take_writes(&take, &steps, sample).unwrap();
    prefix(&calls, calls.len(), None)
}

/// The plan of one pass `kind` over the takes `takes` (each track's file), members in order.
fn plan_on(kind: Plan, takes: &[(TrackId, PathBuf)]) -> Recording {
    let mut p = plan(kind, takes[0].0, takes[0].1.clone());
    let first = p.takes[0].clone();
    for (track, path) in &takes[1..] {
        let mut take = first.clone();
        take.track = *track;
        take.path = path.clone();
        p.takes.push(take);
    }
    p
}

/// K2 (review finding 4): at Stop, a take whose file belongs to another pass is kept unplaced while
/// another take of the pass is placed; the status line says the unplaced one, with its path, once.
#[test]
fn an_unplaced_take_is_said_at_stop_beside_a_placed_one() {
    let dir = transit_test_support::TestDir::created("press-reasons-stop-unplaced");
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let bass = TrackId(app.run("track.new", json!({"name": "Bass", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let voice = vox(&mut app);
    let (pb, pv) = (dir.join("Bass_01.wav"), dir.join("Vox_01.wav"));
    std::fs::write(&pb, punch_file(bass, 0, PASS, 0, 1_000, &[1_000, 400])).unwrap();
    std::fs::write(&pv, punch_file(voice, 1, crate::crash_enum_audio_tests::OTHER_PASS, 0, 1_000, &[1_000, 400])).unwrap();
    app.record_start = LATCH;
    app.take_plan = Some(plan_on(Plan::Decided(1_000), &[(bass, pb.clone()), (voice, pv.clone())]));
    crate::host::testing::set_guard_recording(&mut app, true);
    app.start_play(LATCH + 2_000, None, None);
    app.finished_test_takes = Some((vec![(bass, pb), (voice, pv.clone())], None));
    app.stop_play();
    assert!(app.take_plan.is_none(), "the pass was placed: {}", app.status);
    assert_eq!(app.engine.session().track(bass).unwrap().clips().len(), 1, "Bass placed: {}", app.status);
    let unplaced = format!("A recording could not be placed automatically. Its file was kept at {}.", pv.display());
    let status = app.status.to_string();
    assert_eq!(status.matches(unplaced.trim_end_matches('.')).count(), 1, "said once: {status}");
}

/// The leftover a crash of one pass `kind` leaves on the stereo tracks `names`, take `k` the file
/// `file(track, k)`, with the folder holding it.
fn leftover_on(
    tag: &str,
    names: &[&str],
    file: impl Fn(TrackId, u32) -> Vec<u8>,
    kind: Plan,
) -> (transit_test_support::TestDir, transit_engine::autosave::Leftover) {
    let dir = transit_test_support::TestDir::new(&format!("press-reasons-recovery-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    let mut takes = Vec::new();
    for (k, name) in names.iter().enumerate() {
        let track = TrackId(e.execute("track.new", &json!({"name": name, "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
        let path = folder.join(format!("{name}_01.wav"));
        std::fs::write(&path, file(track, u32::try_from(k).unwrap())).unwrap();
        takes.push((track, path));
    }
    let w = Autosaver::new(root.clone());
    w.write(e.session_arc(), None, Some(plan_on(kind, &takes)));
    drop(w);
    let mut left = leftovers(&root);
    assert_eq!(left.len(), 1, "{tag}: one leftover");
    (dir, left.remove(0))
}

/// K3 (review finding 5): two tracks recovered with the same partial lead (600 of 1,000 frames,
/// the same sentence) are two events, and the status line names both tracks.
#[test]
fn two_tracks_recovered_with_the_same_partial_lead_are_two_events_both_named() {
    let want =
        format!("Recovered {:.2} s from the beginning of this recording. The recording ended before the punch point.", 600.0 / f64::from(RATE));
    let (_dir, left) = leftover_on("two-partial", &["Vox", "Bass"], |t, k| punch_file(t, k, PASS, 0, 1_000, &[600]), Plan::Decided(1_000));
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    app.recover(&left);
    let status = app.status.to_string();
    says("two partial leads", &status, &[want.trim_end_matches('.')], &[ESTIMATED, SHORTENED, LOST, UNVERIFIED]);
    let events: Vec<String> = said_events(&app).into_iter().filter(|(_, r)| *r == want).map(|(name, _)| name).collect();
    assert_eq!(events, ["Vox", "Bass"], "{status}");
    assert!(status.contains("Vox") && status.contains("Bass"), "{status}");
}

/// K3 (review finding 6): rule 3.3's lead-only notice at Stop is an event of its track, so the
/// status line no longer depends on the engine's last 100 messages to say it.
#[test]
fn a_lead_only_take_at_stop_is_a_notice_of_its_track() {
    let app = completed("lead-only-event", |t| lead_only(t, 1_000), Plan::Decided(1_000));
    let events: Vec<(String, String)> = said_events(&app).into_iter().filter(|(_, r)| r.starts_with("The take on Vox contains only ")).collect();
    assert_eq!(events.len(), 1, "{events:?}: {}", app.status);
    assert_eq!(events[0].0, "Vox");
}

/// Twelve tracks shortened and an audio and a MIDI estimate said in one pass; the status report.
fn fourteen_tracks(app: &mut StudioApp) -> String {
    use transit_engine::recording_notice::{Reason, Said};
    let shortened: Vec<TrackId> = (0..12)
        .map(|k| TrackId(app.run("track.new", json!({"name": format!("Track {k}"), "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap()))
        .collect();
    let voice = vox(app);
    let synth = TrackId(app.run("track.new", json!({"name": "Synth", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mark = app.lap_mark();
    let mut said: Vec<Said> = vec![Said::new(synth, Reason::Estimated)];
    said.extend(shortened.iter().map(|&track| Said::new(track, Reason::Shortened)));
    said.push(Said::new(voice, Reason::Estimated));
    app.engine.say_recording_outcomes(Some(PassId::from_bits(PASS)), &said);
    let mut report = "Recorded 14 clips".to_string();
    app.report_lap_notes(&mut report, mark);
    report
}

/// K6 (review finding 2, the cheap half): within each segment the outcome comes before the tracks
/// it happened on, so a clipped status bar shows what went wrong before whom; each reason once.
#[test]
fn each_outcome_comes_before_its_track_names_on_the_status_line() {
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let report = fourteen_tracks(&mut app);
    let lead = format!("{SHORTENED} Tracks: Track 0, Track 1 and 10 more. {ESTIMATED} Tracks: Synth, Vox. Recorded 14 clips");
    assert!(report.starts_with(&lead), "{report}");
    says("outcome first", &report, &[SHORTENED, ESTIMATED], &[LOST, UNVERIFIED]);
}

/// K7 (review finding 3, until the notice surface exists): the complete message of a pass's
/// outcomes (every track with its reason) is written to the log the status line's messages already
/// go to, once per pass, at Stop and at recovery, so "and 10 more" can be looked up there.
#[test]
fn the_complete_message_of_a_pass_is_written_to_the_log_once() {
    let _ = StudioApp::take_full_reports();
    let mut app = StudioApp::new(Engine::default(), None, Services::default());
    let report = fourteen_tracks(&mut app);
    assert!(report.contains("and 10 more"), "{report}");
    let full = StudioApp::take_full_reports();
    assert_eq!(full.len(), 1, "once for the pass: {full:?}");
    for k in 0..12 {
        assert!(full[0].contains(&format!("Track {k}: {SHORTENED}")), "{}", full[0]);
    }
    assert!(full[0].contains(&format!("Vox: {ESTIMATED}")) && full[0].contains(&format!("Synth: {ESTIMATED}")), "{}", full[0]);
    assert!(!full[0].contains("recording."), "no class id: {}", full[0]);
    // Stop and recovery: one complete message each.
    let _ = at_completion("full-message", |t| written(t, flags::SHORTENED, 600), Plan::Prepared);
    assert_eq!(StudioApp::take_full_reports().len(), 1, "Stop: once");
    let [_, _] = at_recovery("full-message", |t| written(t, flags::SHORTENED, 600), Plan::Decided(600));
    let full = StudioApp::take_full_reports();
    assert_eq!(full.len(), 2, "each of two recoveries: once: {full:?}");
    assert!(full.iter().all(|w| w.contains(&format!("Vox: {SHORTENED}"))), "{full:?}");
}
