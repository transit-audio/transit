//! The consumers of the readouts (ADR 0062 B9, slice S2g; tables C): the stopped-position
//! distinction that B9 keeps, and three readers that act on `position()` or `is_playing()`, not
//! only draw them: Cycle's default region, the starting cursor of Step entry, and the Audio Devices
//! reopen's wording. The three changed-consumer tests run audio blocks without a following host
//! step, so the Player advances while the published pair stays unchanged. Commands, the device-free Player and its reopen seam only,
//! so the same file builds on the base the slice changes: the stopped distinction passes there
//! too, and the other three fail there (they read the Player directly before S2g).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;

/// One bar of 4/4 at 120 BPM and 48 kHz (the default session).
const BAR: i64 = 96_000;

fn app_with(engine: transit_engine::Engine) -> StudioApp {
    let player = transit_playback::Player::prepare_device_free(engine.session_arc()).unwrap();
    let mut app = StudioApp::new(engine, Some(player), Services::default());
    for _ in 0..3 {
        step(&mut app);
    }
    app
}

/// One audio block, then the host step.
fn step(app: &mut StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
    app.step_host(0.0, 0.0, std::time::Duration::ZERO);
}

/// One audio block and no host step: the Player moves on, nothing is published.
fn audio_only(app: &StudioApp) {
    app.player.as_ref().unwrap().step_device_free();
}

fn player_position(app: &StudioApp) -> i64 {
    app.player.as_ref().unwrap().position()
}

/// Play from the start until playback is published, then three more steps.
fn play(app: &mut StudioApp) {
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..40 {
        if app.engine.transport.playing {
            break;
        }
        step(app);
    }
    for _ in 0..3 {
        step(app);
    }
    assert!(app.engine.transport.playing, "{}", app.status);
}

/// While stopped, `position()` and `ui.inspect`'s position are the working cursor, and
/// `transport.status` reports the published transport position, which after a stopped Locate is
/// where the Player stands. B9 keeps this (the same before S2g).
#[test]
fn a_stopped_locate_keeps_the_cursor_readouts_apart_from_the_status_position() {
    let mut app = app_with(transit_engine::Engine::default());
    app.run("transport.locate", json!({"at": 48_000})).unwrap();
    for _ in 0..3 {
        step(&mut app);
    }
    assert!(!app.is_playing());
    let inspected = app.inspect(&egui::Context::default());
    let status = app.run("transport.status", json!({})).unwrap();
    assert_eq!((app.cursor(), app.position(), inspected["position"].as_i64().unwrap()), (48_000, 48_000, 48_000));
    assert_eq!((status["playing"].as_bool().unwrap(), status["position"].as_i64().unwrap()), (false, player_position(&app)));
    assert_eq!(player_position(&app), 0, "a stopped Locate moves no Player");
}

/// Cycle on with no region: the four bars default from the published playhead (B9), not from
/// where the Player is by now. The published playhead is in bar 1 and the Player has crossed into
/// bar 2 since: the region starts at bar 1. Before S2g it started at bar 2.
#[test]
fn cycle_on_defaults_its_region_from_the_published_playhead() {
    let mut app = app_with(transit_engine::Engine::default());
    play(&mut app);
    app.run("transport.locate", json!({"at": BAR - 4_096})).unwrap();
    for _ in 0..40 {
        if app.engine.transport.position >= BAR - 4_096 {
            break;
        }
        step(&mut app);
    }
    let published = app.engine.transport.position;
    assert!((BAR - 4_096..BAR).contains(&published), "{published}");
    for _ in 0..40 {
        if player_position(&app) >= BAR {
            break;
        }
        audio_only(&app);
    }
    assert!(player_position(&app) >= BAR && app.engine.transport.position == published);
    assert!(app.engine.session().edit.loop_range.is_empty() && app.engine.session().edit.selected_clips.is_empty());
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    let region = app.engine.session().edit.loop_range;
    assert_eq!((region.start, region.end), (0, 4 * BAR));
}

/// Step entry turned on with no selection inside the clip and no grid click starts at the
/// playhead inside the clip: the published playhead, not the Player's position since. Before S2g
/// it started at the Player's position. Since ADR 0072 the drawn playhead is the heard position
/// published in the same step (`Transport::playhead`), which trails B9's render position by the
/// callback being presented; this test read the render position, which matched only while the
/// device-free heard position was the render position less one sample (same tick), until the
/// rule 2.4 fallback was made to agree with the mapped form (review N1: tick 61 against 82).
/// Negative control (run 2026-12-12): Step entry reading the render position
/// (`engine.transport.position`) starts at tick 82, not the drawn playhead's 61.
#[test]
fn step_entry_starts_at_the_published_playhead() {
    use transit_model::{ChannelFormat, Clip, Session, TrackKind};
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    assert!(transit_engine::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 4 * BAR, transit_midi::Sequence::default())));
    let mut app = app_with(transit_engine::Engine::new(s));
    play(&mut app);
    let published = app.engine.transport.playhead();
    assert!(app.engine.transport.heard.is_some(), "the heard position is published while playing");
    audio_only(&app);
    let moved = player_position(&app);
    let s = app.engine.session();
    let tick = |at: i64| s.tempo.samples_to_ticks(at, s.sample_rate);
    let (at_published, at_moved) = (tick(published), tick(moved));
    assert!(at_published > 0 && at_published != at_moved, "{at_published} {at_moved}");
    app.keys.clip = Some(id);
    app.keys.click_tick = None;
    app.step_toggle();
    assert!(app.keys.step.on);
    assert_eq!(app.keys.step.cursor, at_published);
}

/// A playback that has ended on the audio side but is still published as playing: reopening the
/// audio devices before the next host step says playback was stopped to change them, from the
/// published playing (B9). Before S2g it read the Player, already stopped, and said nothing.
#[test]
fn the_audio_devices_reopen_words_from_the_published_playing() {
    let mut app = app_with(transit_engine::Engine::default());
    app.run("edit.select", json!({"start": 48_000, "end": 58_240})).unwrap();
    app.run("transport.play_selection", json!({})).unwrap();
    for _ in 0..40 {
        if app.engine.transport.playing {
            break;
        }
        step(&mut app);
    }
    assert!(app.engine.transport.playing && app.player.as_ref().unwrap().is_playing(), "{}", app.status);
    for _ in 0..40 {
        if !app.player.as_ref().unwrap().is_playing() {
            break;
        }
        audio_only(&app);
    }
    assert!(!app.player.as_ref().unwrap().is_playing(), "the selection's end ended the playback");
    assert!(app.engine.transport.playing, "not published yet");
    app.reopen_with = Some(Box::new(|session, _cfg| transit_playback::Player::prepare_device_free(session).unwrap()));
    app.reopen_audio().unwrap();
    let said = app.status.last_text();
    assert!(said.starts_with("Playback stopped to change devices. "), "{said}");
}
