//! One take number per recording pass through the transport lifecycle (ADR 0039 amendment, B.1),
//! on the attached host and the device-free Player: a pass is one latched capture finalized once,
//! by Record-off, Pause or fault cleanup alike; a take-safe locate finalizes the old pass once, and
//! a Resume retargeted or cancelled, or one that places nothing, makes no further pass.
use super::*;
use transit_model::{Clip, TrackId};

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

/// The armed MIDI track tiled with short unnumbered clips the pass will record over (several in
/// its way, so its old material becomes take 1 and the pass take 2, never an overdub merge),
/// recording, with one note captured after the latch.
fn recording_over_clips() -> (StudioApp, TrackId, transit_test_support::TestDir) {
    let (mut app, dir) = armed();
    let t = app.engine.session().tracks[0].id;
    let s = app.engine.session_mut();
    for k in 0..480 {
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlists[0].clips.push(Clip::midi(id, format!("Old {k}"), k * 1_000, 1_000, transit_midi::Sequence::default()));
    }
    cmd(&mut app, "transport.record", json!({})).unwrap();
    until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
    steps(&mut app, 5);
    let latch = player(&app).midi_recording_latch().unwrap().output_frame;
    player(&app).inject_midi_capture(note(latch + 100, t, 60, true));
    player(&app).inject_midi_capture(note(latch + 2_000, t, 60, false));
    steps(&mut app, 8);
    (app, t, dir)
}

/// The take numbers on `t`, sorted.
fn numbers(app: &StudioApp, t: TrackId) -> Vec<Option<u32>> {
    let mut n: Vec<Option<u32>> = app.engine.session().track(t).unwrap().playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.take)).collect();
    n.sort_unstable();
    n
}

/// One pass: the old clips under it (and the pieces the placement cut them into) are take 1, those
/// elsewhere stay unnumbered, and the pass placed exactly one clip, take 2.
fn one_pass(numbers: &[Option<u32>]) -> bool {
    numbers.iter().filter(|n| **n == Some(2)).count() == 1 && numbers.contains(&Some(1)) && numbers.iter().all(|n| matches!(n, None | Some(1 | 2)))
}

/// B.1: Record-off, Pause and the fault cleanup each finalize the pass once: one clip, one number,
/// and nothing more placed in the steps after.
#[test]
fn record_off_pause_and_fault_finalize_one_pass() {
    for how in ["record", "pause", "fault"] {
        let (mut app, t, _dir) = recording_over_clips();
        match how {
            "fault" => {
                player(&app).fault_runtime();
                steps(&mut app, 3);
            }
            id => {
                cmd(&mut app, &format!("transport.{id}"), json!({})).unwrap();
            }
        }
        until(&mut app, 40, |a| !a.record_engaged() && !a.finalizing());
        assert!(
            one_pass(&numbers(&app, t)),
            "{how}: one pass, one number: {:?}",
            numbers(&app, t).iter().filter(|n| n.is_some()).collect::<Vec<_>>()
        );
        steps(&mut app, 10);
        assert!(one_pass(&numbers(&app, t)), "{how}: finalized once: {:?}", numbers(&app, t));
    }
}

/// B.1: a take-safe locate finalizes the pass once; retargeting its Resume and cancelling it with
/// Record make no further pass, and a Resume that records nothing assigns no number.
#[test]
fn cancelled_resume_places_no_phantom_pass() {
    for resume in [false, true] {
        let (mut app, t, _dir) = recording_over_clips();
        player(&app).hold_frontiers(true).unwrap();
        cmd(&mut app, "transport.locate", json!({"at": 96_000})).unwrap();
        assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(96_000) });
        assert!(
            one_pass(&numbers(&app, t)),
            "resume {resume}: the locate finalized the pass: {:?}",
            numbers(&app, t).iter().filter(|n| n.is_some()).collect::<Vec<_>>()
        );
        cmd(&mut app, "transport.locate", json!({"at": 144_000})).unwrap();
        assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Resume(144_000) }, "retargeted");
        if resume {
            // The resumed pass runs and is stopped with nothing captured.
            player(&app).hold_frontiers(false).unwrap();
            until(&mut app, 400, |a| matches!(a.lifecycle.phase, TransportPhase::Recording { .. }));
            steps(&mut app, 5);
            cmd(&mut app, "transport.stop", json!({})).unwrap();
        } else {
            cmd(&mut app, "transport.record", json!({})).unwrap();
            player(&app).hold_frontiers(false).unwrap();
        }
        until(&mut app, 40, |a| a.lifecycle.phase == TransportPhase::Stopped && !a.finalizing());
        steps(&mut app, 10);
        assert!(one_pass(&numbers(&app, t)), "resume {resume}: no phantom pass, no number for one that placed nothing: {:?}", numbers(&app, t));
    }
}
