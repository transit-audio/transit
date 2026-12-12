//! ADR 0066 open question 2 (the maintainer, 2026-12-11: "Automation measurement with T2"; ruled:
//! a fader move stays at the musical moment it was made): automation WRITTEN during play across a
//! tempo edit. The write pass stamps each point with the host's transport position, which follows
//! the Player's readout; in the interface steps between the edit (the document's map changes at
//! once, `retime` moving the points already written) and the Player's re-anchor, that position is a
//! sample of the old map, which the host now puts on its beat under the new one. Device-free
//! Player, stepped blocks, no wall clock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_model::{AutoParam, TrackId};
use transit_playback::Player;
use transit_time::TempoMap;

/// Frames per `Player::step_device_free`.
const BLOCK: i64 = 512;

fn step(app: &mut StudioApp, n: usize) {
    for _ in 0..n {
        app.player.as_ref().unwrap().step_device_free();
        app.step_host(0.0, 0.0, std::time::Duration::ZERO);
    }
}

/// The volume points of track `t` (sample, value).
fn points(app: &StudioApp, t: TrackId) -> Vec<(i64, f32)> {
    app.engine.session().track(t).unwrap().lane(&AutoParam::Volume).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect()).unwrap_or_default()
}

/// A point's musical position (quarter notes) under `map`.
fn quarters(map: &TempoMap, at: i64) -> f64 {
    map.samples_f_to_ticks_f(at as f64, transit_time::SampleRate::HZ_48000) / transit_time::TICKS_PER_QUARTER as f64
}

/// Play from bar 1 at `from` BPM on a MIDI track (ticks timebase: its automation follows the beat)
/// in Write, the fader moving every block, so the pass writes a point every 20 ms of playback with
/// its own value (the value identifies the block it was written in). After `edit` blocks the tempo
/// becomes `to` from bar 1 while playing; `edit` blocks more, then Stop. For each point: the block
/// it was written in, the audio position the Player played then (and the map it played under), and
/// the error between the point's beat in the final document and the beat the audio was on, in
/// quarter notes. Returns the worst errors before the edit, between the edit and the Player's
/// re-anchor, and after, and how many points lie between.
fn written_across_an_edit(from: f64, to: f64, edit: usize) -> ([f64; 3], usize) {
    let engine = Engine::default();
    let player = Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    // Every point kept: the ramp is a straight line the thinning after the pass would reduce.
    app.ui.thin_after_write = false;
    step(&mut app, 3);
    if from != 120.0 {
        app.run("event.tempo", json!({"bpm": from, "at": 0})).unwrap();
        step(&mut app, 3);
    }
    let t = app.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    let t = TrackId(t);
    app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "write"})).unwrap();
    step(&mut app, 3);
    let old = app.engine.session().tempo.clone();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..40 {
        if app.player.as_ref().unwrap().is_playing() {
            break;
        }
        step(&mut app, 1);
    }
    // (value written, Player position, played under the edited map?) per block.
    let mut blocks: Vec<(f32, i64, bool)> = Vec::new();
    let (mut edited, mut reanchored) = (false, false);
    let mut last = app.player.as_ref().unwrap().position();
    for b in 0..2 * edit {
        if b == edit {
            app.run("event.tempo", json!({"bpm": to, "at": 0})).unwrap();
            edited = true;
        }
        let value = -40.0 + b as f32 * 0.05;
        app.set_value_merged(crate::fine::Target::Fader(t), value, None).unwrap();
        step(&mut app, 1);
        let at = app.player.as_ref().unwrap().position();
        // The Player's position moves one block per step, except at the re-anchor: from then on
        // it plays the edited map.
        if edited && at - last != BLOCK {
            reanchored = true;
        }
        last = at;
        blocks.push((value, at, reanchored));
    }
    app.run("transport.stop", json!({})).unwrap();
    step(&mut app, 3);
    assert!(reanchored, "the Player re-anchored");
    let new = app.engine.session().tempo.clone();
    let pts = points(&app, t);
    assert!(pts.len() > edit / 2, "the pass wrote points: {}", pts.len());
    let (mut worst, mut between) = ([0.0f64; 3], 0);
    for (at, v) in &pts {
        let Some(i) = blocks.iter().position(|b| (b.0 - v).abs() < 1e-3) else { continue };
        let (_, played, under_new) = blocks[i];
        // The audio's beat when the point was written: the Player's position read back in that
        // step, under the map it played.
        let audio = quarters(if under_new { &new } else { &old }, played);
        let err = (quarters(&new, *at) - audio).abs();
        let k = if i < edit {
            0
        } else if !under_new {
            between += 1;
            1
        } else {
            2
        };
        worst[k] = worst[k].max(err);
    }
    (worst, between)
}

/// ADR 0066 open question 2, ruled (2026-12-11: a fader move stays at the musical moment it was
/// made): automation written during play across a tempo edit lands on the beat the audio was on,
/// before, between the edit and the Player's re-anchor, and after, within one interface frame's
/// worth of audio (a block) at the final tempo: 120 to 60 BPM, 90 to 120 BPM and 120 to 240 BPM,
/// edited early (after 40 blocks) and late in the song (after 400). The Player publishes its
/// position with the fingerprint of the map it is a sample of, and the host puts a position read
/// under an earlier map on its beat (`StudioApp::played_position`). Base failure (measured
/// 2026-12-11, printed then): 120 to 60 BPM after 40 blocks, the one point between was 0.459
/// quarters (458.67 ms at 60 BPM) early, the distance the re-anchor moved the playhead, growing
/// with how far into the song the edit is made. Control: `played_position` returns the position
/// as read.
#[test]
fn automation_written_across_a_tempo_edit_during_play_stays_on_its_beat() {
    for (from, to) in [(120.0, 60.0), (90.0, 120.0), (120.0, 240.0)] {
        for edit in [40usize, 400] {
            let (worst, between) = written_across_an_edit(from, to, edit);
            // One block of audio, in quarter notes at the final tempo.
            let block = BLOCK as f64 / 48_000.0 * to / 60.0;
            eprintln!(
                "{from} to {to} BPM after {edit} blocks: worst error before {:.4}, between ({between} points) {:.4}, after {:.4} quarters (a block is {block:.4})",
                worst[0], worst[1], worst[2]
            );
            for (w, when) in worst.iter().zip(["before", "between the edit and the re-anchor", "after"]) {
                assert!(
                    *w <= block + 1e-9,
                    "{from} to {to} BPM after {edit} blocks, {when}: a point {w:.4} quarters off its beat (a block is {block:.4})"
                );
            }
        }
    }
}
