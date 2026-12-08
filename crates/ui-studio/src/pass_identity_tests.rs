//! A pass's identity and journal on the host (ADR 0039 amendment 2026-12-08, O.4.1, O.5.3): the
//! identity is minted when the pass begins, before capture, carried by its plan and autosaved with
//! it, and a pass resumed after a locate gets one of its own; a pass whose identity cannot be
//! minted does not start; the autosaved plan names the MIDI journal only once its header is
//! written at the latch, or once its writer failed. The real Player runs device-free (each step
//! renders one block of 512 frames on this thread); a crash is the app going away without its
//! Stop, its autosave folder left for the next launch. Nothing opens a device.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use std::path::Path;
use transit_engine::Engine;
use transit_engine::io::Recording;
use transit_model::{PassId, TrackId};

const P: PassId = PassId::from_bits(0x0000_1111_2222_3333_4444_5555_6666_7777);
const Q: PassId = PassId::from_bits(0x8888_9999_aaaa_bbbb_cccc_dddd_eeee_ffff);

/// One audio block, then the host loop's transport and recording parts in `logic`'s order.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.apply_editor_edits();
    app.poll_player();
    app.handle_transport(0.0);
    if !crate::host::testing::play_tracked(app) && !crate::host::testing::locate_tracked(app) && !crate::host::testing::record_tracked(app) {
        app.sync_player_session();
    }
    app.update_midi_live();
}

/// Steps until `done`, at most `limit` of them.
fn until(app: &mut StudioApp, limit: usize, done: impl Fn(&StudioApp) -> bool) {
    for _ in 0..limit {
        if done(app) {
            return;
        }
        step(app);
    }
    assert!(done(app), "not reached in {limit} blocks: {}", app.status);
}

/// An app on the device-free Player with an armed MIDI track, autosaving under `dir`.
fn armed(dir: &Path) -> StudioApp {
    let engine = Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    app.autosave_dir = Some(dir.join("Autosave"));
    let t = TrackId(app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    app.run("mix.record_arm", json!({"tracks": [t.0], "value": true})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    app.status.clear();
    app
}

/// The recording plan the autosaver has written under `dir`, once what it was handed is on disk.
fn autosaved_plan(app: &StudioApp, dir: &Path) -> Option<Recording> {
    app.autosaver.as_ref().unwrap().flush().unwrap();
    let root = dir.join("Autosave");
    std::fs::read_dir(root).unwrap().flatten().map(|d| d.path().join("recording.json")).find(|p| p.is_file()).map(|p| {
        let text = std::fs::read_to_string(p).unwrap();
        serde_json::from_str(&text).unwrap()
    })
}

fn fresh(name: &str) -> transit_test_support::TestDir {
    let d = transit_test_support::TestDir::new(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Record mints the pass's identity before capture: the plan carries it and the autosaved plan
/// says so. A locate splits the Record operation: the resumed pass has an identity of its own.
#[test]
fn a_pass_identity_is_minted_with_its_plan_and_autosaved_with_it() {
    let dir = fresh("pass-identity-minted");
    let mut app = armed(&dir);
    app.test_pass_ids.extend([Ok(P), Ok(Q)]);
    app.start_recording();
    until(&mut app, 200, |a| a.record_clock.is_some());
    assert_eq!(app.take_plan.as_ref().and_then(|p| p.pass_id), Some(P), "the plan carries the identity");
    assert_eq!(autosaved_plan(&app, &dir).and_then(|p| p.pass_id), Some(P), "and is autosaved with it");
    until(&mut app, 100, |a| a.player.as_ref().unwrap().position() >= 24_000);
    let target = 12_000;
    app.run("transport.locate", json!({"at": target})).unwrap();
    until(&mut app, 800, |a| a.record_clock.is_some_and(|c| c.start == target) && a.take_plan.is_some());
    assert_eq!(app.take_plan.as_ref().and_then(|p| p.pass_id), Some(Q), "the resumed pass is a pass of its own");
    assert_eq!(autosaved_plan(&app, &dir).and_then(|p| p.pass_id), Some(Q));
}

/// A pass whose identity cannot be minted does not start: the status says why, nothing records
/// and no plan is made or autosaved.
#[test]
fn a_pass_whose_identity_cannot_be_minted_does_not_start() {
    let dir = fresh("pass-identity-mint-fails");
    let mut app = armed(&dir);
    app.test_pass_ids.push_back(Err("no random bytes".into()));
    app.start_recording();
    for _ in 0..20 {
        step(&mut app);
    }
    let status = app.status.to_string();
    assert!(status.contains("Recording could not start: no random bytes"), "{status}");
    assert!(app.take_plan.is_none() && !app.record_engaged() && app.record_clock.is_none(), "nothing records");
    assert!(app.autosaver.as_ref().is_none_or(|_| autosaved_plan(&app, &dir).is_none()), "no plan autosaved");
}

/// A crash during the count-in, before the latch: the autosaved plan names no journal, so the
/// next launch's recovery finds no MIDI recorded, never a missing journal.
#[test]
fn a_crash_during_the_count_in_offers_no_missing_journal() {
    let dir = fresh("pass-identity-count-in");
    let mut app = armed(&dir);
    app.ui.count_in = true;
    app.ui.count_in_bars = 1;
    app.test_pass_ids.push_back(Ok(P));
    app.start_recording();
    until(&mut app, 50, |a| matches!(a.lifecycle.phase, crate::host::lifecycle::TransportPhase::CountIn { .. }));
    for _ in 0..20 {
        step(&mut app);
    }
    assert!(matches!(app.lifecycle.phase, crate::host::lifecycle::TransportPhase::CountIn { .. }), "still counting in");
    let plan = autosaved_plan(&app, &dir).expect("the pass's plan is autosaved");
    assert_eq!((plan.pass_id, plan.midi_journal.as_deref()), (Some(P), None), "no journal named before the latch");
    drop(app);
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1, "the crash's autosave is offered");
    assert_eq!((left[0].midi_journal.as_deref(), left[0].pass_id), (None, Some(P)));
    let mut r = Engine::default();
    let rec = transit_engine::autosave::recover(&mut r, &left[0]).unwrap();
    assert_eq!(rec.refused, None, "no MIDI was recorded: nothing is missing");
    assert!(rec.midi.unwrap().clips.is_empty());
}

/// The journal's header cannot be written at the latch (a file stands where its folder goes): the
/// plan names the journal at once, so a crash afterwards leaves a pass whose expected MIDI is
/// unavailable, kept whole and unplaced, never a pass with no MIDI.
#[test]
fn a_journal_header_failure_names_the_journal_and_keeps_the_pass_whole() {
    let dir = fresh("pass-identity-header-fails");
    let mut app = armed(&dir);
    let blocked = dir.join("Autosave").join("Untitled");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("Audio Files"), b"a file where the take folder goes").unwrap();
    app.test_pass_ids.push_back(Ok(P));
    app.start_recording();
    until(&mut app, 200, |a| a.record_clock.is_some());
    for _ in 0..5 {
        step(&mut app);
    }
    assert!(app.midi_journal.as_ref().is_some_and(|j| j.failed() && !j.started()), "the header could not be written");
    let named = app.take_plan.as_ref().and_then(|p| p.midi_journal.clone()).expect("the plan names the journal");
    assert!(named.starts_with(blocked.join("Audio Files")), "{}", named.display());
    let plan = autosaved_plan(&app, &dir).unwrap();
    assert_eq!((plan.pass_id, plan.midi_journal.as_deref()), (Some(P), Some(named.as_path())), "autosaved naming it");
    drop(app);
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    let left = left.iter().find(|l| l.recording).expect("the crash's autosave is offered");
    let mut r = Engine::default();
    let rec = transit_engine::autosave::recover(&mut r, left).unwrap();
    let why = rec.refused.clone().unwrap_or_else(|| panic!("the pass was taken for one without MIDI: {rec:?}"));
    assert!(why.starts_with("its MIDI journal"), "{why}");
    assert!(r.session().tracks.iter().all(|t| t.clips().is_empty()), "nothing placed");
    assert_eq!(std::fs::read(blocked.join("Audio Files")).unwrap(), b"a file where the take folder goes");
}
