//! ADR 0066 open question 2, measured (the maintainer, 2026-12-11: "Automation measurement with
//! T2"): automation WRITTEN during play across a tempo edit. The write pass stamps each point with
//! the host's transport position, which follows the Player's readout; in the interface steps between
//! the edit (the document's map changes at once, `retime` moving the points already written) and
//! the readout of the re-anchored position, that position is still an old-map sample, read under
//! the new map. This test records where each written point lands relative to the audio it was
//! written against, before, between and after, and prints the numbers. No pass threshold (the
//! record states none). Device-free Player, stepped blocks, no wall clock.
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

/// Play from bar 1 at 120 BPM on a MIDI track (ticks timebase: its automation follows the beat) in
/// Write, the fader moving every block, so the pass writes a point every 20 ms of playback with its
/// own value (the value identifies the block it was written in). After 40 blocks the tempo is halved
/// from bar 1 while playing; 40 blocks more, then Stop. For each point: the block it was written in,
/// the audio position the Player played then (and the map it played under), and where the point
/// lies in the final document. Its error is the distance, in quarter notes and in milliseconds at the
/// final tempo, between the point's beat in the document and the beat the audio was on when it was
/// written. Points written before the edit are moved by the edit's retime (on their beat); points
/// written after the Player's re-anchor is read back are stamped with new-map samples (on their
/// beat); points written in between carry an old-map sample read under the new map. Measured
/// (2026-12-11, printed): 19 points before, 0.00 ms off; 1 point between (the block right after
/// the edit), 0.459 quarters (458.67 ms at 60 BPM) EARLY, the distance the re-anchor moved the
/// playhead, so it grows with how far into the song the edit is made; 19 points after, 0.00 ms off.
#[test]
fn automation_written_across_a_tempo_edit_during_play_lands_where_the_measurement_says() {
    let engine = Engine::default();
    let player = Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    // Every point kept: the ramp is a straight line the thinning after the pass would reduce.
    app.ui.thin_after_write = false;
    step(&mut app, 3);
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
    let mut edited = false;
    let mut reanchored = false;
    let mut last = app.player.as_ref().unwrap().position();
    for b in 0..80 {
        if b == 40 {
            app.run("event.tempo", json!({"bpm": 60.0, "at": 0})).unwrap();
            edited = true;
        }
        let value = -40.0 + b as f32 * 0.25;
        app.set_value_merged(crate::fine::Target::Fader(t), value, None).unwrap();
        step(&mut app, 1);
        let at = app.player.as_ref().unwrap().position();
        // The Player's position moves one block per step, except at the re-anchor (a halving
        // doubles it): from then on it plays the edited map.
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
    assert!(pts.len() > 20, "the pass wrote points: {}", pts.len());
    let ms_per_quarter = 1000.0;
    let (mut before, mut between, mut after) = (Vec::new(), Vec::new(), Vec::new());
    for (at, v) in &pts {
        let Some(i) = blocks.iter().position(|b| (b.0 - v).abs() < 1e-3) else { continue };
        let (_, played, under_new) = blocks[i];
        // The audio's beat when the point was written: the Player's position read back in that
        // step (what the transport position follows), under the map it played.
        let audio = quarters(if under_new { &new } else { &old }, played);
        let err = quarters(&new, *at) - audio;
        let row = (i, err, err * ms_per_quarter);
        if i < 40 {
            before.push(row);
        } else if !under_new {
            between.push(row);
        } else {
            after.push(row);
        }
    }
    let worst = |rows: &[(usize, f64, f64)]| rows.iter().map(|r| r.2.abs()).fold(0.0f64, f64::max);
    eprintln!(
        "automation written across 120 to 60 BPM: before the edit {} points, worst {:.2} ms; between the edit and the re-anchor readout {} points (blocks {:?}), worst {:.2} ms; after {} points, worst {:.2} ms (ms at 60 BPM, a block is {:.2} ms of audio)",
        before.len(),
        worst(&before),
        between.len(),
        between.iter().map(|r| r.0).collect::<Vec<_>>(),
        worst(&between),
        after.len(),
        worst(&after),
        BLOCK as f64 / 48.0
    );
    for r in &between {
        eprintln!("  between: block {} error {:+.4} quarters ({:+.2} ms)", r.0, r.1, r.2);
    }
}
