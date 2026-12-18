//! ADR 0073 Part 3.1 (the maintainer: "Leave the plugin transport unchanged.") at the playback
//! level: a latent instrument (`clap:test.seen`, 960 samples) rendered through the real callback
//! (the loop trace harness; nothing opened) is handed, call by call, the render position of the
//! call: the first playing call of a start from 0 or 48,000 is at exactly that position; every
//! later call is at the previous call's end, except where the player's own Locate (a `Locate`
//! command sent while playing) moves it to exactly the Locate's position, or where a loop's last
//! call, cut at the loop's end, wraps to the loop's start. Blocks of 32, 128 and 512. The VST3 and
//! CLAP hosts carry the same transport into their real fields (`transport_fields.rs` in each host).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::loop_trace_tests::{Action, Timing, run_timed};
use crate::player::audio::tests::fakes::{LATENT, SEEN};
use crate::player::midi_out::sync::PortConfig;
use transit_model::{ChannelFormat, Insert, Session, TrackKind};
use transit_time::Range;

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn session() -> Session {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Seen"));
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.seen"));
    s
}

/// The playing calls of a run of `script` for `frames` output frames: (position, frames).
fn seen(script: &[(u64, Action)], frames: u64, block: usize) -> Vec<(i64, usize)> {
    SEEN.lock().unwrap().clear();
    let config = PortConfig { transport: true, ..PortConfig::default() };
    let _ = run_timed(session(), config, script, frames, LATENT as u64, Timing { block, ..Timing::default() });
    let seen = SEEN.lock().unwrap();
    seen.iter().filter(|(t, _)| t.playing).map(|(t, n)| (t.samples, *n)).collect()
}

#[test]
fn a_latent_instrument_is_handed_the_render_position_through_a_playback_locate() {
    let _one = one_at_a_time();
    let mut wrong = Vec::new();
    for from in [0i64, 48_000] {
        for block in [32usize, 128, 512] {
            let to = from + 30_000;
            let calls = seen(&[(0, Action::Play { from, looped: None }), (9_600, Action::Locate(to))], 24_000, block);
            let name = format!("from {from} block {block}");
            if calls.first().map(|c| c.0) != Some(from) {
                wrong.push(format!("{name}: the first playing call at {:?}, want {from}", calls.first()));
            }
            let mut located = 0;
            for w in calls.windows(2) {
                let ((p, n), next) = (w[0], w[1].0);
                if next == to && p + n as i64 != to {
                    located += 1;
                } else if next != p + n as i64 {
                    wrong.push(format!("{name}: a call at {next} after ({p}, {n})"));
                }
            }
            if located != 1 {
                wrong.push(format!("{name}: {located} moves to the Locate's position {to}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_latent_instrument_is_handed_the_render_position_across_loop_wraps() {
    let _one = one_at_a_time();
    let mut wrong = Vec::new();
    for from in [0i64, 48_000] {
        for block in [32usize, 128, 512] {
            let looped = Range { start: from, end: from + 3_017 };
            let calls = seen(&[(0, Action::Play { from, looped: Some(looped) })], 12_000, block);
            let name = format!("from {from} block {block}");
            if calls.first().map(|c| c.0) != Some(from) {
                wrong.push(format!("{name}: the first playing call at {:?}, want {from}", calls.first()));
            }
            let mut wraps = 0;
            for w in calls.windows(2) {
                let ((p, n), next) = (w[0], w[1].0);
                if p + n as i64 > looped.end {
                    wrong.push(format!("{name}: a call ({p}, {n}) past the loop's end {}", looped.end));
                }
                if p + n as i64 == looped.end && next == looped.start {
                    wraps += 1;
                } else if next != p + n as i64 {
                    wrong.push(format!("{name}: a call at {next} after ({p}, {n})"));
                }
            }
            if wraps < 2 {
                wrong.push(format!("{name}: {wraps} wraps"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
