#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Clock follow (#733 slice 1, checkpoint 1b): under
//! Transport and Clock the audio callback is the one authority over the followed master's Start and
//! Stop. ESCAPED DEFECT (rig run 3, 2026-12-16; class: two authorities over one transport): the
//! host path also admitted the source's Start and Stop, and its Stop, delivered a UI frame or more
//! late, stopped a later start the callback had made from the received unit. Each Player has its
//! own follow slot, so these tests run beside every other test of the crate.
use super::app_follow_tests::{CONTINUE, START, STOP, offered};
use super::app_sync_tests::{Rig, port_json_of};
use crate::host::lifecycle::SourceMessage;
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;

#[test]
fn under_transport_and_clock_the_host_path_admits_none_of_the_sources_transport() {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "rig-follow-authority");
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    for (k, bytes) in [[START], [STOP], [START], [STOP]].iter().enumerate() {
        let event = offered(&r, 1 + k as u64, bytes);
        let generation = r.app.midi_sync.follow.generation;
        let message = if bytes[0] == START { SourceMessage::Start } else { SourceMessage::Stop };
        assert_eq!(r.app.admit_source_message(&event, message, generation), None, "message {k}: the host path admitted it");
        r.steps(2);
        assert!(!r.app.is_playing(), "message {k}: the host path moved the transport (no Clock was sent, so the callback cannot have)");
    }
}

/// ESCAPED DEFECT (rig run 5, 2026-12-16; class: the end-to-end tests drove the Player and the
/// callback without the app's per-frame host loop): a followed Start played for six blocks and was
/// then stopped while the master still ran. Here the real host frame loop runs beside the real
/// callback (device-free Player, fake port, real ingress worker) for hundreds of frames after a
/// followed Start: playback goes on, the host shows playing, and transit's own Stop still stops.
#[test]
fn a_followed_start_keeps_playing_through_the_host_frame_loop_and_a_local_stop_stops() {
    const CLOCK: u8 = 0xf8;
    let period = 60e9 / (24.0 * 120.0);
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "rig-follow-frame-loop");
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    // The device's Clocks on the callback's own timeline: stamps at the presentation of the frames
    // rendered so far, a Start after half a second of Clocks.
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut started = None;
    let mut playing_steps = 0;
    for step in 0..900 {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            if clocks == 24 && started.is_none() {
                assert!(r.fake.input_port(&drum).unwrap().deliver_at(0, next as u64 - 1_000_000, &[START]));
                started = Some(step);
            }
            assert!(r.fake.input_port(&drum).unwrap().deliver_at(0, next as u64, &[CLOCK]));
            clocks += 1;
            next += period;
        }
        r.settle_ingress();
        r.step();
        if r.app.is_playing() {
            playing_steps += 1;
        } else if playing_steps > 0 {
            panic!("followed playback stopped at step {step} after {playing_steps} playing steps (status: {})", r.app.status);
        }
    }
    assert!(playing_steps > 600, "followed playback never ran steadily: {playing_steps} playing steps");
    assert!(r.app.lifecycle.phase == crate::host::lifecycle::TransportPhase::Playing, "the host does not show playing: {:?}", r.app.lifecycle.phase);
    // Transit's own Stop still stops.
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped by the local Stop", |r| !r.app.is_playing());
}

/// One scripted message: on which input, how many ns after the Clock it precedes (negative:
/// before it), and the byte.
pub(super) type Scripted = (PortKey, i64, u8);

/// The rig's topology (run 6): the followed master `Drum`, and the followers `Keys` and `Brute`,
/// which receive the master's transport over DIN and are also connected over USB, so their echoes
/// arrive on their own inputs. Transport buttons at their default (on) for every input. With
/// `follow` false no sync source is chosen (the buttons path as without following).
pub(super) fn rig_with_followers(name: &str, follow: bool) -> (Rig, PortKey, PortKey, PortKey) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let keys = fake.add_input("Keys");
    let brute = fake.add_input("Brute");
    let mut r = Rig::new(fake, name);
    r.until("the inputs are enumerated", |r| r.app.sync_world().inputs.len() >= 3);
    if follow {
        r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
        r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
        r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    }
    r.until("every input is open", |r| r.app.player.as_ref().unwrap().midi_status().is_ok_and(|s| s.open_inputs == 3));
    r.until_session_plays();
    (r, drum, keys, brute)
}

/// The host frame loop beside the callback for `steps` steps, the master's Clock at `bpm` on
/// `drum` from the first step (none when `bpm` is 0); `script(n, rig)` gives the messages due
/// around Clock number `n` (0-based; with no Clock, `n` counts steps) and may act on the rig. The
/// trace: (Clocks sent, transit playing) after every step.
pub(super) fn frame_loop(
    r: &mut Rig,
    drum: &PortKey,
    steps: usize,
    bpm: f64,
    script: &mut dyn FnMut(u64, &mut Rig) -> Vec<Scripted>,
) -> Vec<(u64, bool)> {
    const CLOCK: u8 = 0xf8;
    let period = if bpm > 0.0 { 60e9 / (24.0 * bpm) } else { f64::INFINITY };
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut trace = Vec::with_capacity(steps);
    let deliver = |r: &Rig, (port, offset, byte): &Scripted, at: f64| {
        assert!(r.fake.input_port(port).unwrap().deliver_at(0, (at as i64 + offset).max(0) as u64, &[*byte]), "{port:?} is not open");
    };
    for step in 0..steps {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        if period.is_infinite() {
            for m in script(step as u64, r) {
                deliver(r, &m, now);
            }
        }
        while next <= now {
            let mut due = script(clocks, r);
            due.sort_by_key(|(_, offset, _)| *offset);
            for m in due.iter().filter(|m| m.1 < 0) {
                deliver(r, m, next);
            }
            assert!(r.fake.input_port(drum).unwrap().deliver_at(0, next as u64, &[CLOCK]));
            for m in due.iter().filter(|m| m.1 >= 0) {
                deliver(r, m, next);
            }
            clocks += 1;
            next += period;
        }
        // Everything delivered for this block reaches the callback in this block, whatever the
        // worker thread's schedule: the trace depends on the Clocks and the script only.
        r.settle_ingress();
        r.step();
        trace.push((if period.is_infinite() { step as u64 } else { clocks }, r.app.is_playing()));
    }
    trace
}

/// The steps of `trace` whose Clock count is in `from..to`, all playing (or all stopped).
fn all(trace: &[(u64, bool)], from: u64, to: u64, playing: bool) -> Result<(), String> {
    let window: Vec<_> = trace.iter().filter(|(n, _)| (from..to).contains(n)).collect();
    if window.is_empty() {
        return Err(format!("no step in {from}..{to}"));
    }
    match window.iter().find(|(_, p)| *p != playing) {
        // The transitions, so a failure says whether transit played and then stopped.
        Some((n, _)) => {
            Err(format!("Clock {n}: playing {} in {from}..{to}, expected {playing}; transitions (Clock, playing): {:?}", !playing, edges(trace)))
        }
        None => Ok(()),
    }
}

/// The trace's transitions: (Clocks sent when transit's playing changed, playing). With the
/// ingress handshake each falls on the block that received the master's message: a Start or
/// Continue just before Clock `n` (0-based) shows as `(n + 1, true)`, a Stop as `(n + 1, false)`.
fn edges(trace: &[(u64, bool)]) -> Vec<(u64, bool)> {
    trace.windows(2).filter(|w| w[0].1 != w[1].1).map(|w| (w[1].0, w[1].1)).collect()
}

/// ESCAPED DEFECT (rig run 6, 2026-12-16; class: the frame-loop test had one MIDI input and no
/// other transport traffic): at the master's Start the followers connected over USB echo it on
/// their own inputs (3 ms and 230 ms later here). While a source is followed under Transport and
/// Clock the master owns transport: no input's transport message reaches the host lifecycle, so
/// transit plays through.
#[test]
fn a_followers_echoed_start_never_stops_a_followed_start() {
    let (mut r, drum, keys, brute) = rig_with_followers("rig-follow-echo-start", true);
    // At 120 BPM a Clock is 20.83 ms: the Start just before Clock 24, the first echo 3 ms after
    // it, the second 230 ms after it (11 Clocks and 1 ms).
    let trace = frame_loop(&mut r, &drum, 900, 120.0, &mut |n, _| match n {
        24 => vec![(drum.clone(), -1_000_000, START), (keys.clone(), 2_000_000, START)],
        35 => vec![(brute.clone(), 0, START)],
        _ => Vec::new(),
    });
    all(&trace, 30, u64::MAX, true).unwrap();
    assert_eq!(r.app.lifecycle.phase, crate::host::lifecycle::TransportPhase::Playing, "the host does not show playing");
}

/// The followers echo the master's Stop and Continue too, interleaved with the master's own:
/// transit stops at the master's Stop only, stays stopped through the echoes, and resumes at the
/// master's Continue only.
#[test]
fn echoed_stop_and_continue_follow_only_the_masters_own() {
    let (mut r, drum, keys, brute) = rig_with_followers("rig-follow-echo-stop-continue", true);
    let trace = frame_loop(&mut r, &drum, 900, 120.0, &mut |n, _| match n {
        24 => vec![(drum.clone(), -1_000_000, START), (keys.clone(), 2_000_000, START)],
        35 => vec![(brute.clone(), 0, START)],
        // An echoed Stop while the master runs: nothing.
        80 => vec![(keys.clone(), 5_000_000, STOP)],
        // The master's Stop, echoed 3 ms and 230 ms later.
        120 => vec![(drum.clone(), -1_000_000, STOP), (keys.clone(), 2_000_000, STOP)],
        131 => vec![(brute.clone(), 0, STOP)],
        // An echoed Continue while the master is stopped: nothing.
        150 => vec![(keys.clone(), 0, CONTINUE)],
        // The master's Continue, echoed.
        200 => vec![(drum.clone(), -1_000_000, CONTINUE), (keys.clone(), 2_000_000, CONTINUE)],
        211 => vec![(brute.clone(), 0, CONTINUE)],
        _ => Vec::new(),
    });
    all(&trace, 30, 121, true).unwrap();
    all(&trace, 124, 201, false).unwrap();
    all(&trace, 212, u64::MAX, true).unwrap();
    // Exactly at the master's own Start (before Clock 24), Stop (120) and Continue (200), in the
    // block that received each (the frame loop waits for the ingress worker; gq8 2026-12-17 saw
    // the Stop at 125 and the Continue at 205 without that wait).
    assert_eq!(edges(&trace), [(25, true), (121, false), (201, true)], "transit's transport did not move at the master's own messages");
}

/// An unrelated input's Stop while transit follows and plays changes nothing; transit's own Stop
/// still stops.
#[test]
fn an_unrelated_inputs_stop_never_stops_following_and_a_local_stop_does() {
    let (mut r, drum, keys, _) = rig_with_followers("rig-follow-unrelated-stop", true);
    let trace = frame_loop(&mut r, &drum, 600, 120.0, &mut |n, _| match n {
        24 => vec![(drum.clone(), -1_000_000, START)],
        100 => vec![(keys.clone(), 0, STOP)],
        150 => vec![(keys.clone(), 0, 0xfa), (keys.clone(), 1_000_000, STOP)],
        _ => Vec::new(),
    });
    all(&trace, 30, u64::MAX, true).unwrap();
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped by the local Stop", |r| !r.app.is_playing());
    let trace = frame_loop(&mut r, &drum, 100, 120.0, &mut |_, _| Vec::new());
    assert!(trace.iter().all(|(_, p)| !p), "followed playback started again by itself after the local Stop");
}

/// ESCAPED DEFECT (rig run 6, 2026-12-16): the host's Stop came from the MIDI transport loss row
/// (V5: the button lane overflowed, "MIDI transport lost"), which submits a Stop in every phase.
/// While the master owns transport the button lane drives nothing, so its loss stops nothing:
/// the offers are cancelled and followed playback goes on.
#[test]
fn a_midi_transport_loss_never_stops_followed_playback() {
    let (mut r, drum, _, _) = rig_with_followers("rig-follow-transport-loss", true);
    let trace = frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
        if n == 100 {
            // More offers than the lane holds in one frame: the loss path.
            let raw = transit_midi_io::TransportEnvelope { bytes: [0xfa, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], len: 1, host_arrival_ns: 0, seq: 0 };
            let event = transit_playback::ButtonEvent { device: "Keys".into(), generation: 999, raw };
            r.app.test_midi_buttons.extend(std::iter::repeat_n(event, transit_playback::TRANSPORT_CAPACITY + 1));
        }
        if n == 24 { vec![(drum.clone(), -1_000_000, START)] } else { Vec::new() }
    });
    all(&trace, 30, u64::MAX, true).unwrap();
}

/// With following off a second input's Start and Stop act as transport buttons, as before.
#[test]
fn without_following_another_inputs_start_and_stop_are_buttons() {
    let (mut r, drum, keys, _) = rig_with_followers("rig-follow-off-buttons", false);
    // The session is empty, so a Play ends at once: what is pinned is that the Start was taken
    // as the Play button.
    frame_loop(&mut r, &drum, 40, 0.0, &mut |step, _| if step == 20 { vec![(keys.clone(), 0, START)] } else { Vec::new() });
    assert!(r.app.status.to_string().contains("Transport from Keys: Play"), "the Start was not a button: {}", r.app.status);
}

/// The playhead and the play indicator follow the callback (the maintainer at the rig, 2026-12-16:
/// "the playahead never moved"): at a followed 180 BPM against the session's 120 the published
/// playhead advances at 1.5 times the session rate and the transport bar's Play is lit; after the
/// master's Stop the playhead stays where transit stopped and Play is unlit; the Continue resumes
/// from there; a Start plays from the top. Across the master's Start, Stop, Continue and Start the
/// host submits no Play and no Stop to the Player (the callback is the transport's authority); a
/// local Stop still stops and unlights Play.
#[test]
fn the_playhead_and_play_follow_the_master_without_the_host_commanding_the_callback() {
    let (mut r, drum, _, _) = rig_with_followers("rig-follow-playhead", true);
    assert_eq!(r.app.engine.session().tempo.tempo_at_tick(0), 120.0, "the session's tempo");
    let _ = crate::host::submissions::take();
    // (Clock, output frame, published playhead, Play lit) at every Clock.
    let mut seen: Vec<(u64, u64, i64, bool)> = Vec::new();
    frame_loop(&mut r, &drum, 1500, 180.0, &mut |n, r| {
        seen.push((n, r.frames(), r.app.engine.transport.position, r.app.is_playing()));
        match n {
            24 | 480 => vec![(drum.clone(), -1_000_000, START)],
            240 => vec![(drum.clone(), -1_000_000, STOP)],
            300 => vec![(drum.clone(), -1_000_000, CONTINUE)],
            420 => vec![(drum.clone(), -1_000_000, STOP)],
            _ => Vec::new(),
        }
    });
    let at = |n: u64| *seen.iter().find(|s| s.0 == n).unwrap_or_else(|| panic!("no Clock {n}: {} seen", seen.len()));
    let rate = |a: u64, b: u64| {
        let (a, b) = (at(a), at(b));
        (b.2 - a.2) as f64 / (b.1 - a.1) as f64
    };
    let lit = |from: u64, to: u64, want: bool| {
        let off: Vec<_> = seen.iter().filter(|s| (from..to).contains(&s.0) && s.3 != want).map(|s| s.0).collect();
        assert!(off.is_empty(), "Play lit {} at Clocks {off:?} (expected {want} in {from}..{to})", !want);
    };
    let playing = rate(60, 230);
    eprintln!("followed 180 against 120: playhead {playing:.4} x the session rate");
    assert!((playing - 1.5).abs() < 0.02, "the playhead moves at {playing} times the session rate, not 1.5");
    lit(40, 240, true);
    let stopped = at(250).2;
    eprintln!("stopped at {stopped}; last playing position {}", at(240).2);
    lit(250, 300, false);
    assert!(seen.iter().filter(|s| (250..300).contains(&s.0)).all(|s| s.2 == stopped), "the playhead moved while stopped");
    let resumed = seen.iter().find(|s| s.0 > 300 && s.3).expect("the Continue resumed");
    // The script runs before Clock n is sent, so the Continue's block shows from Clock 301 on.
    assert_eq!(resumed.0, 301, "the Continue (before Clock 300) lit Play at Clock {}", resumed.0);
    assert!((resumed.2 - stopped).abs() < 24_000, "resumed at {}, stopped at {stopped}: from there (within a beat)", resumed.2);
    lit(315, 420, true);
    let again = rate(330, 410);
    assert!((again - 1.5).abs() < 0.02, "after the Continue the playhead moves at {again} times");
    lit(430, 480, false);
    let top = seen.iter().find(|s| s.0 > 480 && s.3).expect("the Start played");
    assert!((0..24_000).contains(&top.2), "a Start plays from the top: playhead {} at Clock {}", top.2, top.0);
    lit(495, u64::MAX, true);
    assert_eq!(crate::host::submissions::take(), (0, 0), "the host submitted (Play, Stop) to the Player while the master owned transport");
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped by the local Stop", |r| !r.app.is_playing());
    assert_eq!(crate::host::submissions::take().1, 1, "the local Stop is the host's one Stop");
}

/// Rig run 7 (2026-12-16): the followers' exact bursts. At the master's Start, in the same pass,
/// the KeyStep Pro sends FA and MMC Play, the DrumBrute Impact sends FC FIRST, then FA, MMC Stop and
/// MMC Play (six messages from two other inputs); at a follower's Stop key the KeyStep sends FC and
/// MMC Stop, the DrumBrute FC and MMC Pause, then the KeyStep repeats MMC Stop. Transit starts on the
/// master's Start and plays through all of it; the host submits nothing to the Player.
#[test]
fn the_followers_rig_bursts_at_start_and_at_their_stop_keys_change_nothing() {
    const MMC_STOP: &[u8] = &[0xf0, 0x7f, 0x7f, 0x06, 0x01, 0xf7];
    const MMC_PLAY: &[u8] = &[0xf0, 0x7f, 0x7f, 0x06, 0x02, 0xf7];
    const MMC_PAUSE: &[u8] = &[0xf0, 0x7f, 0x7f, 0x06, 0x09, 0xf7];
    let (mut r, drum, keys, brute) = rig_with_followers("rig-follow-run7-bursts", true);
    let _ = crate::host::submissions::take();
    let burst = |r: &Rig, messages: &[(&PortKey, &[u8])]| {
        let at = super::app_sync_tests::host(r.frames());
        for (k, (port, bytes)) in messages.iter().enumerate() {
            assert!(r.fake.input_port(port).unwrap().deliver_at(0, at + k as u64 * 100_000, bytes), "{port:?} is not open");
        }
    };
    let trace = frame_loop(&mut r, &drum, 900, 120.0, &mut |n, r| match n {
        24 => {
            burst(r, &[(&keys, &[START]), (&keys, MMC_PLAY), (&brute, &[STOP]), (&brute, &[START]), (&brute, MMC_STOP), (&brute, MMC_PLAY)]);
            vec![(drum.clone(), -1_000_000, START)]
        }
        150 => {
            burst(r, &[(&keys, &[STOP]), (&keys, MMC_STOP), (&brute, &[STOP]), (&brute, MMC_PAUSE)]);
            Vec::new()
        }
        165 | 175 => {
            burst(r, &[(&keys, MMC_STOP)]);
            Vec::new()
        }
        _ => Vec::new(),
    });
    all(&trace, 30, u64::MAX, true).unwrap();
    assert_eq!(edges(&trace), [(25, true)], "transit did not start at the master's Start (before Clock 24) and play on");
    assert_eq!(r.app.lifecycle.phase, crate::host::lifecycle::TransportPhase::Playing, "the host does not show playing");
    assert_eq!(crate::host::submissions::take(), (0, 0), "the host submitted (Play, Stop) to the Player");
}

/// The followed clock belongs to the Player that follows it. Two Players in one process (a test
/// binary's threads, or an app with a second engine): one follows the master's Start and Clocks;
/// the other, following nothing, keeps its own transport and position untouched, and its own Play
/// still plays. ESCAPED DEFECT (round 5, 2026-12-17; class: process-wide state for one Player's
/// followed clock): the callback's follow slot was one per process, so a following Player's
/// running anchor reached every other Player's callback, which then started with the master.
#[test]
fn a_followed_master_moves_only_the_following_players_transport() {
    const CLOCK: u8 = 0xf8;
    let period = 60e9 / (24.0 * 120.0);
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "rig-follow-two-players");
    let other_engine = transit_engine::Engine::default();
    let other = transit_playback::Player::prepare_device_free(other_engine.session_arc()).unwrap();
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    let at = other.position();
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut followed = 0;
    for step in 0..400 {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            if clocks == 24 {
                assert!(r.fake.input_port(&drum).unwrap().deliver_at(0, next as u64 - 1_000_000, &[START]));
            }
            assert!(r.fake.input_port(&drum).unwrap().deliver_at(0, next as u64, &[CLOCK]));
            clocks += 1;
            next += period;
        }
        r.settle_ingress();
        r.step();
        other.step_device_free();
        followed += usize::from(r.app.is_playing());
        assert!(!other.is_playing(), "step {step} (Clock {clocks}): the other Player plays with the master it does not follow");
        assert_eq!(other.position(), at, "step {step} (Clock {clocks}): the other Player's position moved");
    }
    assert!(followed > 300, "the following Player did not play with its master: {followed} playing steps");
    // The other Player's own Play is its own, while the first still follows.
    other.play(at, None, None).unwrap();
    for _ in 0..8 {
        other.step_device_free();
    }
    assert!(other.is_playing() && other.position() > at, "the other Player's own Play did not play (position {:?})", other.position());
}

/// Automation WRITING while following (clock follow slice 3, owed from slice 2): proven, not
/// refused. The write pass writes at the published playhead, which while following is the saved
/// map's sample of transit's musical position (Round 4), so a Write pass with the master at 180
/// against the saved 120 lays its points at the musical place the master reached, not at the
/// elapsed time: after the master's Start, every point lies at the sample of the beat the master's
/// Clocks had counted when it was written (within a write step and the render lead), one and a half
/// times as far as the elapsed samples.
#[test]
fn a_write_pass_while_following_writes_at_the_followed_musical_place() {
    const BPM: f64 = 180.0;
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, "rig-follow-write");
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.app.engine.execute("track.new", &json!({})).unwrap();
    let track = r.app.engine.session().tracks.last().unwrap().id;
    r.app.engine.execute("mix.automation_mode", &json!({"tracks": [track.0], "mode": "write"})).unwrap();
    r.app.ui.thin_after_write = false;
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    // The master's Start before its Clock 24 (beat one is that Clock); 1,200 blocks of following.
    // The fader moves with the master's count: at Clock n it is at -40 + n / 100 dB, so a point's
    // value tells the Clock it was written at.
    let trace = frame_loop(&mut r, &drum, 1_200, BPM, &mut |n, r| {
        r.app.set_value_merged(crate::fine::Target::Fader(track), -40.0 + n as f32 / 100.0, None).unwrap();
        if n == 24 { vec![(drum.clone(), -1_000_000, START)] } else { vec![] }
    });
    assert!(trace.last().unwrap().1, "the followed start did not play");
    let clocks = trace.last().unwrap().0;
    let shown = r.app.engine.transport.position;
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped", |r| !r.app.is_playing());
    r.steps(3);
    let lane = r.app.engine.session().track(track).unwrap().lane(&transit_model::AutoParam::Volume).cloned().expect("nothing was written");
    let (first, last) = (lane.points.first().unwrap().at, lane.points.last().unwrap().at);
    // The master's position at the last step, in saved samples: a Clock is 1,000 samples at 120.
    let musical = (clocks - 24) as i64 * 1_000;
    // The same time at one session sample per frame (where a write by elapsed time would land).
    let elapsed = ((clocks - 24) as f64 * 60.0 / (24.0 * BPM) * 48_000.0) as i64;
    eprintln!("written {first} to {last}; the master at {musical} (elapsed {elapsed}); the playhead showed {shown}; {} points", lane.points.len());
    assert!(lane.points.len() > 20, "the pass wrote {} points", lane.points.len());
    assert!(first < 4_800, "the pass did not start at the followed start (bar 1): {first}");
    // Within 0.1 s of saved time (the write step, the render lead and a frame) of the master.
    assert!((last - musical).abs() < 4_800 && (shown - musical).abs() < 4_800, "written to {last}, the master at {musical}");
    assert!(last as f64 > 1.3 * elapsed as f64, "written by elapsed time ({last} against {elapsed}), not by the musical place");
    // Every point after the first beat: at the master's position of the Clock its value names.
    for p in lane.points.iter().filter(|p| p.at > 24_000) {
        let n = ((p.value + 40.0) * 100.0).round() as i64;
        let at = (n - 24) * 1_000;
        assert!((p.at - at).abs() < 4_800, "a point written at Clock {n} lies at {}, the master was at {at}", p.at);
    }
}

/// Clock follow slice 4 (ADR 0043 items 5.1, 5.8, 5.9 and 10.3; rig builds), through the real host
/// frame loop beside the real callback, the master at 180 against a 120 session (a Clock is 1,000
/// saved samples): transit's own Stop stops it while the master runs on and it stays stopped; a
/// local Play then JOINS: it plays at once at the master's position (where it would be had it
/// started with the master's Start), not at the cursor. With the master stopped a local Play
/// WAITS: nothing plays, Play shows its pending look, the status line says "Waiting for external
/// start" with the Note for a master sending clock that transit has not seen start; the master's
/// Start starts transit from the top. A second press of Play/Stop cancels the wait. Across all of
/// it the host submits no Play to the Player (the local Stop is its one Stop).
#[test]
fn a_local_play_joins_a_running_master_and_waits_visibly_for_a_stopped_one() {
    let (mut r, drum, _, _) = rig_with_followers("rig-follow-join", true);
    let _ = crate::host::submissions::take();
    // (Clock, playing, playhead, Play pending, state text, status line) before each Clock.
    let mut seen: Vec<(u64, bool, i64, bool, Option<&'static str>, String)> = Vec::new();
    let trace = frame_loop(&mut r, &drum, 2_600, 180.0, &mut |n, r| {
        seen.push((n, r.app.is_playing(), r.app.engine.transport.position, r.app.play_pending(), r.app.status.state(), r.app.status.to_string()));
        let local = |r: &mut Rig, id: &str| {
            r.run(id, json!({})).unwrap();
            Vec::new()
        };
        match n {
            24 | 400 => vec![(drum.clone(), -1_000_000, START)],
            300 | 500 => vec![(drum.clone(), -1_000_000, STOP)],
            100 => local(r, "transport.stop"),
            150 | 340 => local(r, "transport.play"),
            540 | 560 => local(r, "transport.toggle"),
            _ => Vec::new(),
        }
    });
    assert!(trace.last().unwrap().0 > 620, "the loop reached Clock {}", trace.last().unwrap().0);
    let at = |n: u64| seen.iter().find(|s| s.0 == n).unwrap_or_else(|| panic!("no Clock {n}")).clone();
    let span = |from: u64, to: u64, what: &str, ok: &dyn Fn(&(u64, bool, i64, bool, Option<&'static str>, String)) -> bool| {
        let bad: Vec<_> = seen.iter().filter(|s| (from..to).contains(&s.0) && !ok(s)).map(|s| (s.0, s.1, s.3, s.4)).collect();
        assert!(
            bad.is_empty(),
            "{what} in Clocks {from}..{to}: (Clock, playing, pending, state) {:?}; transitions {:?}",
            &bad[..bad.len().min(6)],
            edges(&trace)
        );
    };
    span(30, 100, "the master's Start plays", &|s| s.1);
    span(105, 150, "transit's own Stop stops it while the master runs on", &|s| !s.1);
    span(155, 300, "a local Play joins the running master", &|s| s.1);
    // The master's position at Clock n is n - 25 ticks from its first Clock (24, after the Start).
    let joined = at(200).2;
    assert!((joined - 175_000).abs() < 3_000, "joined at {joined}, the master at 175,000 (the stopped cursor was near {})", at(100).2);
    span(305, 340, "the master's Stop stops", &|s| !s.1);
    let wait = |s: &(u64, bool, i64, bool, Option<&'static str>, String)| !s.1 && s.3 && s.4 == Some("Waiting for external start");
    span(345, 400, "a Play with the master stopped waits, visibly", &wait);
    assert!(at(342).5.contains("has not seen it start"), "no Note for a master sending clock: {:?}", at(342).5);
    span(405, 500, "the master's Start starts transit", &|s| s.1);
    assert!(at(410).2 < 12_000, "the master's Start did not start from the top: {}", at(410).2);
    span(505, 540, "stopped", &|s| !s.1);
    span(545, 560, "the first press waits", &wait);
    span(565, 600, "the second press cancels the wait", &|s| !s.1 && !s.3 && s.4 != Some("Waiting for external start"));
    assert_eq!(crate::host::submissions::take(), (0, 1), "the host submitted (Play, Stop) to the Player: only the local Stop is the host's");
}

/// ADR 0043 item 5.7: Half speed and Scrub are refused while following, in every
/// phase, with item 5.1's text, where refusals are shown (the command's error and the status line);
/// nothing is submitted, and the phase, the speed and the positions are unchanged. Playing (the
/// master's Start), stopped, and in the wait for the master's Start.
#[test]
fn half_speed_and_scrub_are_refused_while_following_in_every_phase() {
    const TEXT: &str = "Half speed and scrub are not available while following an external clock.";
    let (mut r, drum, _, _) = rig_with_followers("rig-follow-speed-refused", true);
    let _ = crate::host::submissions::take();
    // (Clock, playing, playhead, Play pending, the speed) after each refusal.
    let mut seen: Vec<(u64, bool, i64, bool, f32)> = Vec::new();
    let refuse = |r: &mut Rig, n: u64, seen: &mut Vec<(u64, bool, i64, bool, f32)>| {
        let before = (r.app.is_playing(), r.app.engine.transport.position, r.app.play_pending());
        assert_eq!(r.run("transport.half_speed", json!({})), Err(TEXT.to_owned()), "Clock {n}: Half speed was not refused with the text");
        assert_eq!(r.app.status.to_string(), TEXT, "Clock {n}: the status line does not show the refusal");
        r.app.engine.transport_requests.push(transit_engine::TransportRequest::Scrub(96_000));
        r.step();
        assert_eq!(r.app.status.to_string(), TEXT, "Clock {n}: Scrub was not refused with the text");
        let speed = r.app.player.as_ref().unwrap().speed();
        let after = (r.app.is_playing(), r.app.engine.transport.position, r.app.play_pending());
        assert_eq!((before.0, before.2), (after.0, after.2), "Clock {n}: the refusal changed the phase");
        if !before.0 {
            assert_eq!(before.1, after.1, "Clock {n}: the refusal moved the stopped position");
        }
        seen.push((n, after.0, after.1, after.2, speed));
    };
    frame_loop(&mut r, &drum, 1_200, 120.0, &mut |n, r| match n {
        24 => vec![(drum.clone(), -1_000_000, START)],
        100 | 220 | 300 => {
            refuse(r, n, &mut seen);
            Vec::new()
        }
        150 => vec![(drum.clone(), -1_000_000, STOP)],
        250 => {
            r.run("transport.play", json!({})).unwrap();
            Vec::new()
        }
        _ => Vec::new(),
    });
    assert_eq!(seen.len(), 3, "the three refusals ran: {seen:?}");
    assert!(seen[0].1 && !seen[1].1 && !seen[2].1, "playing, stopped, waiting: {seen:?}");
    assert!(seen[2].3, "the wait was kept: {seen:?}");
    assert!(seen.iter().all(|s| s.4 == 1.0), "the speed changed: {seen:?}");
    assert_eq!(crate::host::submissions::take(), (0, 0), "the host submitted (Play, Stop) to the Player");
}

/// ADR 0043 item 5.2 (with 10.3; rig builds): the master's Start with no Clock after it waits in
/// the Player and the status line says "Waiting for clock" until its first Clock (then transit
/// plays and the text goes) or a Stop (the text goes, nothing plays).
#[test]
fn a_master_start_with_no_clock_shows_waiting_for_clock_until_its_clock_or_a_stop() {
    const WAITING: Option<&str> = Some("Waiting for clock");
    let (mut r, drum, _, _) = rig_with_followers("rig-follow-waiting-for-clock", true);
    // No Clock: the Start at step 10, the state read every step.
    let mut seen: Vec<(u64, bool, Option<&'static str>)> = Vec::new();
    frame_loop(&mut r, &drum, 60, 0.0, &mut |n, r| {
        seen.push((n, r.app.is_playing(), r.app.status.state()));
        if n == 10 { vec![(drum.clone(), 0, START)] } else { Vec::new() }
    });
    assert!(seen.iter().filter(|s| s.0 < 10).all(|s| s.2 != WAITING), "waiting before the Start: {seen:?}");
    assert!(seen.iter().filter(|s| s.0 > 14).all(|s| !s.1 && s.2 == WAITING), "the Start with no Clock: {seen:?}");
    // Its first Clock: transit plays and the text goes.
    let trace = frame_loop(&mut r, &drum, 60, 120.0, &mut |_, _| Vec::new());
    assert!(trace.last().unwrap().1, "the Start's first Clock did not start transit");
    assert_ne!(r.app.status.state(), WAITING, "still waiting for clock while playing");
    // A Stop, then a Start with no Clock, then a Stop: the text comes and goes, nothing plays.
    r.run("transport.stop", json!({})).unwrap();
    let mut seen = Vec::new();
    frame_loop(&mut r, &drum, 60, 0.0, &mut |n, r| {
        seen.push((n, r.app.is_playing(), r.app.status.state()));
        match n {
            0 => vec![(drum.clone(), 0, STOP)],
            10 => vec![(drum.clone(), 0, START)],
            30 => vec![(drum.clone(), 0, STOP)],
            _ => Vec::new(),
        }
    });
    assert!(seen.iter().filter(|s| (15..30).contains(&s.0)).all(|s| s.2 == WAITING), "the second Start: {seen:?}");
    assert!(seen.iter().filter(|s| s.0 > 34).all(|s| !s.1 && s.2 != WAITING), "the Stop ends the wait: {seen:?}");
}

/// RIG FINDING 2 (2026-12-17, the maintainer on the e70b2fa6 rig build): the master's Stop while
/// the followed position is inside an audio clip left a buzz (a short piece of the clip repeating)
/// that went on until a Stop landed where no clip was, and no local Stop or Panic ended it. Through
/// the real host frame loop beside the real callback: a one-bar audio clip (a 997 Hz tone, 2 s at
/// 48 kHz) at bars 1, 3 and 5 of the 120 BPM session, followed at 120; the master's Stop half way
/// into bar 1. From 0.1 s after the Stop the output is silent for every block after it (several
/// hundred).
pub(super) fn follow_with_clips(name: &str) -> (Rig, PortKey) {
    let mut engine = transit_engine::Engine::default();
    engine.execute("track.new", &json!({})).unwrap();
    let track = engine.session().tracks.last().unwrap().id;
    {
        let s = engine.session_mut();
        s.edit.click = false;
        let len = 96_000usize;
        let x: Vec<f32> = (0..len).map(|i| 0.1 * (std::f32::consts::TAU * 997.0 * i as f32 / 48_000.0).sin()).collect();
        let demo = transit_engine::demo::demo_session();
        let any = demo.pool.ids().next().unwrap();
        let mut buffer = demo.pool.get(any).unwrap().buffer.clone();
        buffer.sample_rate = 48_000;
        buffer.channels = vec![x.clone(), x];
        s.pool.insert(transit_model::SourceId(77_301), std::sync::Arc::new(transit_model::SourceAudio::new(buffer)));
        for bar in [0i64, 2, 4] {
            let id = s.new_clip_id();
            let clip = transit_model::Clip::audio(id, "loop", transit_model::SourceId(77_301), 0, bar * 96_000, 96_000);
            s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        }
    }
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::with_engine(fake, name, engine);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    r.until_session_plays();
    (r, drum)
}

/// The output after `from` (frames): the frames whose sample is not zero.
pub(super) fn sounding(out: &[f32], from: usize) -> Vec<usize> {
    (from..out.len()).filter(|&f| out[f] != 0.0).collect()
}

#[test]
fn a_masters_stop_inside_an_audio_clip_leaves_silence_for_hundreds_of_blocks() {
    let (mut r, drum) = follow_with_clips("rig-follow-stop-buzz");
    r.out = Some(Vec::new());
    // (Clock, output frames so far, playing) before each Clock.
    let mut seen: Vec<(u64, usize, bool)> = Vec::new();
    frame_loop(&mut r, &drum, 700, 120.0, &mut |n, r| {
        seen.push((n, r.out.as_ref().unwrap().len(), r.app.is_playing()));
        match n {
            24 => vec![(drum.clone(), -1_000_000, START)],
            72 => vec![(drum.clone(), -1_000_000, STOP)],
            _ => Vec::new(),
        }
    });
    let out = r.out.take().unwrap();
    let played = sounding(&out, 0);
    let max = out.iter().fold(0.0f32, |a, x| a.max(x.abs()));
    let playing = seen.iter().filter(|s| s.2).count();
    let clips = r.app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    assert!(
        !played.is_empty(),
        "the clip never sounded while following (playing at {playing} Clocks, {} frames, max {max}, {clips} clips)",
        out.len()
    );
    let stop = seen.iter().find(|s| s.0 == 74).unwrap().1;
    let quiet = stop + 4_800;
    let loud = sounding(&out, quiet);
    assert!(out.len() > quiet + 300 * 512, "too few blocks after the Stop: {}", (out.len() - quiet) / 512);
    assert!(
        loud.is_empty(),
        "{} frames sound after the master's Stop (of {} checked), the first at +{} frames: {:?}",
        loud.len(),
        out.len() - quiet,
        loud[0] - stop,
        loud.iter().take(6).map(|&f| out[f]).collect::<Vec<_>>()
    );
}

/// RIG FINDING 2, part (b): while following, transit's own Stop and Panic (All MIDI Notes Off)
/// silence its output at once, whatever the master does: with the master running inside a clip, a
/// local Stop leaves silence for hundreds of blocks while the master runs on; Panic then changes
/// nothing; after a join and the master's Stop inside a clip, a local Stop and Panic leave silence.
#[test]
fn a_local_stop_and_panic_while_following_always_silence_transit() {
    let (mut r, drum) = follow_with_clips("rig-follow-local-stop-silence");
    r.out = Some(Vec::new());
    let mut seen: Vec<(u64, usize, bool)> = Vec::new();
    frame_loop(&mut r, &drum, 900, 120.0, &mut |n, r| {
        seen.push((n, r.out.as_ref().unwrap().len(), r.app.is_playing()));
        let local = |r: &mut Rig, id: &str| {
            r.run(id, json!({})).unwrap();
            Vec::new()
        };
        match n {
            24 => vec![(drum.clone(), -1_000_000, START)],
            72 => local(r, "transport.stop"),
            140 => local(r, "event.all_notes_off"),
            220 => local(r, "transport.play"),
            264 => vec![(drum.clone(), -1_000_000, STOP)],
            280 => local(r, "transport.stop"),
            290 => local(r, "event.all_notes_off"),
            _ => Vec::new(),
        }
    });
    let out = r.out.take().unwrap();
    let at = |n: u64| seen.iter().find(|s| s.0 == n).unwrap().1;
    let quiet = |from: u64, to: u64, what: &str| {
        let loud = sounding(&out[..at(to)], at(from) + 4_800);
        assert!(loud.is_empty(), "{what}: {} frames sound, the first {} frames after it", loud.len(), loud.first().map_or(0, |f| f - at(from)));
    };
    assert!(!sounding(&out[..at(70)], at(24)).is_empty(), "the clip never sounded while following");
    assert!(seen.iter().any(|s| (225..260).contains(&s.0) && s.2), "the local Play did not join");
    quiet(74, 218, "after a local Stop with the master running (and Panic)");
    quiet(266, 440, "after a join, the master's Stop inside a clip, a local Stop and Panic");
}

/// #846: the followed master's Start, which the audio thread makes by itself, is the first thing that
/// happens in a session created after another one had been followed. Where it stops is that session's
/// position; until then the session is at its own start.
#[test]
fn a_followed_start_makes_the_position_the_new_sessions_own() {
    let (mut r, drum, ..) = rig_with_followers("rig-follow-new-session", true);
    let mut before = None;
    frame_loop(&mut r, &drum, 420, 120.0, &mut |n, r| match n {
        24 => vec![(drum.clone(), -1_000_000, START)],
        120 => vec![(drum.clone(), -1_000_000, STOP)],
        130 if before.is_none() => {
            before = Some(r.app.player.as_ref().unwrap().position());
            r.run("session.new", json!({})).unwrap();
            Vec::new()
        }
        155 => {
            assert_eq!((r.app.retained(), r.app.engine.transport.position), (0, 0), "the new session's start");
            Vec::new()
        }
        160 => vec![(drum.clone(), -1_000_000, START)],
        180 => vec![(drum.clone(), -1_000_000, STOP)],
        _ => Vec::new(),
    });
    let before = before.unwrap();
    assert!(before > 80_000, "the session before was followed to {before}");
    let at = r.app.player.as_ref().unwrap().position();
    assert!(!r.app.is_playing() && (15_000..30_000).contains(&at), "stopped at {at}: {}", r.app.status);
    assert_eq!((r.app.retained(), r.app.engine.transport.position), (at, at));
}
