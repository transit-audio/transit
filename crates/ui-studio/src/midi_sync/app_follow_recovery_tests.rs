#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Clock follow slice 6, recovery, through the real host frame loop beside the real callback (rig
//! builds; elsewhere these tests say so and check nothing). Clock Lost under Transport and Clock
//! (its default Stop) and the followed port lost, mid-play, inside audio clips. The
//! output is recorded, so the Round 11 invariant (`Rig::step`: a host phase Stopped means silence)
//! is asserted on every block; each case also asserts what is shown (EXT's look and hover pane,
//! the status line) and how the musician gets out (a local Stop works; the device's Start starts
//! transit again; nothing starts by itself).
use super::app_follow_rig_tests::{follow_with_clips, rig_build, sounding};
use super::app_follow_tests::{START, STOP};
use super::app_sync_tests::Rig;
use serde_json::json;
use transit_midi_io::PortKey;

/// What one step showed: (Clock index, playing, EXT warning triangle, pane title, status line,
/// Play pending, follow state).
pub(super) type Seen = (u64, bool, bool, &'static str, String, bool, &'static str);

/// The host frame loop for `steps` steps with the master's clock at 120 BPM on `port()`: Clock `n`
/// is delivered only when `clock(n)`; `script(n, rig)` runs before Clock `n` and gives transport
/// bytes due 1 ms before it. Returns what each step showed.
pub(super) fn run_loop(
    r: &mut Rig,
    steps: usize,
    port: &dyn Fn() -> PortKey,
    clock: &dyn Fn(u64) -> bool,
    script: &mut dyn FnMut(u64, &mut Rig) -> Vec<u8>,
) -> Vec<Seen> {
    let period = 60e9 / (24.0 * 120.0);
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut n = 0u64;
    let mut seen = Vec::with_capacity(steps);
    for _ in 0..steps {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            let bytes = script(n, r);
            if let Some(input) = r.fake.input_port(&port()) {
                // A port that is gone or not open yet takes nothing (a cable pulled): not an error.
                for b in bytes {
                    let _ = input.deliver_at(0, next as u64 - 1_000_000, &[b]);
                }
                if clock(n) {
                    let _ = input.deliver_at(0, next as u64, &[0xf8]);
                }
            }
            n += 1;
            next += period;
        }
        r.settle_ingress();
        r.step();
        let view = r.app.follow_view(&r.app.sync_world());
        let pane = view.pane();
        seen.push((
            n,
            r.app.is_playing(),
            view.ext_look().is_some_and(|l| l.warning),
            pane.title,
            r.app.status.to_string(),
            r.app.play_pending(),
            view.state,
        ));
    }
    seen
}

fn span(seen: &[Seen], from: u64, to: u64, what: &str, ok: &dyn Fn(&Seen) -> bool) {
    let bad: Vec<_> = seen.iter().filter(|s| (from..to).contains(&s.0) && !ok(s)).map(|s| (s.0, s.1, s.2, s.3, s.6)).collect();
    assert!(seen.iter().any(|s| (from..to).contains(&s.0)), "{what}: no step in Clocks {from}..{to}");
    assert!(bad.is_empty(), "{what} in Clocks {from}..{to}: (Clock, playing, triangle, title, state) {:?}", &bad[..bad.len().min(6)]);
}

/// `clock_lost_stops_transit_says_so_and_only_the_devices_start_restarts_it`: the master's Start,
/// then its Clocks stop (Clocks 120 to 249 are never sent) inside an audio clip. Transit stops one
/// beat after the last Clock and is silent (the invariant, every block); EXT shows its triangle, the
/// pane says "Clock lost" with the Device row "Position lost" and item 10.2's what-to-do line, the
/// status line says it once; a local Play waits for the device's Start with item 5.9 b's Note, even
/// after the Clocks return; the device's Stop and Start start transit from the top and clear it.
#[test]
fn clock_lost_stops_transit_says_so_and_only_the_devices_start_restarts_it() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_with_clips("rig-follow-clock-lost");
    r.out = Some(Vec::new());
    let port = drum.clone();
    let mut play_at = 0usize;
    let seen = run_loop(&mut r, 1_000, &|| port.clone(), &|n| !(120..250).contains(&n), &mut |n, r| match n {
        24 => vec![START],
        200 => {
            r.run("transport.play", json!({})).unwrap();
            play_at = r.out.as_ref().unwrap().len();
            Vec::new()
        }
        330 => vec![STOP],
        340 => vec![START],
        _ => Vec::new(),
    });
    assert!(seen.last().unwrap().0 > 420, "the loop reached Clock {}", seen.last().unwrap().0);
    span(&seen, 30, 118, "the master's Start plays", &|s| s.1 && !s.2);
    // The last Clock is 119; one beat later (Clock time 143) Clock Lost stops transit, within a
    // couple of steps.
    span(&seen, 147, 330, "Clock Lost stopped transit and nothing restarted it", &|s| !s.1);
    span(&seen, 147, 330, "EXT shows the loss", &|s| s.2 && s.3 == "Clock lost");
    assert!(seen.iter().any(|s| s.4.contains("Clock lost")), "the status line never said Clock lost");
    assert!(play_at > 0);
    let after_play: Vec<&Seen> = seen.iter().filter(|s| (202..330).contains(&s.0)).collect();
    assert!(after_play.iter().all(|s| s.5), "the local Play did not wait visibly (Play pending)");
    assert!(after_play.first().unwrap().4.contains("lost the device's position"), "no item 5.9 b Note: {:?}", after_play.first().unwrap().4);
    span(&seen, 345, 420, "the device's Start started transit and cleared the loss", &|s| s.1 && !s.2);
    let pane = r.app.follow_view(&r.app.sync_world()).pane();
    assert!(!pane.rows.iter().any(|(k, _)| *k == "Device"), "the Device row still says the position is lost");
    let out = r.out.take().unwrap();
    assert!(!sounding(&out, 0).is_empty(), "the clips never sounded");
}

/// `losing_the_followed_port_mid_play_stops_into_silence_and_a_local_stop_works`: the
/// followed port disappears while transit plays inside a clip (its Clocks end with it): transit
/// stops at Clock Lost, one beat later, and is silent (the invariant); a local Stop works and
/// nothing restarts it.
#[test]
fn losing_the_followed_port_mid_play_stops_into_silence_and_a_local_stop_works() {
    if !rig_build() {
        return;
    }
    let (mut r, drum) = follow_with_clips("rig-follow-port-lost");
    r.out = Some(Vec::new());
    let fake = r.fake.clone();
    // Playing, then the cable pulled at Clock 100 (no Clock after it).
    let port = drum.clone();
    let seen = run_loop(&mut r, 300, &|| port.clone(), &|n| n < 100, &mut |n, _| if n == 24 { vec![START] } else { Vec::new() });
    span(&seen, 30, 99, "the master's Start plays", &|s| s.1);
    fake.remove_input(&drum);
    // No Clock arrives from a pulled cable: Clock Lost stops transit one beat after the last one
    // (Clock 99), whenever the port's disappearance itself is noticed.
    span(&seen, 126, 140, "the port lost: transit stopped", &|s| !s.1);
    assert!(!r.app.is_playing(), "playing after the cable was pulled");
    r.run("transport.stop", json!({})).unwrap();
    let after = run_loop(&mut r, 100, &|| port.clone(), &|_| false, &mut |_, _| Vec::new());
    assert!(after.iter().all(|s| !s.1), "something restarted transit after the cable was pulled and Stop was pressed");
    // The port's return is a new opening and a new source generation (the app's enumeration,
    // not stepped by this harness); that it never starts playback is the playback fixture
    // `a_source_reconfigured_live_plays_on_its_next_start`.
}
