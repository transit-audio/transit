//! More S2d integration gates (ADR 0062), on the helpers of `gates_tests.rs`: the Resume's local
//! refusal and the checked insertion of a multi-request command's remainder (section 10, U-3); the
//! journal handoff of a placed MIDI pass interrupted at each step (`host/autosave.rs`); a
//! finalizing take with autosave and close; a Record refused by its receipt (R5); an older ticket's
//! late receipt after a newer pass, through the attached host on the device-free Player.
use super::*;
use transit_model::TrackId;

fn note(frame: u64, track: TrackId, key: u8, on: bool) -> transit_playback::midi_capture::CapturedEvent {
    let message = if on {
        transit_mix::Message::NoteOn { key, velocity: 100, id: transit_mix::NoteId::NONE }
    } else {
        transit_mix::Message::NoteOff { key, velocity: 0, id: transit_mix::NoteId::NONE }
    };
    transit_playback::midi_capture::CapturedEvent {
        frame,
        track,
        channel: 0,
        message,
        approximate: false,
        lead: 0,
        tempo_shift: 0,
        unmapped: false,
        press: false,
        ticket: 0,
    }
}

/// A MIDI pass recording on the armed track, with one note captured after its latch.
fn recording_a_note() -> (StudioApp, TrackId, transit_test_support::TestDir) {
    let (mut app, dir) = recording();
    let t = app.engine.session().tracks[0].id;
    let latch = player(&app).midi_recording_latch().unwrap().output_frame;
    player(&app).inject_midi_capture(note(latch + 100, t, 60, true));
    player(&app).inject_midi_capture(note(latch + 2_000, t, 60, false));
    steps(&mut app, 8);
    (app, t, dir)
}

fn clips(app: &StudioApp, t: TrackId) -> usize {
    app.engine.session().track(t).unwrap().clips().len()
}

/// H2's local refusal: the armed track is disarmed while a take-safe locate waits, so the resumed
/// Record refuses before anything is submitted (Ta). The transport ends Stopped with the finished
/// take kept and the reason shown; with a deferred Play, that Play is released exactly once (one
/// start submitted), after the refusal.
#[test]
fn a_local_refusal_of_the_resumed_record_ends_stopped_keeps_the_take_and_releases_once() {
    for deferred in [false, true] {
        let (mut app, t, _dir) = recording_a_note();
        player(&app).hold_frontiers(true).unwrap();
        cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
        if deferred {
            assert_eq!(cmd(&mut app, "transport.play", json!({})).unwrap()["transport"], "deferred");
        }
        cmd(&mut app, "mix.record_arm", json!({"tracks": [t.0], "value": false})).unwrap();
        assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
        // The Stop's frontier and the record-off's receipt arrive; the step that sees both runs
        // the Resume check (H4), whose preparation refuses. `until` returns right after that step,
        // before another audio block could apply what the refusal released.
        player(&app).hold_frontiers(false).unwrap();
        until(&mut app, 40, |a| !matches!(a.lifecycle.phase, TransportPhase::StopPending { .. }));
        assert!(!app.lifecycle.requests.tracked().record, "deferred {deferred}: no Record submitted");
        assert!(app.lifecycle.deferred.is_empty(), "deferred {deferred}: nothing left deferred");
        assert_eq!(clips(&app, t), 1, "deferred {deferred}: the finished take is kept");
        assert!(app.record_hint().is_some(), "deferred {deferred}: the reason is shown");
        if deferred {
            assert_eq!(app.lifecycle.phase, TransportPhase::StartPending, "the released Play");
            assert_eq!(app.lifecycle.requests.tracked().starts, 1, "released exactly once");
            until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
            steps(&mut app, 5);
            assert_eq!(app.lifecycle.requests.tracked().starts, 0);
        } else {
            assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
            steps(&mut app, 5);
            assert!(!player(&app).is_playing() && app.lifecycle.requests.idle());
        }
        assert!(!app.record_engaged() && !app.engine.transport.recording);
    }
}

/// The remainder of a multi-request command after a take-safe locate goes through the one checked
/// insertion: `edit.play_timeline` (Locate, then Play) while recording starts the take-safe locate
/// and defers its Play; once 32 commands wait, the next one's Play is refused with the record's
/// text, its Locate still applied (it retargets the resume), and nothing beyond 32 is kept.
#[test]
fn a_multi_request_remainder_after_a_take_locate_uses_the_checked_insertion() {
    let (mut app, _dir) = recording();
    player(&app).hold_frontiers(true).unwrap();
    app.engine.session_mut().edit.timeline_selection = transit_time::Range::new(48_000, 96_000);
    assert_eq!(cmd(&mut app, "edit.play_timeline", json!({})).map(|_| ()), Ok(()));
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(48_000) });
    assert_eq!(app.lifecycle.deferred.len(), 1, "the Play after the take-locate is deferred");
    for _ in 0..31 {
        assert_eq!(cmd(&mut app, "transport.play", json!({})).unwrap()["transport"], "deferred");
    }
    app.engine.session_mut().edit.timeline_selection = transit_time::Range::new(144_000, 192_000);
    assert_eq!(cmd(&mut app, "edit.play_timeline", json!({})), Err(crate::host::drive::DEFERRED_FULL.to_string()));
    assert_eq!(app.lifecycle.deferred.len(), 32);
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(144_000) }, "its Locate stays applied");
    player(&app).hold_frontiers(false).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 3);
    assert!(app.lifecycle.deferred.is_empty(), "released");
    assert!(player(&app).position() >= 144_000);
}

/// The folder the unsaved session records its takes and journal into.
fn takes_folder(app: &StudioApp, dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("Autosave").join(transit_engine::io::sanitize_name(&app.engine.session().name)).join("Audio Files")
}

/// The next launch's recovery of the one leftover autosave: the clips on `t`, and whether the
/// journal is still on disk afterwards (the leftover itself is gone).
fn recover(dir: &std::path::Path, t: TrackId, journal: &std::path::Path) -> (usize, bool) {
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1, "one leftover autosave");
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(dir.join("Autosave"));
    next.recover(&left[0]);
    assert!(!left[0].dir.exists(), "recovered: the leftover is gone");
    (next.engine.session().track(t).map_or(0, |track| track.clips().len()), journal.exists())
}

/// The journal handoff of a placed MIDI pass (Stop first, then the finalization that places the
/// clip and holds the journal), interrupted at each step: the app dies (0) right after the Stop,
/// before any autosave carried the placed clip; (1) after the autosave that says the clips are
/// placed landed; (2) after the autosave without the recording landed; (3) the handoff completes.
/// Every recovery has the take exactly once. No host step runs after the Stop (its autosave would
/// move the handoff on): each step is the journal's own poll and the autosaver's flush.
#[test]
fn the_journal_handoff_interrupted_at_each_step_recovers_the_take_once() {
    for step in 0..4 {
        let (mut app, t, dir) = recording_a_note();
        let journal = app.midi_journal.as_ref().unwrap().path().to_path_buf();
        assert!(journal.starts_with(takes_folder(&app, &dir)), "{}", journal.display());
        // The steps journaled the pass; flushed here as the existing journal tests flush it.
        app.midi_journal.as_mut().unwrap().flush().unwrap();
        assert!(app.write_autosave(), "the plan alone, while recording");
        assert!(journal.is_file(), "journaled while recording");
        cmd(&mut app, "transport.stop", json!({})).unwrap();
        assert_eq!(clips(&app, t), 1, "placed by the Stop's finalization");
        let flush = |app: &StudioApp| app.autosaver.as_ref().unwrap().flush().unwrap();
        for _ in 0..step {
            app.poll_journal();
            flush(&app);
        }
        if step == 3 {
            app.poll_journal();
            assert!(!journal.exists() && app.held_journals.is_empty(), "the handoff completed");
            drop(app);
            continue;
        }
        assert!(journal.is_file(), "step {step}: the journal outlives the Stop until the handoff completes");
        drop(app);
        let (takes, journal_left) = recover(&dir, t, &journal);
        assert_eq!(takes, 1, "step {step}: the take exactly once");
        // At step 2 the leftover no longer names the journal, so recovery leaves the file on disk
        // (no clip comes of it); the handoff code is not the slice's, and this is reported apart.
        if step < 2 {
            assert!(!journal_left, "step {step}: recovery consumed the journal");
        }
    }
}

/// A finalizing take with autosave and close: the Stop has completed but its record-off is still
/// tracked (`finalizing`), and the app is closed with Quit. The autosave is kept (the take is
/// protected), and the session it holds carries the placed take.
#[test]
fn a_finalizing_take_is_kept_by_autosave_and_close() {
    let (mut app, t, dir) = recording_a_note();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert!(app.lifecycle.requests.tracked().record_off && app.finalizing() && !app.record_engaged());
    app.quit_requested = true;
    // Whether a write is made now (the plug-in state capture waits while the record-off is
    // tracked) is not the point: the autosave the steps wrote is kept, not released.
    let _ = app.close_autosave();
    let left = transit_engine::autosave::leftovers(&dir.join("Autosave"));
    assert_eq!(left.len(), 1, "kept for the next launch although the user quit");
    drop(app);
    let mut next = StudioApp::new(Engine::default(), None, Services::default());
    next.autosave_dir = Some(dir.join("Autosave"));
    next.recover(&left[0]);
    assert_eq!(next.engine.session().track(t).unwrap().clips().len(), 1, "the take, once");
}

/// Record while a take-safe locate waits to resume is consumed in admission step 1 (C7 in
/// StopPending Resume), and what it did is this command's result (section 7): its Stop submitted
/// answers `submitted`; its Stop refused without a fault answers that refusal, the Stop owed.
#[test]
fn record_cancelling_a_resume_answers_its_own_stop() {
    for busy in [false, true] {
        let (mut app, _dir) = recording();
        player(&app).hold_frontiers(true).unwrap();
        cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
        assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
        player(&app).refuse_stops_for_test(busy);
        let reply = cmd(&mut app, "transport.record", json!({}));
        assert!(matches!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { .. } }), "{:?}", app.lifecycle.phase);
        if busy {
            assert_eq!(reply, Err(busy_text()), "the consumed Record's refused Stop");
            assert!(app.lifecycle.requests.owed_since().is_some(), "the Stop is owed");
            player(&app).refuse_stops_for_test(false);
        } else {
            assert_eq!(reply.unwrap()["transport"], "submitted", "the consumed Record's Stop");
        }
        player(&app).hold_frontiers(false).unwrap();
        until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    }
}

fn busy_text() -> String {
    transit_playback::PlayerError::Busy.to_string()
}

/// R5, a Record refused by its RECEIPT (not by a failed stage): the audio thread refuses the Record
/// command itself (its ticket had already ended: `fail_record_start_for_test` stands in for the
/// audio thread's own failure, which a real refusal publishes with it), and the next admission
/// drains that refusal before it reads the stage, so `take_notice` classifies the receipt as
/// refused (R5, not the stage's O4). The pass ends (`!`), the destination is section 4's (by 4):
/// Stopped from stopped, Playing for a punch while playing (no outstanding start, playback
/// observed); the refusal's own text is shown (Tp, not the stage's failure text); nothing of the
/// pass stays tracked and its take preparation is released.
#[test]
fn a_record_refused_by_its_receipt_ends_the_pass_by_section_four() {
    for punch in [false, true] {
        let (mut app, _dir) = armed();
        if punch {
            cmd(&mut app, "transport.play", json!({})).unwrap();
            until(&mut app, 20, |a| a.lifecycle.phase == TransportPhase::Playing);
        }
        // The session with the armed track reaches the Player first, so the Record goes straight
        // to the audio thread and its refusal and the ended ticket arrive together, as a real
        // refusal's do (the hook below runs after the Record is in the lane and before the block
        // that handles it); and the missing live input of this Player has said so already.
        steps(&mut app, 3);
        cmd(&mut app, "transport.record", json!({})).unwrap();
        assert!(matches!(app.lifecycle.phase, TransportPhase::RecordPending { .. }), "punch {punch}: {:?}", app.lifecycle.phase);
        assert!(player(&app).fail_record_start_for_test(transit_playback::record::start::StartFailure::Position));
        // One audio block: the Record's refusal. Then one host step drains it.
        step(&mut app);
        let want = if punch { TransportPhase::Playing } else { TransportPhase::Stopped };
        assert_eq!(app.lifecycle.phase, want, "punch {punch}: the destination by 4");
        assert_eq!(app.status, "Recording was canceled before it could start.", "punch {punch}: the receipt's refusal text (Tp)");
        assert!(!app.lifecycle.requests.tracked().record, "punch {punch}: the refused Record retired");
        assert!(player(&app).midi_recording_snapshot().is_none() && app.midi_journal.is_none(), "punch {punch}: the take preparation released");
        steps(&mut app, 5);
        assert_eq!(app.lifecycle.phase, want, "punch {punch}: stays");
        assert!(!app.record_engaged() && !app.finalizing() && !app.take_resources(), "punch {punch}: nothing of the pass is left");
        assert_eq!(player(&app).is_playing(), punch);
    }
}

/// The ticket of the current pass before its latch.
fn pass_ticket(app: &StudioApp) -> Option<transit_playback::record::start::Ticket> {
    match app.lifecycle.phase {
        TransportPhase::RecordPending { ticket, .. } | TransportPhase::CountIn { ticket, .. } | TransportPhase::WaitingForClock { ticket, .. } => {
            Some(ticket)
        }
        _ => None,
    }
}

/// An older ticket's late receipt after a newer pass (the record's S2d gate; tables A, receipts:
/// R3 to R5 act only on a receipt of the current pass's ticket). The first Record's receipt is held
/// back while its pass latches (by its stage) and ends with Stop; a second Record starts a new pass;
/// only then the first receipt (its Started) arrives, while the newer pass waits for its own start.
/// It retires the old Record's fact and changes nothing in the newer pass: phase, facts, the
/// pending take, the status line. The newer pass then latches and records as usual.
#[test]
fn an_older_tickets_late_receipt_changes_nothing_in_the_newer_pass() {
    let (mut app, _dir) = armed();
    player(&app).hold_notices(true);
    cmd(&mut app, "transport.record", json!({})).unwrap();
    let first = pass_ticket(&app).expect("the first pass");
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 3);
    cmd(&mut app, "transport.stop", json!({})).unwrap();
    until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped);
    assert_eq!(app.lifecycle.requests.record_tickets(), vec![first], "the first Record awaits its held receipt");
    cmd(&mut app, "transport.record", json!({})).unwrap();
    let second = pass_ticket(&app).expect("the newer pass");
    assert_ne!(second, first);
    let newer = |app: &StudioApp| {
        let take = player(app).midi_recording_snapshot().map(|t| (t.start, t.events.len()));
        (
            app.lifecycle.phase,
            app.lifecycle.requests.tracked(),
            app.lifecycle.requests.group(),
            app.lifecycle.deferred.len(),
            app.status.clone(),
            take,
        )
    };
    let before = newer(&app);
    // The first pass's report, said before this Record, stays above its state text (record
    // section 12, rule 1).
    assert_eq!((before.4.state(), before.4.shown()), (Some("Record pending"), "Recorded no MIDI notes"));
    player(&app).release_notices_for_test(1);
    host_only(&mut app);
    assert_eq!(app.lifecycle.requests.record_tickets(), vec![second], "the late receipt retired the old Record's fact, and only that");
    assert_eq!(newer(&app), before, "the newer pass is unchanged");
    player(&app).hold_notices(false);
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 3);
    // The first pass's report is still above: the latch writes no "Recording" over a Note (record
    // section 12, rule 2); no state text is left.
    assert_eq!((app.status.state(), app.status.shown()), (None, "Recorded no MIDI notes"));
    assert!(app.engine.transport.recording && app.lifecycle.requests.record_tickets().is_empty());
}
