//! Following after the view was moved by hand (ADR 0067 decision 9, amended for #966), through the
//! Player: a start and a locate that the callback applied, from transit or from the followed clock,
//! let both editors follow again. A cycle wrap and a stop do not.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::app_follow_tests::{CONTINUE, START, STOP, following, send, start_by_source, stopped};
use crate::StudioApp;
use crate::host::testing::{DeviceFree, device_free_app};
use serde_json::json;

/// Both editors scrolled by hand while the transport plays, as their drawing takes it up.
fn move_by_hand(app: &mut StudioApp) {
    app.keys.hand.scrolled();
    app.clip_editor.hand.scrolled();
    assert!(!app.keys.hand.follows(true, false) && !app.clip_editor.hand.follows(true, false));
}

fn paused(app: &StudioApp) -> [bool; 2] {
    [app.keys.hand.stopped(), app.clip_editor.hand.stopped()]
}

fn steps(app: &mut DeviceFree, n: usize) {
    for _ in 0..n {
        app.step();
    }
}

#[test]
fn a_start_and_a_locate_of_the_player_let_the_editors_follow_again() {
    let mut d = device_free_app();
    steps(&mut d, 3);
    d.app.engine.session_mut().edit.loop_range = transit_time::Range::new(0, 4_096);
    d.app.engine.session_mut().edit.loop_playback = true;
    d.app.run("transport.play", json!({})).unwrap();
    steps(&mut d, 4);
    assert!(d.app.is_playing(), "{}", d.app.status);
    move_by_hand(&mut d.app);
    // Through several wraps.
    let mut wraps = 0;
    let mut last = d.app.engine.transport.position;
    for _ in 0..40 {
        d.step();
        let at = d.app.engine.transport.position;
        wraps += usize::from(at < last);
        last = at;
        assert_eq!(paused(&d.app), [true; 2], "at {at}, after {wraps} wraps");
    }
    assert!(wraps >= 3, "the cycle wrapped: {wraps}");
    d.app.run("transport.locate", json!({"at": 1_024})).unwrap();
    steps(&mut d, 3);
    assert_eq!(paused(&d.app), [false; 2], "a locate while playing");
    move_by_hand(&mut d.app);
    d.app.run("transport.stop", json!({})).unwrap();
    steps(&mut d, 6);
    assert!(!d.app.is_playing());
    d.app.run("transport.play", json!({})).unwrap();
    steps(&mut d, 6);
    assert!(d.app.is_playing(), "{}", d.app.status);
    assert_eq!(paused(&d.app), [false; 2], "the next start");
}

#[test]
fn the_followed_clocks_continue_and_song_position_let_the_editors_follow_again() {
    let (mut r, drum) = following("editor-follow-hand");
    start_by_source(&mut r, &drum, "playing from the source's Start");
    r.steps(4);
    move_by_hand(&mut r.app);
    r.steps(4);
    assert_eq!(paused(&r.app), [true; 2], "playing on keeps it");
    send(&r, &drum, &[STOP]);
    r.until("stopped by the source's Stop", stopped);
    // The song position the master gives is where its Continue then starts.
    send(&r, &drum, &[0xf2, 16, 0]);
    send(&r, &drum, &[CONTINUE]);
    r.until("followed again after the Continue", |r| r.app.is_playing() && paused(&r.app) == [false; 2]);
    // A Song Position while playing is a locate.
    r.steps(4);
    move_by_hand(&mut r.app);
    send(&r, &drum, &[0xf2, 32, 0]);
    r.until("followed again after the Song Position", |r| paused(&r.app) == [false; 2]);
}

/// The source's Start starts nothing while transit plays, so the view moved by hand stays. From
/// stopped it does.
#[test]
fn the_followed_clocks_start_lets_the_editors_follow_again_only_from_stopped() {
    let (mut r, drum) = following("editor-follow-start");
    start_by_source(&mut r, &drum, "playing from the source's Start");
    r.steps(4);
    move_by_hand(&mut r.app);
    for again in [START, CONTINUE] {
        send(&r, &drum, &[again]);
        r.settle_ingress();
        r.steps(8);
        assert!(r.app.is_playing());
        assert_eq!(paused(&r.app), [true; 2], "{again:#x} while playing");
    }
    send(&r, &drum, &[STOP]);
    r.until("stopped by the source's Stop", stopped);
    send(&r, &drum, &[START]);
    r.until("followed again after the Start", |r| r.app.is_playing() && paused(&r.app) == [false; 2]);
}
