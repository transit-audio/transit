//! MIDI Continue received while a Stop is pending, with and without a Locate that sets where the
//! transport parks (ADR 0062: D5, a Locate while a Stop is pending sets the Park target and sends
//! nothing; section 9, Park completion with `Target(at)` writes retained, position and cursor, and
//! Continue reads retained; buttons received during StopPending stay in the button queue). These
//! tests pin today's behavior, which hardware sync slice 1 (ADR 0043) builds on: the Continue stays
//! in the MIDI button queue (it is not the lifecycle's held start), nothing is submitted while the
//! Stop is pending, and after the Stop completes exactly one start is submitted, at the retained
//! position Park completion wrote.
//!
//! Attempts are observed, not only the phase. While the Stop is pending the Player's receipts and
//! acknowledgment frontiers are held, so a submission the Player took could not retire: the
//! request ledger's tracked counts at every step show every submission made. After completion the
//! receipts are held again, and the Player's own receipts are read at the end: the actions the
//! device-free Player applied, in order, with their payloads. Stop submissions are counted at the
//! Player port. Commands, the device-free Player, its seams, and the MIDI transport feed's test
//! input only; no wall clock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::player_port::stop_attempts_for_test;
use crate::host::lifecycle::{AfterStop, ParkEnd, TransportPhase};
use crate::{Services, StudioApp};
use serde_json::json;
use transit_playback::{PlayerCommand, PlayerNotice};

/// Where the cursor and the retained position are before Play (the start of playback).
const BEFORE: i64 = 24_000;
/// Where the Player stands when the Stop is submitted, and where the Stop leaves it: eight blocks
/// after the start at `BEFORE`.
const STOP_AT: i64 = 27_584;
/// The device-free Player's block, in frames.
const BLOCK: i64 = 512;

fn app() -> StudioApp {
    let engine = transit_engine::Engine::default();
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// One audio block, then the host step. The device-free Player has no MIDI input attached, so the
/// feed's `retain_midi_buttons` would discard every queued button (a controller's queued buttons
/// are kept while the input they came from stays attached and their offer stays admitted; without
/// this hand-back the queued Continue is gone at the next step and nothing starts). So the queue is
/// handed back first, through the feed's test input, ahead of any new button: the feed then
/// dispatches it as it dispatches a kept queue (the queue before new buttons, in order).
fn step(app: &mut StudioApp) {
    let queued = std::mem::take(&mut app.midi_transport.waiting);
    app.test_midi_buttons.splice(0..0, queued);
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// A MIDI Continue (0xFB) from a controller, offered to the MIDI transport feed.
fn midi_continue(stamp: u64) -> transit_playback::ButtonEvent {
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 1, host_arrival_ns: stamp, seq: stamp };
    raw.bytes[0] = 0xfb;
    transit_playback::ButtonEvent { device: "Controller".into(), generation: 1, raw }
}

/// One step of a script, run while the Stop is pending.
#[derive(Clone, Copy)]
enum Ev {
    /// `transport.locate` to this position (a command, as from the keyboard or the ruler).
    Locate(i64),
    /// A MIDI Continue offered to the feed; the next step's feed takes it.
    Continue,
    /// One audio block and one host step.
    Step,
}

/// What one step shows: the phase, the tracked starts and Locates, the MIDI button queue, the
/// lifecycle's held start, the Player's own running state and position, the retained position.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snap {
    phase: TransportPhase,
    starts: u32,
    locates: u32,
    queued: usize,
    held: bool,
    playing: bool,
    position: i64,
    retained: i64,
}

fn snap(app: &StudioApp) -> Snap {
    let t = app.lifecycle.requests.tracked();
    let p = app.player.as_ref().unwrap();
    Snap {
        phase: app.lifecycle.phase,
        starts: t.starts,
        locates: t.locates,
        queued: app.midi_transport.waiting.len(),
        held: app.lifecycle.held.get().is_some(),
        playing: p.is_playing(),
        position: p.position(),
        retained: app.retained(),
    }
}

/// An action the device-free Player applied (a receipt it returned).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Applied {
    Play { from: i64, end: Option<i64>, looped: bool },
    Locate(i64),
    Other(String),
}

/// What one script produced.
#[derive(Debug)]
struct Run {
    /// Each Locate's command reply (`transport`).
    locate_replies: Vec<String>,
    /// After each step of the script, the Stop still pending (receipts and frontiers held).
    pending: Vec<Snap>,
    /// After the step in which the Stop completed (receipts and frontiers released).
    completed: Snap,
    /// After the next step (receipts held again from here).
    dispatched: Snap,
    /// The status line then.
    status: String,
    /// The Player's position after each of the four steps after that.
    positions: Vec<i64>,
    /// The tracked starts after those four steps.
    starts_at_end: u32,
    /// The actions the Player applied after completion, in order.
    applied: Vec<Applied>,
    /// Stop submissions attempted from the Stop command to the end.
    stops: u64,
}

/// Playing from `BEFORE`; the Stop command with the Player's receipts and frontiers held; the
/// script; then the receipts and frontiers released and the steps that follow.
fn run(script: &[Ev]) -> Run {
    let mut app = app();
    app.run("transport.locate", json!({"at": BEFORE})).unwrap();
    step(&mut app);
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..8 {
        step(&mut app);
    }
    let before = snap(&app);
    assert_eq!(
        (before.phase, before.playing, before.position, before.retained, app.cursor()),
        (TransportPhase::Playing, true, STOP_AT, BEFORE, BEFORE),
        "playing from {BEFORE}, eight blocks in"
    );
    let p = app.player.as_ref().unwrap();
    p.hold_notices(true);
    p.hold_frontiers(true).unwrap();
    let stops = stop_attempts_for_test();
    assert_eq!(app.run("transport.stop", json!({})).unwrap()["transport"], "submitted");
    assert_eq!(app.lifecycle.phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } });
    let (mut locate_replies, mut pending) = (Vec::new(), Vec::new());
    for (n, ev) in script.iter().enumerate() {
        match *ev {
            Ev::Locate(at) => {
                let reply = app.run("transport.locate", json!({"at": at})).unwrap();
                locate_replies.push(reply["transport"].as_str().unwrap().to_string());
            }
            Ev::Continue => app.test_midi_buttons.push(midi_continue(n as u64 + 1)),
            Ev::Step => {
                step(&mut app);
                pending.push(snap(&app));
            }
        }
    }
    let p = app.player.as_ref().unwrap();
    p.hold_notices(false);
    p.hold_frontiers(false).unwrap();
    step(&mut app);
    let completed = snap(&app);
    app.player.as_ref().unwrap().hold_notices(true);
    step(&mut app);
    let dispatched = snap(&app);
    let status = app.status.to_string();
    let mut positions = Vec::new();
    for _ in 0..4 {
        step(&mut app);
        positions.push(app.player.as_ref().unwrap().position());
    }
    let starts_at_end = app.lifecycle.requests.tracked().starts;
    let p = app.player.as_ref().unwrap();
    p.hold_notices(false);
    let mut buffer = [None; 64];
    let n = p.poll_notices(&mut buffer).unwrap();
    let applied = buffer[..n]
        .iter()
        .flatten()
        .filter_map(|notice| match notice {
            PlayerNotice::Action(r) => Some(match r.payload {
                PlayerCommand::Play { from, end, looped } => Applied::Play { from, end, looped: looped.is_some() },
                PlayerCommand::Locate(at) => Applied::Locate(at),
                other => Applied::Other(format!("{other:?}")),
            }),
            PlayerNotice::Session(_) => None,
        })
        .collect();
    Run { locate_replies, pending, completed, dispatched, status, positions, starts_at_end, applied, stops: stop_attempts_for_test() - stops }
}

/// The checks every script shares, for a start expected at `at`, with `park` the Park end the last
/// step before completion showed.
fn assert_continue_waits_then_starts_at(run: &Run, park: ParkEnd, at: i64) {
    // While the Stop is pending: nothing submitted (with receipts and frontiers held, a submitted
    // start or Locate would stay tracked), the Player where the Stop left it, the retained position
    // not yet written, and no start held by the lifecycle.
    for (n, s) in run.pending.iter().enumerate() {
        assert!(matches!(s.phase, TransportPhase::StopPending { then: AfterStop::Park { .. } }), "step {n}: {s:?}");
        assert_eq!((s.starts, s.locates, s.held, s.retained), (0, 0, false, BEFORE), "step {n}: nothing submitted or held: {s:?}");
        assert_eq!((s.playing, s.position), (false, STOP_AT), "step {n}: the Player stopped and does not move: {s:?}");
    }
    let last = run.pending.last().unwrap();
    assert_eq!(last.phase, TransportPhase::StopPending { then: AfterStop::Park { end: park } }, "{last:?}");
    assert_eq!(last.queued, 1, "the Continue waits in the MIDI button queue");
    assert!(run.locate_replies.iter().all(|r| r == "no_effect"), "a Locate while the Stop is pending sends nothing: {:?}", run.locate_replies);
    // The step in which the Stop completes: its feed ran before the receipts, so the Continue is
    // still queued; Park completion wrote the retained position.
    assert_eq!(
        run.completed,
        Snap { phase: TransportPhase::Stopped, starts: 0, locates: 0, queued: 1, held: false, playing: false, position: STOP_AT, retained: at },
        "Stopped, the Continue still queued, retained := {at}"
    );
    // The next step's feed dispatches it: one start, from the retained position.
    assert_eq!(
        run.dispatched,
        Snap { phase: TransportPhase::StartPending, starts: 1, locates: 0, queued: 0, held: false, playing: false, position: STOP_AT, retained: at },
        "one start submitted, the queue empty"
    );
    assert_eq!(run.status, "Transport from Controller: Continue");
    assert_eq!(run.positions, [at + BLOCK, at + 2 * BLOCK, at + 3 * BLOCK, at + 4 * BLOCK], "the Player plays from {at}");
    assert_eq!(run.starts_at_end, 1, "no second start (receipts held, so the first is still tracked)");
    assert_eq!(run.applied, [Applied::Play { from: at, end: None, looped: false }], "the Player applied exactly one action: Play from {at}");
    assert_eq!(run.stops, 1, "the Stop command's one Stop; no other Stop attempted");
}

/// The tracking issue's case: a Locate while the Stop is pending becomes the Park target; a MIDI
/// Continue then arrives through the MIDI transport feed before the Stop completes. Nothing is
/// submitted while the Stop is pending; the Continue stays in the button queue; once stopped,
/// exactly one start is submitted and it starts at the Park target (96 000), not at the position
/// before the Locate (24 000), not at 0, and not where the Stop left the Player (27 584).
#[test]
fn a_midi_continue_after_a_park_locate_waits_and_starts_at_the_park_target() {
    let run = run(&[Ev::Locate(96_000), Ev::Continue, Ev::Step, Ev::Step, Ev::Step]);
    assert_eq!(run.pending[0].queued, 1, "the first step's feed queued the Continue: {:?}", run.pending[0]);
    assert_continue_waits_then_starts_at(&run, ParkEnd::Target(96_000), 96_000);
}

/// Neighbor (a): the Continue first, then the Locate, both before the Stop completes. The Continue
/// reads no position when it arrives: it is dispatched after completion and starts at the retained
/// position then, which the Locate's Park target wrote.
#[test]
fn a_midi_continue_before_a_park_locate_still_starts_at_the_park_target() {
    let run = run(&[Ev::Continue, Ev::Step, Ev::Step, Ev::Locate(96_000), Ev::Step]);
    assert_eq!(run.pending[1].phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::AtCursor } }, "no target before the Locate");
    assert_continue_waits_then_starts_at(&run, ParkEnd::Target(96_000), 96_000);
}

/// Neighbor (b): no Locate. Park at the cursor writes the stop position the Player applied as the
/// retained position, and the queued Continue starts there, not at the cursor (24 000).
#[test]
fn a_midi_continue_without_a_locate_starts_at_the_retained_stop_position() {
    let run = run(&[Ev::Continue, Ev::Step, Ev::Step, Ev::Step]);
    assert_continue_waits_then_starts_at(&run, ParkEnd::AtCursor, STOP_AT);
}

/// Neighbor (c): a Locate, the Continue, then a second Locate before the Stop completes. The second
/// Locate replaces the Park target, and the Continue starts at it (48 000), not at the first
/// target (96 000).
#[test]
fn a_second_park_locate_after_a_midi_continue_replaces_its_start_position() {
    let run = run(&[Ev::Locate(96_000), Ev::Continue, Ev::Step, Ev::Step, Ev::Locate(48_000), Ev::Step]);
    assert_eq!(run.pending[1].phase, TransportPhase::StopPending { then: AfterStop::Park { end: ParkEnd::Target(96_000) } });
    assert_continue_waits_then_starts_at(&run, ParkEnd::Target(48_000), 48_000);
}
