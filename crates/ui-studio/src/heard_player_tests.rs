//! ADR 0072 installment H2 through the device-free Player's own heard records (nothing scripted
//! unless a test says so): the initial plan's map is in the book at a session open, a natural end
//! shows the cursor at once, a tempo edit during play keeps the drawn playhead on its bar and beat,
//! and a record naming a plan the book no longer keeps (65 plans issued since) holds the playhead.
//! The device-free blocks present frames by frame number (`present_device_free_by_frame`), so the
//! records have a presentation map, as a device's do.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::{Services, StudioApp};
use serde_json::json;
use transit_playback::heard::{HeardPublication, HeardRecord};
use transit_playback::timeline_map::Position;
use transit_time::{Samples, TICKS_PER_QUARTER};

const T0: u64 = 1_000_000_000;

struct Rig {
    app: StudioApp,
}

impl Drop for Rig {
    fn drop(&mut self) {
        transit_playback::Player::present_device_free_by_frame(None);
    }
}

impl Rig {
    fn new(engine: transit_engine::Engine) -> Rig {
        let player = transit_playback::Player::prepare_device_free(engine.session_arc()).expect("the device-free Player");
        transit_playback::Player::present_device_free_by_frame(Some(T0));
        let mut app = StudioApp::new(engine, Some(player), Services::default());
        app.test_watch = Some(crate::host::testing::WatchClock::default());
        Rig { app }
    }

    /// One audio block, then the host step.
    fn step(&mut self) {
        self.app.player.as_ref().unwrap().step_device_free();
        self.app.step_host(0.0, 0.0, std::time::Duration::ZERO);
    }

    fn steps_until(&mut self, limit: usize, done: impl Fn(&StudioApp) -> bool) {
        for _ in 0..limit {
            if done(&self.app) {
                return;
            }
            self.step();
        }
        assert!(done(&self.app), "not reached in {limit} steps: {}", self.app.status);
    }

    fn newest_plan(&self) -> u64 {
        self.app.player.as_ref().unwrap().heard_newest_plan_for_test().expect("a plan in the book")
    }

    /// The drawn playhead in fractional ticks under the document's map.
    fn drawn_ticks(&self) -> f64 {
        let s = self.app.engine.session();
        s.tempo.samples_to_ticks_f(self.app.heard_position(), s.sample_rate)
    }
}

/// Rule 2.13 at a session open: the first plan is issued after the open's map book is set, so the
/// records the callback publishes once it adopts that plan name a map the host has, for the
/// default tempo and for another one. Base: no heard reader. Negative control: in
/// `Player::prepare_with`, `owner.service()` before `owner.set_map_book(..)`: the first plan's map
/// is not in the book and `map` is `None`.
#[test]
fn the_initial_plans_map_is_in_the_book_at_a_session_open() {
    for bpm in [120.0, 93.0] {
        let mut engine = transit_engine::Engine::default();
        engine.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        let mut r = Rig::new(engine);
        r.steps_until(20, |app| app.player.as_ref().unwrap().heard_reading().is_some_and(|h| h.record.plan > 0));
        let reading = r.app.player.as_ref().unwrap().heard_reading().unwrap();
        assert_eq!(reading.record.plan, r.newest_plan(), "{bpm} BPM: the record names the first plan");
        let map = reading.map.unwrap_or_else(|| panic!("{bpm} BPM: the first plan's map is in the book"));
        assert_eq!(map.tempo_at_tick(0), bpm, "{bpm} BPM: and it is the session's map");
    }
}

/// Without a latent plug-in (`A` = 0), with frames presented at their own frame numbers, the
/// heard position is the position of the frame the device presents at the callback's host time,
/// the callback's first frame, while B9's render position is the position at the next output
/// frame, after the frames the callback just wrote. So the heard position trails the render
/// position by exactly the frames of the callback being presented (the output buffer), and by
/// nothing else. Observed on the first run of this test (heard 512, render 1,024: one 512-frame
/// callback). Base: no heard position. Negative control: `convert` adding one sample to the
/// record's position: the equality fails by one.
#[test]
fn with_nothing_latent_the_heard_position_trails_render_by_the_callback_being_presented() {
    let mut r = Rig::new(transit_engine::Engine::default());
    r.app.run("transport.play", json!({})).unwrap();
    r.steps_until(40, |app| app.is_playing() && app.engine.transport.heard.is_some());
    let mut checked = 0;
    for _ in 0..20 {
        let before = r.app.engine.transport.position;
        r.step();
        let (render, heard) = (r.app.engine.transport.position, r.app.engine.transport.heard);
        if heard.is_some() && render > before && before > 0 {
            assert_eq!(heard, Some(before), "heard trails render by one callback ({} frames): the previous step's render position", render - before);
            checked += 1;
        }
    }
    assert!(checked > 10, "steady steps checked: {checked}");
}

/// Without a presentation map (no frame presentation: most device-free tests) rule 2.4 takes the
/// callback's first output frame less the claimed delay (none: the device-free blocks carry no
/// stamp), the frame the mapped form counts back from (review N1). So with `A` = 0 the heard
/// position is the previous step's render position: B9's render position less the callback being
/// presented, as with a map, and approximate. Before the N1 fix the fallback read the callback's
/// end, and this test pinned the render position less one sample (heard 1,023, render 1,024); the
/// fix moved it to one callback behind (heard 512, render 1,024: the first run after the fix).
/// Base: no heard position. Negative control (run 2026-12-12): the fallback from the callback's
/// end again (`next_output` in place of the callback's first frame) gives render less one sample,
/// and the equality with the previous step's render position fails.
#[test]
fn without_a_presentation_map_the_heard_position_is_the_callback_being_presented() {
    let mut r = Rig::new(transit_engine::Engine::default());
    transit_playback::Player::present_device_free_by_frame(None);
    r.app.run("transport.play", json!({})).unwrap();
    r.steps_until(40, |app| app.is_playing() && app.engine.transport.heard.is_some());
    let mut checked = 0;
    for _ in 0..20 {
        let before = r.app.engine.transport.position;
        r.step();
        let (render, heard) = (r.app.engine.transport.position, r.app.engine.transport.heard);
        if render > before && before > 0 {
            assert_eq!(heard, Some(before), "the callback being presented: the previous step's render position ({} frames behind)", render - before);
            checked += 1;
        }
        assert_eq!(r.app.heard.shown.map(|h| h.approximate), Some(true), "and is approximate (rule 2.4)");
    }
    assert!(checked > 10, "steady steps checked: {checked}");
}

/// `a_stop_and_a_natural_end_show_the_cursor_at_once`, the natural-end half (rule 2.14): Play Edit
/// over a short selection ends by itself. Two runs: with the Player's own records, and with a
/// record still saying playing once play has begun (as with a latent session, where the heard
/// audio ends `A` plus the output delay after the render: "the last `A` plus output delay of
/// audio is not followed"). In every step in which B9 publishes stopped, no heard position is
/// published and the drawn playhead is the cursor. Negative control (run): `heard_shown` ignoring
/// B9's playing. With the Player's own records alone it PASSED: at `A` = 0 the record of the
/// callback that ended already says stopped, so the mutation changes nothing there; the scripted
/// run is the one that catches it.
#[test]
fn a_natural_end_shows_the_cursor_at_once() {
    for lagging in [false, true] {
        let mut r = Rig::new(transit_engine::Engine::default());
        r.app.run("edit.select", json!({"start": 48_000, "end": 50_048})).unwrap();
        r.app.run("transport.play_selection", json!({})).unwrap();
        let mut played = false;
        for _ in 0..40 {
            r.step();
            if r.app.is_playing() && !played && lagging {
                let record = HeardRecord {
                    position: Position { sample: 48_000, fraction: 0, denominator: 1 },
                    plan: r.newest_plan(),
                    frame: 1,
                    playing: true,
                    approximate: false,
                    generation: 1,
                    output_delay_ns: Some(1_000_000),
                    ordinal: None,
                };
                r.app.player.as_ref().unwrap().script_heard_for_test(HeardPublication { record, ..HeardPublication::none() }, None);
            }
            played |= r.app.is_playing();
            if !r.app.is_playing() {
                assert_eq!(r.app.engine.transport.heard, None, "lagging {lagging}: stopped: nothing published as heard");
                assert_eq!(r.app.heard_position(), r.app.cursor(), "lagging {lagging}: stopped: the drawn playhead is the cursor");
            }
            if played && !r.app.is_playing() {
                break;
            }
        }
        assert!(played && !r.app.is_playing(), "lagging {lagging}: the playback ended by itself: {}", r.app.status);
    }
}

/// A real tempo edit through the engine while playing (ADR 0066 section 2 with rule 2.13): the
/// session's one tempo goes from 120 to 60 BPM in bar 2. The drawn playhead, in ticks under the
/// document's map, never decreases and never skips (each step moves it by at most one block's
/// ticks at 120 BPM, with one step of slack), and once the re-anchor is heard the host shows an
/// exact record again. Base: no heard position. Negative control: `convert` returning the record's
/// own position whatever its map: the records still under the old map are drawn at their old
/// sample positions under the new map, half their tick, and the drawn playhead jumps back.
#[test]
fn a_tempo_edit_while_playing_keeps_the_drawn_playhead_on_its_bar_and_beat() {
    let mut r = Rig::new(transit_engine::Engine::default());
    r.app.run("transport.play", json!({"from": 96_000})).unwrap();
    r.steps_until(40, |app| app.is_playing() && app.engine.transport.heard.is_some());
    for _ in 0..10 {
        r.step();
    }
    // One 256-frame block is 10.24 ticks at 120 BPM; two blocks of slack.
    let most = 2.0 * 256.0 * TICKS_PER_QUARTER as f64 / 24_000.0 + 1.0;
    let mut last = r.drawn_ticks();
    r.app.run("event.tempo", json!({"bpm": 60.0})).unwrap();
    let mut exact_after = false;
    for i in 0..120 {
        r.step();
        let now = r.drawn_ticks();
        assert!(now >= last - 1e-6, "step {i}: the drawn playhead went back from {last} to {now} ticks");
        assert!(now - last <= most, "step {i}: the drawn playhead skipped from {last} to {now} ticks");
        last = now;
        exact_after = r.app.heard.shown.is_some_and(|h| !h.approximate && h.playing);
    }
    assert!(exact_after, "the shown record is exact again after the re-anchor: {:?}", r.app.heard.shown);
    let s = r.app.engine.session();
    assert_eq!(s.tempo.tempo_at_tick(0), 60.0);
}

/// Rule 2.13 through a Player: a record naming plan P is converted with P's map; then 65 plans are
/// issued (one per session change, each adopted) and P's map leaves the book, so a record still
/// naming P holds the drawn playhead where it was and marks it approximate; a record naming a kept
/// plan is shown at once. The record is scripted (to name the old plan across 65 issues); the
/// plans, the book and its eviction are the Player's own. Base: no heard reader. Negative control:
/// `HeardMaps::watch` taking no watermark: P's map leaves after 8 issues, and the record is held
/// while it should still be converted (the first assertion after 8 issues fails).
#[test]
fn a_map_the_book_no_longer_keeps_holds_the_playhead_through_a_player() {
    let mut r = Rig::new(transit_engine::Engine::default());
    r.app.run("transport.play", json!({})).unwrap();
    r.steps_until(40, StudioApp::is_playing);
    let p = r.newest_plan();
    let script = |r: &mut Rig, plan: u64, at: Samples| {
        let record = HeardRecord {
            position: Position { sample: at, fraction: 0, denominator: 1 },
            plan,
            frame: 1,
            playing: true,
            approximate: false,
            generation: 1,
            output_delay_ns: Some(1_000_000),
            ordinal: None,
        };
        r.app.player.as_ref().unwrap().script_heard_for_test(HeardPublication { record, ..HeardPublication::none() }, None);
    };
    script(&mut r, p, 10_000);
    r.step();
    assert_eq!((r.app.engine.transport.heard, r.app.heard.shown.map(|h| h.approximate)), (Some(10_000), Some(false)));
    let mut at = 10_000;
    for _ in 0..1_000 {
        if r.newest_plan() >= p + 65 {
            break;
        }
        let before = r.newest_plan();
        // Any session change issues a plan (a Session-only one here).
        let _ = r.app.engine.session_mut();
        r.step();
        if r.newest_plan() > before && r.newest_plan() < p + 65 {
            // Within the bound the map is kept: the record is converted.
            at += 100;
            script(&mut r, p, at);
            r.step();
            assert_eq!(r.app.engine.transport.heard, Some(at), "{} plans after it: still converted", r.newest_plan() - p);
        }
    }
    assert!(r.newest_plan() >= p + 65, "65 plans issued: newest {} from {p}", r.newest_plan());
    script(&mut r, p, at + 2_400);
    r.step();
    assert_eq!(r.app.engine.transport.heard, Some(at), "the playhead holds where it was");
    assert_eq!(r.app.heard.shown.map(|h| h.approximate), Some(true), "and is approximate");
    let kept = r.newest_plan();
    script(&mut r, kept, at + 4_800);
    r.step();
    assert_eq!((r.app.engine.transport.heard, r.app.heard.shown.map(|h| h.approximate)), (Some(at + 4_800), Some(false)));
}
