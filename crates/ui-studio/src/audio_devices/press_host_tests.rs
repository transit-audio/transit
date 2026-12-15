//! ADR 0073 rules 3.12 and 3.13 through the host (a child of the placement harness, for its rig):
//! a punch's press lead is written only once the plan naming it has landed (the landing poll), and
//! a plan write that fails refuses the lead, the take starting at its latch, said. The autosaver's
//! test gate (`Autosaver::set_test_gate`) holds or fails the plan writes.
//!
//! No outcome depends on a thread's timing. The hold's bound is input (`HOLD_SECONDS` of it, 375
//! blocks), and the waits here deliver one block per [`FRAMES_PER_BLOCK`] host frames, so the
//! bound lies some 37,000 frames away; the watchdogs run on the rig's stepped clock, which a block
//! every 100 frames keeps quiet; the autosaver writes only when flushed, never on its wall-clock
//! interval (both tests end with its writes held).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use transit_engine::autosave::TestGate;
use transit_playback::record::press::{DropReason, PressLead};

/// Host frames per input block while a wait polls the writer's and the autosaver's threads.
const FRAMES_PER_BLOCK: usize = 100;

/// `n` duplex blocks as the harness runs them, without its per-block flush of the autosaver (a
/// flush would end a held write), the host's frame after each.
pub(super) fn pump(r: &mut Rig, n: usize) {
    for _ in 0..n {
        let (value, block) = (signal(r.block), r.block);
        let driver = &r.driver;
        std::thread::scope(|s| {
            s.spawn(|| {
                let data = [value; 512];
                let format = ab::Format::new(48_000, 2, ab::SampleFormat::F32);
                let source = &mut ab::fake::SliceSource { data: &data, channels: 2 };
                assert!(driver.pump_capture(256, stamp(Clock::Degraded, block, false), format, source));
                let mut out = [0.0f32; 512];
                driver.pump_render(256, stamp(Clock::Degraded, block, true), &mut ab::fake::SliceSink { data: &mut out, channels: 2 });
            })
            .join()
            .unwrap();
        });
        r.block += 1;
        r.t.frames(1);
    }
}

pub(super) fn press_lead(r: &Rig) -> PressLead {
    r.t.app.recorder.as_ref().expect("the pass is still recording").press_lead()
}

/// Whether the host's plan in memory names a press lead in every take.
fn planned(r: &Rig) -> bool {
    r.t.app.take_plan.as_ref().is_some_and(|p| !p.takes.is_empty() && p.takes.iter().all(|t| !t.press_lead.is_empty()))
}

/// Host frames, a block every [`FRAMES_PER_BLOCK`], until `done`: the take writer and the
/// autosaver are threads; the shared stall guard only ends a hung wait, it decides nothing.
pub(super) fn wait(r: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let mut frames = 0;
    transit_rt::testing::stall::until(what, || {
        frames += 1;
        if frames % FRAMES_PER_BLOCK == 0 {
            pump(r, 1);
        } else {
            r.t.frames(1);
        }
        done(r)
    });
}

/// A punch: Play, ten blocks, Record, then the plan writes held; six blocks past the latch, and the
/// host has put the lead the writer holds into its plan.
fn punched(tag: &str) -> (Rig, u64) {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, tag);
    r.t.app.test_watch = Some(crate::host::testing::WatchClock::default());
    pump(&mut r, 10);
    r.cmd("transport.play", json!({"from": 0}));
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    r.t.app.autosaver.as_ref().expect("Record wrote the plan").set_test_gate(TestGate::Held);
    pump(&mut r, 6);
    wait(&mut r, "the host plans the press lead the writer holds", |r| {
        planned(r) || !matches!(press_lead(r), PressLead::None | PressLead::Holding { .. })
    });
    let frames = match press_lead(&r) {
        PressLead::Holding { frames } => frames,
        other => panic!("held while its plan has not landed: {other:?}"),
    };
    assert!(planned(&r), "the plan in memory names the lead");
    (r, frames)
}

#[test]
fn the_press_lead_is_written_only_once_the_plan_naming_it_has_landed() {
    let (mut r, frames) = punched("press-host-landing");
    for _ in 0..3 * FRAMES_PER_BLOCK {
        r.t.frames(1);
    }
    pump(&mut r, 3);
    assert_eq!(press_lead(&r), PressLead::Holding { frames }, "still held: nothing has landed");
    let autosaver = r.t.app.autosaver.as_ref().unwrap();
    autosaver.set_test_gate(TestGate::Open);
    autosaver.flush().expect("the held plan write lands");
    autosaver.set_test_gate(TestGate::Held);
    wait(&mut r, "the host confirms and the writer writes the lead", |r| !matches!(press_lead(r), PressLead::Holding { .. }));
    assert_eq!(press_lead(&r), PressLead::Written { frames }, "written once the plan landed");
}

/// The step 6 host wiring: once the writer has decided (`Recorder::press_decision`), the plan
/// carries the latch's identity and each audio take's raw lead, so a pressed punch take's plan
/// agrees with its file's descriptor and completion places it by its pieces, with no "estimated"
/// note (ADR 0073 amendment 2026-12-13, 4.2 and 4.3).
#[test]
fn a_pressed_punch_take_completes_on_the_exact_path_its_plan_matching_its_descriptor() {
    let (mut r, frames) = punched("press-host-exact");
    let autosaver = r.t.app.autosaver.as_ref().unwrap();
    autosaver.set_test_gate(TestGate::Open);
    autosaver.flush().expect("the held plan write lands");
    autosaver.set_test_gate(TestGate::Held);
    wait(&mut r, "the host confirms and the writer writes the lead", |r| !matches!(press_lead(r), PressLead::Holding { .. }));
    assert_eq!(press_lead(&r), PressLead::Written { frames });
    let decision = r.t.app.recorder.as_ref().unwrap().press_decision().expect("the writer decided once it wrote the lead");
    assert_eq!(decision.lead_frames, frames, "the decision names the lead written");
    r.t.frames(1);
    let latch_id = transit_engine::take_placement::LatchId { transport: decision.transport, output_frame: decision.latch_output_frame };
    let plan = r.t.app.take_plan.clone().expect("the pass is still recording");
    assert_eq!(plan.latch_id, Some(latch_id), "the plan in memory carries the latch's identity once decided");
    assert!(plan.takes.iter().all(|t| t.press_frames == Some(frames)), "every audio take carries its raw lead: {:?}", plan.takes);
    let path = plan.takes[0].path.clone();
    let said = r.t.app.engine.message_pushes();
    r.cmd("transport.stop", json!({}));
    pump(&mut r, 15);
    assert!(r.t.app.take_plan.is_none(), "the pass was placed");
    let bytes = std::fs::read(&path).expect("the take file");
    let origin = match transit_audio_io::take_origin::scan(&bytes, bytes.len() as u64).expect("a take header").origin {
        transit_audio_io::take_origin::Origin::Verified(o) => o,
        other => panic!("a finalized descriptor: {other:?}"),
    };
    assert_eq!((origin.lead_frames, origin.transport, origin.latch_output_frame), (frames, latch_id.transport, latch_id.output_frame));
    let messages = r.t.app.engine.messages_since(said).to_vec();
    assert!(!messages.iter().any(|m| m.contains("estimated")), "the take agrees with its plan: nothing estimated is said: {messages:?}");
    let clips: Vec<_> = r.t.app.engine.session().track(r.take).unwrap().playlists[0].clips.iter().map(|c| (c.start, c.length)).collect();
    assert_eq!(clips.len(), 1, "one take clip: {clips:?}");
    assert_eq!(clips[0].0, origin.latch - i64::try_from(frames).unwrap(), "placed from its press: {clips:?}");
}

#[test]
fn a_plan_write_that_fails_refuses_the_press_lead_and_says_so() {
    let (mut r, _) = punched("press-host-failing");
    let autosaver = r.t.app.autosaver.as_ref().unwrap();
    autosaver.set_test_gate(TestGate::Failing);
    // The held write is tried now and fails; the failure stays for the host to read (a flush
    // answer read here would take it).
    drop(autosaver.begin_flush());
    // Every later write waits for a flush that never comes: none fails on the writer's one-second
    // wall-clock interval, so no "Autosave failed" can replace the status asserted below however
    // slowly this runs (review N8). The gate is queued after the flush, which still fails.
    autosaver.set_test_gate(TestGate::Held);
    wait(&mut r, "the host refuses and the writer drops the lead", |r| matches!(press_lead(r), PressLead::Dropped(_)));
    assert_eq!(press_lead(&r), PressLead::Dropped(DropReason::Refused));
    r.t.frames(1);
    // The failure is the autosave's to say; the lost press is said with the pass (its descriptor).
    assert!(r.t.app.status.shown().starts_with("Autosave failed"), "{}", r.t.app.status.shown());
    assert!(r.t.app.take_plan.as_ref().unwrap().takes.iter().all(|t| t.press_lead.is_empty() && t.press_dropped), "the plan names no lead");
}

/// The take file a declared punch pass left, in one of the states that carry no verified origin.
#[derive(Clone, Copy, Debug)]
enum Damaged {
    /// The chunk stripped: the recorder's plain header, then audio.
    NoChunk,
    /// The header cut short inside `fmt ` with the audio right after it (a torn header write):
    /// nothing past the cut can be walked.
    TruncatedHeader,
    /// The descriptor still pending (never finalized), then audio.
    Pending,
}

fn damaged(kind: Damaged) -> Vec<u8> {
    let frames = 1_000u64;
    let mut bytes = match kind {
        Damaged::NoChunk => transit_audio_io::wav_float_header(2, 48_000, frames).unwrap(),
        Damaged::TruncatedHeader => transit_audio_io::wav_float_header(2, 48_000, frames).unwrap()[..30].to_vec(),
        Damaged::Pending => transit_audio_io::take_origin::wav_float_header(2, 48_000, frames, &transit_audio_io::take_origin::pending()).unwrap(),
    };
    for k in 0..frames * 2 {
        bytes.extend_from_slice(&(f32::from(u16::try_from(k % 256).unwrap()) / 256.0).to_le_bytes());
    }
    bytes
}

/// Amendment part 4.3: the prepared plan of a punch whose takes carry the take-origin chunk declares
/// the format, so a take file of that pass with no verified origin never takes legacy semantics:
/// crashed before the writer decided (the plan names no latch), it is kept where it is, not placed,
/// listed and said with its path.
#[test]
fn a_declared_punch_pass_whose_take_file_has_no_verified_origin_is_kept_unplaced_and_said_with_its_path() {
    for kind in [Damaged::NoChunk, Damaged::TruncatedHeader, Damaged::Pending] {
        let (mut r, _) = punched(&format!("press-host-declared-{kind:?}"));
        let plan = r.t.app.take_plan.clone().unwrap();
        assert!(plan.press_format, "{kind:?}: a pressed punch with an origin declares the take-origin format");
        // The plan naming the lead lands (no host frame runs after it, so the writer still holds
        // and nothing has decided: the plan names no latch); then the process dies. The writer,
        // holding the lead, writes no audio meanwhile (`kill_writer_for_test` does not end a held
        // lead: the interim hold, gone at step 7), but it still rewrites its header once a second
        // of wall-clock time through its open handle: the damaged file replaces the take by a
        // rename, so that rewrite lands on the replaced file, never on the one recovery reads.
        let autosaver = r.t.app.autosaver.take().unwrap();
        autosaver.set_test_gate(TestGate::Open);
        autosaver.flush().expect("the plan lands");
        drop(autosaver);
        let path = plan.takes[0].path.clone();
        let bytes = damaged(kind);
        let staged = path.with_extension("damaged");
        std::fs::write(&staged, &bytes).unwrap();
        std::fs::rename(&staged, &path).unwrap();
        let left = transit_engine::autosave::leftovers(&r.dir.join("Autosave"));
        assert_eq!(left.len(), 1, "{kind:?}: one interrupted session");
        let on_disk: transit_engine::io::Recording =
            serde_json::from_str(&std::fs::read_to_string(left[0].dir.join("recording.json")).unwrap()).unwrap();
        assert!(on_disk.press_format && on_disk.latch_id.is_none(), "{kind:?}: the prepared plan on disk declares the format, no latch");
        let mut e = transit_engine::Engine::default();
        let rec = transit_engine::autosave::recover(&mut e, &left[0]).unwrap_or_else(|err| panic!("{kind:?}: {err}"));
        assert!(rec.refused.is_none(), "{kind:?}: nothing refused");
        let clips: usize = e.session().tracks.iter().flat_map(|t| &t.playlists).map(|p| p.clips.len()).sum();
        assert_eq!(clips, 0, "{kind:?}: not placed as planned");
        let shown = path.display().to_string();
        let listed: Vec<String> = e.session().unplaced_takes.iter().map(ToString::to_string).collect();
        let said = e.messages_since(0).to_vec();
        if matches!(kind, Damaged::TruncatedHeader) {
            // No header to read the audio by: the recovery's repair refuses it as a take, and the
            // recovery report names it with its path (`missing`), as any unreadable take file.
            assert!(
                rec.missing.iter().any(|m| m.contains(&shown)),
                "{kind:?}: reported with its path: {:?}; listed {listed:?}; said {said:?}",
                rec.missing
            );
        } else {
            assert!(
                listed.iter().any(|l| l.contains("Take_01.wav")),
                "{kind:?}: listed unplaced: {listed:?}; missing {:?}; said {said:?}",
                rec.missing
            );
            assert!(said.iter().any(|m| m.contains(&shown)), "{kind:?}: said with its path {shown}: {said:?}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{kind:?}: the file kept as it was");
    }
}

/// A pass whose takes carry no chunk (a start from stop: no press) declares nothing: its plan keeps
/// the legacy semantics.
#[test]
fn a_start_from_stop_declares_no_take_origin_format() {
    let mut r = rig(Reference::Heard, false, Clock::Degraded, "press-host-undeclared");
    pump(&mut r, 10);
    r.cmd("transport.record", json!({}));
    pump(&mut r, 3);
    let plan = r.t.app.take_plan.clone().expect("recording");
    assert!(!plan.takes.is_empty() && !plan.press_format, "a start from stop is not a punch: {plan:?}");
}
