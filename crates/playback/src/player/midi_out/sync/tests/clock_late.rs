//! A late initial start with Clock on, and a held tick at a jump (ADR 0043 section 5, wire
//! ordering): a late start is sent in order and reported late, with the same transport bytes as with
//! Clock off; its run's first tick goes at least 5 ms after the Start or Continue, and its ticks go
//! from q=0 in order, none skipped, none closer than half a period to the one before by send time,
//! until they are back on their deadlines; a tick held after a stall
//! never goes between a jump's Stop and its Continue. Every record, time and outcome is injected (the
//! fixture of `tests.rs`: 48 kHz, 120 BPM, one clock period is 1000 samples).
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_review::{receive, run_stamped};
use super::*;

/// One clock period at 120 BPM, in nanoseconds (unrounded).
const P120: f64 = 1e9 / 48.0;

/// A pattern-style receiver: Start resets its count to zero, so the next Clock is its pattern's
/// q=0; Continue resumes counting; Stop stops it; Song Position is ignored. Returns every counted
/// Clock: (count, deadline).
pub(super) fn receive_pattern(wires: &[Wire]) -> Vec<(i64, u64)> {
    let (mut running, mut count) = (false, 0i64);
    let mut out = Vec::new();
    for w in wires {
        match w.message {
            Message::Start => {
                running = true;
                count = 0;
            }
            Message::Continue => running = true,
            Message::Stop => running = false,
            Message::SongPosition(_) => {}
            Message::Clock => {
                if running {
                    out.push((count, w.deadline_ns));
                    count += 1;
                }
            }
        }
    }
    out
}

/// An initial play from `position` (song zero, or sixteenth 4) presented at frame 48000, observed
/// `observed_after` ns after that frame's presentation, with output delay `delay_ms`, on a port with
/// Song Position `song`; the same with Clock off for the transport bytes.
fn late_start(song: bool, position: i64, delay_ms: f64, observed_after: i64) {
    let config = PortConfig { output_delay_ms: delay_ms, song_position: song, ..clocked() };
    let what = format!("song {song}, position {position}, delay {delay_ms} ms, observed {observed_after} ns after its frame");
    let now = host(48_000).saturating_add_signed(observed_after);
    let until = host(48_000) + 600_000_000;
    let mut on = Rig::new(config);
    on.feed(record(0, AppliedKind::Start, position, true, 48_000), now);
    let stamped = run_stamped(&mut on.sender, now, until);
    let mut off = Rig::new(PortConfig { clock: false, ..config });
    off.feed(record(0, AppliedKind::Start, position, true, 48_000), now);
    let plain = run_stamped(&mut off.sender, now, until);

    // The same transport bytes, deadlines and late flags as with Clock off.
    let transport = |s: &[(u64, Wire)]| -> Vec<(Message, u64, bool)> {
        s.iter().filter(|(_, w)| w.message != Message::Clock).map(|(_, w)| (w.message, w.deadline_ns, w.late)).collect()
    };
    assert_eq!(transport(&stamped), transport(&plain), "{what}");
    assert!(!transport(&plain).is_empty(), "{what}");

    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    let first_clock = wires.iter().position(|w| w.message == Message::Clock).unwrap();
    let first_start = wires.iter().position(|w| matches!(w.message, Message::Start | Message::Continue)).unwrap();
    assert!(first_start < first_clock, "{what}: no Clock before the start: {:?}", sent(&wires));

    // The receiver's first counted Clock is the start's own crossing; none is skipped.
    let counted = if song { receive(&wires) } else { receive_pattern(&wires) };
    let q0 = if song { position / 1_000 } else { 0 };
    assert!(counted.len() >= 20, "{what}: {counted:?}");
    let delay = (delay_ms * 1e6) as i64;
    for (n, &(q, deadline)) in counted.iter().enumerate() {
        assert_eq!(q, q0 + n as i64, "{what}: counted in order from q=0");
        assert_eq!(deadline, at(48_000 + 1_000 * n as u64).saturating_add_signed(delay), "{what}: count {q} is its own crossing");
    }

    // By send time: never closer than half a period; back on the deadlines within a few ticks.
    let ticks: Vec<(u64, u64)> = stamped.iter().filter(|(_, w)| w.message == Message::Clock).map(|(t, w)| (*t, w.deadline_ns)).collect();
    for pair in ticks.windows(2) {
        assert!((pair[1].0 - pair[0].0) as f64 >= P120 / 2.0, "{what}: sent at {} then {}", pair[0].0, pair[1].0);
    }
    // The first Clock goes at least the record's 5 ms minimum preparation lead after the start
    // message's actual send (review round 3, must-fix 1), and the catch-up compresses at most six
    // ticks (review round 3, ruling 2).
    let start_sent = stamped.iter().find(|(_, w)| matches!(w.message, Message::Start | Message::Continue)).unwrap().0;
    assert!(ticks[0].0 >= start_sent + 5_000_000, "{what}: the start message sent at {start_sent}, the first Clock at {}", ticks[0].0);
    let compressed = ticks.windows(2).filter(|pair| ((pair[1].0 - pair[0].0) as f64) < P120 - 1.0).count();
    assert!(compressed <= 6, "{what}: {compressed} compressed ticks");
    let caught = ticks.iter().position(|&(sent, deadline)| sent <= deadline).unwrap();
    assert!(caught <= 5, "{what}: caught up at tick {caught}");
    assert!(ticks[caught..].iter().all(|&(sent, deadline)| sent <= deadline), "{what}: stays on its deadlines");
    let late = ticks.iter().filter(|&&(sent, deadline)| sent > deadline).count() as u64;
    assert_eq!(on.sender.counts(0).ticks_late, late, "{what}: the late ticks are reported late");
    assert_eq!(on.sender.counts(0).faults, 0, "{what}");
    assert_eq!(on.sender.status(0, until), Status::Running, "{what}");
}

/// Review round 2, must-fix 3: Delay -20 ms and -50 ms with 10 ms of output latency (the start's own
/// crossing already past when its record is observed: 10 ms, then 40 ms, about two periods), Delay
/// -30 ms with 5 ms of latency (review round 3: 25 ms late), and a worker 5 ms late with no delay, on
/// a pattern-style and a song-style receiver, from song zero; and a nonzero initial play (sixteenth
/// 4) on a song-style receiver. Each first Clock goes at least 5 ms after its Start or Continue.
#[test]
fn a_late_initial_start_sends_the_same_transport_bytes_and_catches_its_clock_up_from_q0() {
    for song in [false, true] {
        late_start(song, 0, -20.0, -10_000_000);
        late_start(song, 0, -50.0, -10_000_000);
        late_start(song, 0, -30.0, -5_000_000);
        late_start(song, 0, 0.0, 5_000_000);
    }
    late_start(true, 24_000, -50.0, -10_000_000);
}

/// Review round 2, item 5: a worker stall of 15 ms (more than half a period) sends crossing 9 late
/// and holds crossing 10 until half a period after it; a playing locate whose Stop is due before that
/// hold ends: the held tick of the old run goes first, then the Stop, and no Clock goes between the
/// Stop and the Continue.
#[test]
fn a_held_tick_never_goes_between_a_jumps_stop_and_its_continue() {
    let mut rig = Rig::new(clocked());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    let mut stamped = run_stamped(&mut rig.sender, H0, at(56_000));
    let stall = at(57_000) + 15_000_000;
    rig.sender.dispatch(stall, &mut |w| {
        stamped.push((stall, *w));
        Outcome::Sent
    });
    // The locate presents sixteenth 20 at frame 58200: its Stop is due at host(58200), 4.2 ms after
    // crossing 10's deadline and before crossing 10's hold ends (stall + 10.4 ms).
    rig.feed(record(1, AppliedKind::Locate, 120_000, true, 58_200), stall + 1);
    stamped.extend(run_stamped(&mut rig.sender, stall + 1, host(58_200) + 300_000_000));
    let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
    let stop = wires.iter().position(|w| w.message == Message::Stop).unwrap();
    let cont = wires.iter().position(|w| w.message == Message::Continue).unwrap();
    assert!(wires[stop..cont].iter().all(|w| w.message != Message::Clock), "{:?}", sent(&wires));
    assert!(
        wires[..stop].iter().any(|w| w.message == Message::Clock && w.deadline_ns == at(58_000)),
        "the held tick goes before the Stop: {:?}",
        sent(&wires)
    );
    assert_eq!(rig.sender.counts(0).faults, 0);
}
