//! The host's drain of Player notices (ADR 0062 S2d): each receipt retires its own tracked fact in
//! the lifecycle's ledger and makes the event to deliver; refusal and session texts reach the
//! status line as before. The same cases as before the activation, through the lifecycle's drain
//! (`take_notice`, the frontiers) instead of the retired request slots (record, tests-that-change
//! row "player_tests.rs (8)").
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::*;
use crate::host::lifecycle::{AfterStop, Event, ParkEnd, PlayOf, TransportPhase};
use transit_playback::{
    ActionResult, PlayerCommand, PlayerError, PlayerNotice,
    action_lane::{Outcome, Receipt},
    player::{SessionFailure, SessionNotice, SessionOutcome},
};

fn control() -> transit_playback::player::Control<PlayerCommand, ActionResult> {
    transit_playback::player::endpoints(
        transit_mix::RenderTarget { device: Default::default(), sample_rate: 48_000, max_block: 512, out_channels: 0, in_channels: 0 },
        transit_mix::PlanLimits::default(),
    )
    .0
}

/// The line presents the state text of the phase these tests set by hand (their app has no
/// Player, so the app's own derivation would read the simulated transport).
fn shown_state(app: &mut StudioApp) {
    let state = crate::host::lifecycle::state_text(&app.lifecycle.phase, app.lifecycle.requests.tracked().release);
    app.status.transition(state, None);
}

fn app() -> StudioApp {
    StudioApp::new(transit_engine::Engine::default(), None, crate::Services::default())
}

#[test]
fn pending_play_does_not_claim_applied_transport_and_refusal_is_visible() {
    let mut control = control();
    let command = PlayerCommand::Play { from: 99, end: None, looped: None };
    let sequence = control.send_action(command, false).unwrap();
    let mut app = app();
    app.lifecycle.requests.start(sequence);
    app.lifecycle.phase = TransportPhase::StartPending;
    assert!(!app.is_playing());
    assert!(!app.lifecycle.requests.idle());
    let refused =
        PlayerNotice::Action(Receipt { sequence, payload: command, outcome: Outcome::Applied, handler_result: Some(ActionResult::InvalidPosition) });
    let event = app.take_notice(0, refused).expect("the tracked Play's refusal");
    assert_eq!(event.event(), Event::PlayRefused(PlayOf::Group { current: true }));
    assert!(app.lifecycle.requests.idle(), "the receipt retired the Play");
    app.lifecycle_deliver(event).expect("current runtime");
    assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
    assert!(!app.is_playing());
    assert!(app.status.contains("position is out of range"), "{}", app.status);
    assert!(!app.status.contains("InvalidPosition"));
}

#[test]
fn stop_and_release_wait_for_their_own_acknowledgment_frontiers() {
    let mut control = control();
    let stop = control.stop().unwrap();
    let release = control.all_notes_off().unwrap();
    let mut app = app();
    app.lifecycle.requests.stop(stop);
    app.lifecycle.requests.release(release);
    shown_state(&mut app);
    assert!(app.lifecycle.frontiers(0, Default::default(), Default::default()).is_empty());
    assert!(!app.lifecycle.requests.idle());
    let events: Vec<_> = app.lifecycle.frontiers(0, stop, Default::default()).iter().map(|t| t.event()).collect();
    assert_eq!(events, [Event::StopFrontier]);
    assert!(app.lifecycle.requests.tracked().release, "the release waits for its own frontier");
    assert_eq!(app.status, "All MIDI notes off pending");
    let tagged = app.lifecycle.frontiers(0, stop, release);
    assert_eq!(tagged.iter().map(|t| t.event()).collect::<Vec<_>>(), [Event::ReleaseFrontier]);
    for t in tagged {
        app.lifecycle_deliver(t).expect("current runtime");
    }
    assert_eq!(app.status, "All MIDI notes off");
    assert!(app.lifecycle.requests.idle());
}

#[test]
fn recording_only_changes_on_its_matching_successful_receipt() {
    let mut control = control();
    let older = control.send_action(PlayerCommand::Recording(false), false).unwrap();
    let current = control.send_action(PlayerCommand::Recording(false), false).unwrap();
    let mut app = app();
    app.lifecycle.requests.record_off(current);
    let receipt = |sequence| {
        PlayerNotice::Action(Receipt {
            sequence,
            payload: PlayerCommand::Recording(false),
            outcome: Outcome::Applied,
            handler_result: Some(ActionResult::Applied),
        })
    };
    assert_eq!(app.take_notice(0, receipt(older)), None, "an untracked applied receipt has no lifecycle effect");
    assert!(app.lifecycle.requests.tracked().record_off, "the tracked record-off waits for its own receipt");
    assert_eq!(app.take_notice(0, receipt(current)).map(|t| t.event()), Some(Event::RecordOffApplied));
    assert!(app.lifecycle.requests.idle());
}

#[test]
fn idle_frames_reuse_notice_storage_and_return_credits_without_pending_ui_requests() {
    let mut control = control();
    control.request(std::sync::Arc::new(transit_model::Session::default()), None).unwrap();
    let mut app = app();
    let address = app.notice_buffer().as_ptr();
    for _ in 0..32 {
        for _ in 0..app.notice_buffer().len() {
            control.send_action(PlayerCommand::Locate(0), true).unwrap();
        }
        control.stop().unwrap();
        assert!(app.lifecycle.requests.idle());
        let count = control.poll_notices(app.notice_buffer());
        assert_eq!(count, app.notice_buffer().len());
        for index in 0..count {
            let notice = app.notice_buffer()[index].take().unwrap();
            let _ = app.take_notice(0, notice);
        }
        assert_eq!(app.notice_buffer().as_ptr(), address);
    }
}

#[test]
fn session_and_untracked_action_failures_reach_status() {
    let mut control = control();
    let request = control.request(std::sync::Arc::new(transit_model::Session::default()), None).unwrap();
    let mut app = app();
    let session =
        app.take_notice(0, PlayerNotice::Session(SessionNotice { request, outcome: SessionOutcome::Rejected(SessionFailure::FactoryPanicked) }));
    assert_eq!(session, None);
    assert!(app.status.contains("FactoryPanicked"));
    let sequence = control.send_action(PlayerCommand::Locate(0), false).unwrap();
    let event = app.take_notice(
        0,
        PlayerNotice::Action(Receipt { sequence, payload: PlayerCommand::Locate(0), outcome: Outcome::PlanRejected, handler_result: None }),
    );
    assert_eq!(event.map(|t| t.event()), Some(Event::UntrackedRefusal));
    assert!(app.status.contains("rejected that change"), "{}", app.status);
}

#[test]
fn player_errors_keep_display_text_even_after_a_success_status() {
    let mut requests = PlayerRequests::default();
    let mut status = crate::host::lifecycle::StatusLine::default();
    for error in [PlayerError::Busy, PlayerError::RecordingActive, PlayerError::NoInstrument, PlayerError::SessionBackpressure, PlayerError::Faulted]
    {
        assert!(requests.result::<()>(&mut status, Err(error)).is_none());
        assert!(status.contains(&error.to_string()));
    }
    status.set("Recorded a take");
    requests.show_error(&mut status);
    assert!(status.contains(&PlayerError::Busy.to_string()));
    assert!(status.contains(&PlayerError::Faulted.to_string()));
}

#[test]
fn atomic_record_start_receipt_updates_transport_and_clock_refusal_collects_the_take() {
    use transit_playback::{record::start, timeline_map::Position};
    for success in [false, true] {
        let mut control = control();
        let (mut starts, _) = start::pair(transit_mix::EngineEpoch(1));
        let reader = starts.prepare().unwrap();
        let command = PlayerCommand::Record { ticket: reader.ticket(), from: Some(500), end: None, looped: None, count_in: None };
        let sequence = control.send_action(command, false).unwrap();
        let mut app = app();
        app.lifecycle.requests.record(sequence, reader.ticket());
        app.lifecycle.phase = TransportPhase::RecordPending { ticket: reader.ticket(), from: Some(500), count_in: None };
        shown_state(&mut app);
        assert_eq!(app.status, "Record pending", "derived from the phase");
        let point = start::Point { host_ns: 100, output_frame: 30, position: Position { sample: 500, fraction: 0, denominator: 1 } };
        let result = if success {
            ActionResult::RecordingStarted(point)
        } else {
            ActionResult::RecordingClock(transit_playback::device_clock::Unavailable::WarmingUp)
        };
        let event = app
            .take_notice(0, PlayerNotice::Action(Receipt { sequence, payload: command, outcome: Outcome::Applied, handler_result: Some(result) }))
            .unwrap();
        assert!(app.lifecycle.requests.idle(), "the Record's receipt retired it");
        app.lifecycle_deliver(event).expect("current runtime");
        if success {
            assert_eq!(app.lifecycle.phase, TransportPhase::Recording { latch: point, count_in: None });
            assert_eq!(app.status, "Recording");
        } else {
            // The refused start ends the pass (R5): nothing is left recording.
            assert_eq!(app.lifecycle.phase, TransportPhase::Stopped);
            assert_eq!(app.status, "Recording can't start: the audio clock is still warming up; try again in a moment.");
            assert!(!app.status.contains("RecordingClock"));
        }
    }
}

/// A Record's refusal receipt after its Failed or Cancelled stage already retired it shows
/// nothing new for that ticket (record section 4): no text, no event.
#[test]
fn a_record_refusal_after_its_terminal_stage_shows_nothing() {
    use transit_playback::record::start;
    let mut control = control();
    let (mut starts, _) = start::pair(transit_mix::EngineEpoch(1));
    let reader = starts.prepare().unwrap();
    let command = PlayerCommand::Record { ticket: reader.ticket(), from: Some(500), end: None, looped: None, count_in: None };
    let sequence = control.send_action(command, false).unwrap();
    let mut app = app();
    app.lifecycle.requests.record(sequence, reader.ticket());
    app.lifecycle.phase = TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } };
    // The stage retired it first.
    assert!(app.lifecycle.stage(0, reader.ticket(), crate::host::lifecycle::Stage::Cancelled).is_some());
    shown_state(&mut app);
    let refused = PlayerNotice::Action(Receipt {
        sequence,
        payload: command,
        outcome: Outcome::Applied,
        handler_result: Some(ActionResult::RecordingCancelled),
    });
    assert_eq!(app.take_notice(0, refused), None);
    assert_eq!(app.status, "Stop pending", "nothing new is said for that ticket");
}

// The fixture uses a floating mock GUI; macOS GUI calls need a main-thread runner.
#[cfg(windows)]
#[path = "host/reconnect_tests.rs"]
mod reopen_state;

#[test]
fn refusals_read_as_sentences_and_keep_the_variant_out_of_the_status_line() {
    use transit_playback::device_clock::Unavailable;
    let text = |result| crate::host::refusal_text(Outcome::Applied, Some(result));
    assert_eq!(
        text(ActionResult::RecordingClock(Unavailable::WarmingUp)),
        "Recording can't start: the audio clock is still warming up; try again in a moment."
    );
    assert_eq!(text(ActionResult::RecordingClock(Unavailable::WrongClock)), "Recording can't start: no audio input is open on this device.");
    assert_eq!(text(ActionResult::RecordingNotPlaying), "Recording can't start: the transport is not playing.");
    for result in [ActionResult::RecordingCancelled, ActionResult::InvalidPosition, ActionResult::MidiFull, ActionResult::MidiBuffered] {
        let message = text(result);
        assert!(!message.contains("Recording(") && !message.contains("Midi") && !message.contains("Invalid"), "{message}");
    }
}
