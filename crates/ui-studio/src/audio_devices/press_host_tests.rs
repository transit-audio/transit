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
fn pump(r: &mut Rig, n: usize) {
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

fn press_lead(r: &Rig) -> PressLead {
    r.t.app.recorder.as_ref().expect("the pass is still recording").press_lead()
}

/// Whether the host's plan in memory names a press lead in every take.
fn planned(r: &Rig) -> bool {
    r.t.app.take_plan.as_ref().is_some_and(|p| !p.takes.is_empty() && p.takes.iter().all(|t| !t.press_lead.is_empty()))
}

/// Host frames, a block every [`FRAMES_PER_BLOCK`], until `done`: the take writer and the
/// autosaver are threads; the shared stall guard only ends a hung wait, it decides nothing.
fn wait(r: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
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
    assert_eq!(r.t.app.status.shown(), crate::host::press::dropped_text(DropReason::Refused));
    assert!(r.t.app.take_plan.as_ref().unwrap().takes.iter().all(|t| t.press_lead.is_empty() && t.press_dropped), "the plan names no lead");
}
