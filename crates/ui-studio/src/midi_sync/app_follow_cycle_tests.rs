#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Cycle and recording while following an external clock (#946), through the real host frame loop
//! beside the real callback: one armed MIDI track, a drum machine followed under Transport and
//! Clock at 120 BPM against the 120 BPM session (a Clock is 1,000 saved samples), and a cycle
//! region of half a bar ([`REGION`]). A cycle's laps are not told apart in a recording made while
//! following, so transit refuses both orders: Record with Cycle on, and Cycle switched on while a
//! record operation is engaged. Everything else stays as it was.
use super::app_follow_rig_tests::frame_loop;
use super::app_follow_tests::START;
use super::app_sync_tests::{Rig, port_json_of};
use crate::host::lifecycle::TransportPhase;
use serde_json::json;
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;

/// Record's refusal, word for word.
const RECORD_REFUSED: &str = "Cannot record: Cycle is on while following an external clock. Switch Cycle off, then press Record.";
/// Cycle's refusal, word for word.
const CYCLE_REFUSED: &str = "Cannot switch Cycle on: Record is on while following an external clock. Press Stop, then switch Cycle on.";

/// The cycle region: the second half of bar 1.
const REGION: (i64, i64) = (48_000, 96_000);

/// How a rig's drum machine is set up.
#[derive(Clone, Copy, PartialEq)]
enum Follow {
    /// Followed under Transport and Clock: the master owns transport and tempo.
    Clock,
    /// Followed under Transport: transit keeps its own tempo.
    TransportOnly,
    /// Present, not followed.
    Off,
}

/// The rig: one armed MIDI track, the drum machine set up as `follow`, the cycle region set and
/// Cycle switched as `cycle`.
fn rig(name: &str, follow: Follow, cycle: bool) -> (Rig, PortKey) {
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let mut r = Rig::new(fake, name);
    r.until("the input is enumerated", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum"));
    let t = r.run("track.new", json!({"kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
    r.run("mix.record_arm", json!({"tracks": [t], "value": true})).unwrap();
    r.run("transport.loop", json!({"start": REGION.0, "end": REGION.1, "enabled": cycle})).unwrap();
    if follow != Follow::Off {
        let mode = if follow == Follow::Clock { "transport_and_clock" } else { "transport" };
        r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": mode})).unwrap();
        r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
        r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    }
    r.until_session_plays();
    (r, drum)
}

fn cycle_on(r: &Rig) -> bool {
    r.app.engine.session().edit.loop_playback
}

fn recording(r: &Rig) -> bool {
    matches!(r.app.lifecycle.phase, TransportPhase::Recording { .. })
}

/// Nothing of a pass exists: no phase of a record operation, no take plan, nothing armed in the
/// Player, nothing to finalize.
fn nothing_prepared(r: &Rig) -> bool {
    crate::host::testing::nothing_records(&r.app) && r.app.take_plan.is_none() && !r.app.player.as_ref().unwrap().midi_recording_prepared()
}

/// A press (note on) of the learned button `number` of the controller "Pad".
fn pad(number: u8, seq: u64) -> transit_playback::ButtonEvent {
    let bytes = [0x90, number, 100];
    let mut raw = transit_midi_io::TransportEnvelope { bytes: [0; 13], len: 3, host_arrival_ns: seq, seq };
    raw.bytes[..3].copy_from_slice(&bytes);
    transit_playback::ButtonEvent { device: "Pad".into(), generation: u64::MAX, raw }
}

/// Teaches the controller "Pad" a button: note `number` runs the transport control `target`. The
/// frame's own feed takes the mapping into the preferences, as the window's frame does.
fn teach(r: &mut Rig, number: u8, target: &str) {
    r.app.midi_learn_feed(0.0);
    let source = json!({"port": "Pad", "kind": "note", "number": number, "channel": 1});
    r.run("midi.map", json!({"target": format!("transport:{target}"), "scope": "profile", "source": source})).unwrap();
    r.app.midi_learn_feed(0.0);
    assert!(r.app.ui.midi_transport.get("Pad").is_some_and(|p| !p.mappings.is_empty()), "the button is learned");
}

/// What one step showed: (Clocks sent, playing, the phase is Recording, a record operation is
/// engaged, the published position).
type Seen = (u64, bool, bool, bool, i64);

fn seen_now(n: u64, r: &Rig) -> Seen {
    (n, r.app.is_playing(), recording(r), r.app.record_engaged(), r.app.position())
}

/// The steps of `seen` in Clocks `from..to` (at least one), all `ok`.
fn span(seen: &[Seen], from: u64, to: u64, what: &str, ok: &dyn Fn(&Seen) -> bool) {
    let bad: Vec<_> = seen.iter().filter(|s| (from..to).contains(&s.0) && !ok(s)).collect();
    assert!(seen.iter().any(|s| (from..to).contains(&s.0)), "{what}: no step in Clocks {from}..{to}");
    assert!(bad.is_empty(), "{what} in Clocks {from}..{to}: (Clock, playing, recording, engaged, position) {:?}", &bad[..bad.len().min(6)]);
}

/// How often the playing position went back in Clocks `from..to`: the wraps of a cycle.
fn wraps(seen: &[Seen], from: u64, to: u64) -> usize {
    let at: Vec<i64> = seen.iter().filter(|s| (from..to).contains(&s.0) && s.1).map(|s| s.4).collect();
    at.windows(2).filter(|w| w[1] < w[0]).count()
}

/// Record from a stop while following with Cycle on is refused, whoever presses it and whatever
/// leads a pass in (the count-in, the pre-roll): the sentence is the command's error and the
/// status line, nothing is prepared or armed, and no pass waits for the master. The master's
/// Start then plays the cycle and records nothing.
#[test]
fn record_from_a_stop_is_refused_while_following_with_cycle_on() {
    let (mut r, drum) = rig("follow-cycle-record-stopped", Follow::Clock, true);
    teach(&mut r, 60, "record");
    for (count_in, pre_roll) in [(false, false), (true, false), (false, true), (true, true)] {
        r.app.ui.count_in = count_in;
        r.run("options.pre_post_roll", json!({"value": pre_roll})).unwrap();
        let what = format!("count-in {count_in}, pre-roll {pre_roll}");
        r.app.status.set("before");
        assert_eq!(r.run("transport.record", json!({})).unwrap_err(), RECORD_REFUSED, "{what}: the command's error");
        assert_eq!(r.app.status, RECORD_REFUSED, "{what}: the status line");
        assert_eq!(r.app.lifecycle.phase, TransportPhase::Stopped, "{what}: no pass waits for the master");
        assert!(nothing_prepared(&r), "{what}: nothing is prepared or armed");
        assert!(r.app.follow_wait().is_none() && !r.app.record_lit(), "{what}: Record is not lit and nothing waits");
        // A mapped controller's Record button.
        r.app.status.set("before");
        r.app.dispatch_midi_buttons(vec![pad(60, 1), {
            let mut off = pad(60, 2);
            off.raw.bytes[0] = 0x80;
            off
        }]);
        assert_eq!(r.app.status, RECORD_REFUSED, "{what}: a controller's Record says the same");
        assert!(r.app.lifecycle.phase == TransportPhase::Stopped && nothing_prepared(&r), "{what}: a controller's Record prepares nothing");
        r.steps(4);
        assert!(r.app.lifecycle.phase == TransportPhase::Stopped && nothing_prepared(&r), "{what}: nothing started later");
    }
    assert!(cycle_on(&r), "the refusal leaves Cycle as it is");
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        if n == 24 { vec![(master.clone(), -1_000_000, START)] } else { Vec::new() }
    });
    span(&seen, 30, 240, "the master's Start plays the cycle and records nothing", &|s| s.1 && !s.2 && !s.3 && (REGION.0..REGION.1).contains(&s.4));
}

/// Record pressed while following plays a cycle (a punch on the fly) is refused the same way:
/// playback goes on in the cycle, nothing is prepared, and the sentence is on the status line.
#[test]
fn a_punch_is_refused_while_following_plays_a_cycle() {
    let (mut r, drum) = rig("follow-cycle-record-punch", Follow::Clock, true);
    let mut seen: Vec<Seen> = Vec::new();
    let mut said: Vec<(u64, String)> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            24 => return vec![(master.clone(), -1_000_000, START)],
            100 => {
                assert_eq!(r.run("transport.record", json!({})).unwrap_err(), RECORD_REFUSED);
                assert_eq!(r.app.status, RECORD_REFUSED, "the status line");
                assert!(nothing_prepared(r), "nothing is prepared or armed");
                assert_eq!(r.app.lifecycle.phase, TransportPhase::Playing, "playback goes on");
            }
            101 => said.push((n, r.app.status.to_string())),
            _ => {}
        }
        Vec::new()
    });
    assert_eq!(said, [(101, RECORD_REFUSED.to_string())], "the sentence stays on the status line");
    span(&seen, 30, 240, "following plays the cycle, before and after the refused Record", &|s| {
        s.1 && !s.2 && !s.3 && (REGION.0..REGION.1).contains(&s.4)
    });
    assert!(wraps(&seen, 102, 240) >= 2, "the cycle wraps on after the refused Record: {} wraps", wraps(&seen, 102, 240));
}

/// A Record held behind a pending Stop is prepared when the stop completes, and is refused there
/// when Cycle is on by then: nothing latches later. Cycle may be switched on meanwhile, because
/// no record operation is engaged yet.
#[test]
fn a_held_record_is_refused_when_it_is_admitted_with_cycle_on() {
    let (mut r, drum) = rig("follow-cycle-record-held", Follow::Clock, false);
    let mut seen: Vec<Seen> = Vec::new();
    let mut said: Vec<String> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 400, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        said.push(r.app.status.to_string());
        match n {
            24 => return vec![(master.clone(), -1_000_000, START)],
            100 => {
                r.run("transport.stop", json!({})).unwrap();
                assert!(matches!(r.app.lifecycle.phase, TransportPhase::StopPending { .. }), "the Stop is pending: {:?}", r.app.lifecycle.phase);
                assert_eq!(r.run("transport.record", json!({})).unwrap()["transport"], "held", "Record is held behind the Stop");
                r.run("options.loop_playback", json!({"value": true})).unwrap();
                assert!(cycle_on(r), "no record operation is engaged: Cycle switches on");
            }
            _ => {}
        }
        Vec::new()
    });
    span(&seen, 30, 100, "the master's Start plays", &|s| s.1 && !s.3);
    span(&seen, 101, 190, "the held Record never engages", &|s| !s.2 && !s.3);
    assert!(said.iter().any(|s| s == RECORD_REFUSED), "the held Record's refusal was said: {:?}", said.last());
    assert!(nothing_prepared(&r) && cycle_on(&r), "nothing is prepared; Cycle stays as the musician set it");
}

/// The defect of the other order, as main had it: Cycle switched on in the middle of a followed
/// take reached the callback at the next host step and wrapped playback under the recording.
/// Playback now runs on past the region's end while the take records.
#[test]
fn switching_cycle_on_during_a_followed_take_does_not_wrap_playback_under_it() {
    let (mut r, drum) = rig("follow-cycle-switch-defect", Follow::Clock, false);
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            10 => {
                r.run("transport.record", json!({})).unwrap();
            }
            24 => return vec![(master.clone(), -1_000_000, START)],
            // The take runs, the playhead before the region's end.
            60 => {
                assert!(recording(r) && r.app.position() < REGION.1, "recording at {}", r.app.position());
                let _ = r.run("options.loop_playback", json!({"value": true}));
            }
            _ => {}
        }
        Vec::new()
    });
    span(&seen, 40, 240, "the take records on", &|s| s.1 && s.2);
    assert_eq!(wraps(&seen, 40, 240), 0, "playback wrapped under the recording");
    let reached = seen.iter().filter(|s| s.0 < 240).map(|s| s.4).max().unwrap();
    assert!(reached > REGION.1 + 48_000, "playback ran on past the region's end: it reached {reached}");
}

/// While a followed record operation is engaged, waiting for the master's Start and recording,
/// every way to switch Cycle on is refused with the reason: the toggle, the explicit switch, the
/// loop command and a mapped controller's Cycle button. The switch stays off and the region is not
/// changed. The loop strip's new region (a region with the switch) sets its region, one undo step,
/// and leaves the switch off with the same reason: playback runs through the new region's end
/// without wrapping. After the take the regions undo and Cycle switches on again.
#[test]
fn cycle_cannot_be_switched_on_while_a_followed_record_is_engaged() {
    let (mut r, drum) = rig("follow-cycle-switch-refused", Follow::Clock, false);
    teach(&mut r, 61, "cycle");
    fn refused(r: &mut Rig, when: &str, new_region: (i64, i64)) {
        let region = r.app.engine.session().edit.loop_range;
        let undo = r.app.engine.undo_pushes();
        for (id, params) in
            [("options.loop_playback", json!({})), ("options.loop_playback", json!({"value": true})), ("transport.loop", json!({"enabled": true}))]
        {
            r.app.status.set("before");
            assert_eq!(r.run(id, params.clone()).unwrap_err(), CYCLE_REFUSED, "{when}: {id} {params}");
            assert_eq!(r.app.status, CYCLE_REFUSED, "{when}: {id} {params}: the status line");
            assert!(!cycle_on(r), "{when}: {id} {params}: the switch stays off");
        }
        r.app.status.set("before");
        r.app.dispatch_midi_buttons(vec![pad(61, 1), {
            let mut off = pad(61, 2);
            off.raw.bytes[0] = 0x80;
            off
        }]);
        assert_eq!(r.app.status, CYCLE_REFUSED, "{when}: a controller's Cycle button says the same");
        assert!(!cycle_on(r), "{when}: a controller's Cycle button leaves the switch off");
        assert_eq!(r.app.engine.session().edit.loop_range, region, "{when}: the region is not changed");
        assert_eq!(r.app.engine.undo_pushes(), undo, "{when}: no undo step");
        // Switching off, and moving the region with Cycle off, are not refused.
        r.run("options.loop_playback", json!({"value": false})).unwrap();
        r.run("transport.loop", json!({"enabled": false})).unwrap();
        // The loop strip's new region: the region is set, the switch is not.
        r.app.status.set("before");
        let reply = r.run("transport.loop", json!({"start": new_region.0, "end": new_region.1, "enabled": true})).unwrap();
        assert_eq!((reply["enabled"].as_bool(), reply["notice"].as_str()), (Some(false), Some(CYCLE_REFUSED)), "{when}: the reply: {reply}");
        assert_eq!(r.app.status, CYCLE_REFUSED, "{when}: a new region says why Cycle stays off");
        assert!(!cycle_on(r), "{when}: a new region leaves the switch off");
        let now = r.app.engine.session().edit.loop_range;
        assert_eq!((now.start, now.end), new_region, "{when}: the new region is set");
        assert_eq!(r.app.engine.undo_pushes(), undo + 1, "{when}: the new region is one undo step");
    }
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            10 => {
                r.run("transport.record", json!({})).unwrap();
                assert!(matches!(r.app.lifecycle.phase, TransportPhase::WaitingForClock { .. } | TransportPhase::RecordPending { .. }));
                refused(r, "Record just pressed", (96_000, 144_000));
            }
            18 => {
                assert!(
                    matches!(r.app.lifecycle.phase, TransportPhase::WaitingForClock { .. }),
                    "waiting for the master: {:?}",
                    r.app.lifecycle.phase
                );
                refused(r, "waiting for the master's Start", (48_000, 120_000));
            }
            24 => return vec![(master.clone(), -1_000_000, START)],
            60 => {
                assert!(recording(r), "recording: {:?}", r.app.lifecycle.phase);
                // The playhead is before this region's end and passes it during the take.
                refused(r, "recording", (60_000, 100_000));
            }
            200 => {
                r.run("transport.stop", json!({})).unwrap();
            }
            _ => {}
        }
        Vec::new()
    });
    span(&seen, 40, 200, "the take records on, playback not wrapped", &|s| s.1 && s.2);
    assert_eq!(wraps(&seen, 40, 200), 0, "playback wrapped under the recording");
    let reached = seen.iter().filter(|s| s.0 < 200).map(|s| s.4).max().unwrap();
    assert!(reached > 100_000 + 48_000, "playback ran on past the new region's end: it reached {reached}");
    span(&seen, 215, 240, "the local Stop ended the take", &|s| !s.1 && !s.2 && !s.3);
    let region = |r: &Rig| (r.app.engine.session().edit.loop_range.start, r.app.engine.session().edit.loop_range.end);
    assert_eq!(region(&r), (60_000, 100_000), "the region set during the take is kept");
    r.until("the take is finished", |r| r.app.history_disabled_reason().is_none());
    // The regions set during the take undo as usual, back to the one before Record.
    let mut undone = vec![region(&r)];
    while *undone.last().unwrap() != REGION && undone.len() < 8 {
        r.run("edit.undo", json!({})).unwrap();
        undone.push(region(&r));
    }
    assert!(undone.ends_with(&[(48_000, 120_000), (96_000, 144_000), REGION]), "the regions undo in order: {undone:?}");
    r.run("options.loop_playback", json!({})).unwrap();
    assert!(cycle_on(&r), "after the take Cycle switches on again");
}

/// Unchanged: following with Cycle off records as before. Record from a stop waits for the
/// master's Start, the take records past the (switched off) region, and Stop ends it.
#[test]
fn recording_while_following_with_cycle_off_is_unchanged() {
    let (mut r, drum) = rig("follow-cycle-off-records", Follow::Clock, false);
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            10 => {
                r.run("transport.record", json!({})).unwrap();
            }
            20 => assert!(r.app.record_lit(), "Record is lit while it waits for the master"),
            24 => return vec![(master.clone(), -1_000_000, START)],
            200 => {
                r.run("transport.stop", json!({})).unwrap();
            }
            _ => {}
        }
        Vec::new()
    });
    span(&seen, 12, 24, "Record waits for the master's Start", &|s| !s.1 && !s.2 && s.3);
    span(&seen, 40, 200, "the master's Start records", &|s| s.1 && s.2);
    assert_eq!(wraps(&seen, 40, 200), 0, "no cycle: playback does not wrap");
    let reached = seen.iter().filter(|s| s.0 < 200).map(|s| s.4).max().unwrap();
    assert!(reached > REGION.1 + 48_000, "the take ran past the region: it reached {reached}");
    span(&seen, 215, 240, "the local Stop ended the take", &|s| !s.1 && !s.2 && !s.3);
}

/// Unchanged: following with Cycle on, without recording, plays the cycle. The master's Start
/// plays from the cycle start and playback wraps at its end, lap after lap; switching Cycle on
/// and off while following plays (nothing recording) is not refused.
#[test]
fn following_with_cycle_on_plays_the_cycle_as_before() {
    let (mut r, drum) = rig("follow-cycle-plays", Follow::Clock, true);
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 700, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        match n {
            24 => return vec![(master.clone(), -1_000_000, START)],
            200 => {
                r.run("options.loop_playback", json!({"value": false})).unwrap();
            }
            280 => {
                r.run("options.loop_playback", json!({"value": true})).unwrap();
            }
            _ => {}
        }
        Vec::new()
    });
    span(&seen, 30, 200, "the master's Start plays the cycle", &|s| s.1 && !s.3 && (REGION.0..REGION.1).contains(&s.4));
    assert!(wraps(&seen, 30, 200) >= 3, "the cycle wraps lap after lap: {} wraps", wraps(&seen, 30, 200));
    assert_eq!(wraps(&seen, 205, 280), 0, "Cycle switched off while playing: playback runs on");
    let reached = seen.iter().filter(|s| (205..280).contains(&s.0)).map(|s| s.4).max().unwrap();
    assert!(reached > REGION.1, "with Cycle off playback left the region: it reached {reached}");
    assert!(cycle_on(&r), "Cycle switched on again while following plays");
}

/// Unchanged: at transit's own tempo (nothing followed, a device followed for Transport only, or
/// Transport and Clock with EXT off) Record with Cycle on records the cycle as before: the pass
/// starts, it is planned over the cycle, and playback wraps under it lap after lap.
#[test]
fn recording_with_cycle_on_at_transits_own_tempo_is_unchanged() {
    for (follow, ext_off, what) in [
        (Follow::Off, false, "nothing followed"),
        (Follow::TransportOnly, false, "Transport only"),
        (Follow::Clock, true, "Transport and Clock, EXT off"),
    ] {
        let (mut r, _drum) = rig(&format!("follow-cycle-own-tempo-{}", what.replace([' ', ','], "-")), follow, true);
        if ext_off {
            // No host step is waited for: transit's transport is its own from the next command.
            r.run("midi.sync_follow", json!({"value": false})).unwrap();
        }
        assert!(!r.app.following_clock(), "{what}: transit keeps its own tempo");
        r.run("transport.record", json!({})).unwrap();
        r.until("recording", |r| recording(r));
        let plan = r.app.take_plan.as_ref().expect("a take plan");
        assert_eq!(plan.cycle.map(|c| (c.start, c.end)), Some(REGION), "{what}: the pass records under the cycle");
        assert_eq!(plan.pass, Some(REGION.1 - REGION.0), "{what}: one take per lap");
        let mut seen: Vec<Seen> = Vec::new();
        for n in 0..260 {
            r.step();
            seen.push(seen_now(n, &r));
        }
        span(&seen, 0, 260, what, &|s| s.1 && s.2 && (REGION.0..REGION.1).contains(&s.4));
        assert!(wraps(&seen, 0, 260) >= 2, "{what}: the cycle wraps under the recording: {} wraps", wraps(&seen, 0, 260));
        // And Cycle's switch is the musician's during such a take, as before.
        r.run("options.loop_playback", json!({"value": false})).unwrap();
        r.run("options.loop_playback", json!({"value": true})).unwrap();
        r.run("transport.stop", json!({})).unwrap();
        r.until("stopped", |r| r.app.lifecycle.phase == TransportPhase::Stopped && crate::host::testing::nothing_records(&r.app));
    }
}

/// Holds the MIDI ingress worker before its scan, as a starved thread would be: what the host
/// hands it from here on (the end of following) is not taken until [`let_go`].
fn hold_ingress(r: &mut Rig) {
    r.app.player.as_ref().unwrap().hold_midi_ingress_scan_for_test(true);
    r.until("the ingress worker held before its scan", |r| r.app.player.as_ref().unwrap().midi_ingress_scan_held_for_test());
}

/// Lets the ingress worker go and waits until it has taken everything handed to it meanwhile.
fn let_go(r: &mut Rig) {
    r.app.player.as_ref().unwrap().hold_midi_ingress_scan_for_test(false);
    r.settle_ingress();
}

/// After EXT is switched off transit's transport is its own from the next command on, whatever
/// the MIDI ingress worker has taken of the change by then (the callback reads what that worker
/// last published about the followed device, and the worker may not have run since). Record
/// records: it never waits for a master transit no longer follows, and it is never withdrawn with
/// nothing said. With the worker held before EXT goes off, with host steps between or none, and
/// with nothing held and Record in the same host step as EXT off; with Cycle on (the pass is
/// planned over the cycle, as at transit's own tempo) and off.
#[test]
fn record_after_ext_off_records_whatever_the_ingress_worker_has_taken() {
    for (held, steps_between) in [(true, 2), (true, 0), (false, 0)] {
        for cycle in [true, false] {
            let what = format!("worker held {held}, {steps_between} steps between, Cycle {cycle}");
            let (mut r, _drum) = rig(&format!("follow-off-record-{held}-{steps_between}-{cycle}"), Follow::Clock, cycle);
            r.steps(4);
            if held {
                hold_ingress(&mut r);
            }
            r.run("midi.sync_follow", json!({"value": false})).unwrap();
            r.steps(steps_between);
            assert!(!r.app.following_clock(), "{what}: transit keeps its own tempo");
            r.run("transport.record", json!({})).unwrap();
            r.until("recording", |r| {
                let phase = r.app.lifecycle.phase;
                assert!(!matches!(phase, TransportPhase::WaitingForClock { .. }), "{what}: Record waits for a master transit does not follow");
                assert!(r.app.record_engaged(), "{what}: the Record was withdrawn with nothing said: {phase:?} (status: {})", r.app.status);
                recording(r)
            });
            let plan = r.app.take_plan.as_ref().expect("a take plan");
            assert_eq!(plan.cycle.map(|c| (c.start, c.end)), cycle.then_some(REGION), "{what}: the pass is planned as at transit's own tempo");
            if held {
                let_go(&mut r);
            }
            let from = r.app.position();
            r.steps(8);
            assert!(recording(&r) && r.app.is_playing(), "{what}: the take records on: {:?}", r.app.lifecycle.phase);
            assert!(r.app.position() > from, "{what}: playback moves at transit's own tempo");
            r.run("transport.stop", json!({})).unwrap();
            r.until("stopped", |r| r.app.lifecycle.phase == TransportPhase::Stopped && crate::host::testing::nothing_records(&r.app));
        }
    }
}

/// The same for Play: after EXT is switched off, Play plays, whatever the ingress worker has
/// taken of the change. The host never shows Playing while the callback stands still.
#[test]
fn play_after_ext_off_plays_whatever_the_ingress_worker_has_taken() {
    for (held, steps_between) in [(true, 2), (true, 0), (false, 0)] {
        let what = format!("worker held {held}, {steps_between} steps between");
        let (mut r, _drum) = rig(&format!("follow-off-play-{held}-{steps_between}"), Follow::Clock, false);
        r.steps(4);
        if held {
            hold_ingress(&mut r);
        }
        r.run("midi.sync_follow", json!({"value": false})).unwrap();
        r.steps(steps_between);
        r.run("transport.play", json!({})).unwrap();
        r.until("playing", |r| {
            let shown = r.app.lifecycle.phase == TransportPhase::Playing;
            assert!(!shown || r.app.is_playing(), "{what}: the host shows Playing and nothing plays");
            r.app.is_playing()
        });
        if held {
            let_go(&mut r);
        }
        let from = r.app.position();
        r.steps(8);
        assert!(r.app.is_playing() && r.app.position() > from, "{what}: playback goes on at transit's own tempo");
        r.run("transport.stop", json!({})).unwrap();
        r.until("stopped", |r| r.app.lifecycle.phase == TransportPhase::Stopped && !r.app.is_playing());
    }
}

/// EXT switched off by the preferences route (`ui.set`, stopped with nothing outstanding) and
/// Record in the same host step: no frame has handed the change to the callback yet, so the host
/// says it before the Record is submitted, and the Record records.
#[test]
fn record_right_after_ext_off_by_ui_set_records() {
    let (mut r, _drum) = rig("follow-off-ui-set-record", Follow::Clock, false);
    r.steps(4);
    r.until("nothing outstanding", |r| r.app.sync_not_exclusive().is_none());
    let mut prefs = serde_json::to_value(&r.app.ui.midi_sync).unwrap();
    assert!(prefs.as_object_mut().unwrap().remove("following").is_some(), "following was stored on");
    r.run("ui.set", json!({"midi_sync": prefs})).unwrap();
    assert!(!r.app.following_clock(), "EXT is off");
    r.run("transport.record", json!({})).unwrap();
    r.until("recording", |r| {
        let phase = r.app.lifecycle.phase;
        assert!(!matches!(phase, TransportPhase::WaitingForClock { .. }), "Record waits for a master transit does not follow");
        assert!(r.app.record_engaged(), "the Record was withdrawn with nothing said: {phase:?} (status: {})", r.app.status);
        recording(r)
    });
    let from = r.app.position();
    r.steps(8);
    assert!(recording(&r) && r.app.is_playing() && r.app.position() > from, "the take records on at transit's own tempo");
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped", |r| r.app.lifecycle.phase == TransportPhase::Stopped && crate::host::testing::nothing_records(&r.app));
}

/// Following again after it ended: EXT off, a Play and a Stop of transit's own, EXT on. The
/// callback follows the device again: the master's Start plays, as before EXT was switched off.
#[test]
fn following_again_after_ext_off_follows_the_masters_start() {
    let (mut r, drum) = rig("follow-off-then-on", Follow::Clock, false);
    r.run("midi.sync_follow", json!({"value": false})).unwrap();
    r.run("transport.play", json!({})).unwrap();
    r.until("playing", |r| r.app.is_playing());
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped, nothing outstanding", |r| !r.app.is_playing() && r.app.sync_not_exclusive().is_none());
    r.run("midi.sync_follow", json!({"value": true})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    let mut seen: Vec<Seen> = Vec::new();
    let master = drum.clone();
    frame_loop(&mut r, &drum, 500, 120.0, &mut |n, r| {
        seen.push(seen_now(n, r));
        if n == 24 { vec![(master.clone(), -1_000_000, START)] } else { Vec::new() }
    });
    span(&seen, 0, 24, "transit waits for the master", &|s| !s.1 && !s.3);
    span(&seen, 40, 240, "the master's Start plays", &|s| s.1 && !s.3);
}

/// The other order cannot be reached: following cannot begin while a recording runs. During a
/// take with Cycle on at transit's own tempo, choosing Transport and Clock for the device and
/// switching EXT on are both refused (sync settings change only while the transport is stopped
/// with nothing outstanding), so the take is never followed. The take is not touched.
#[test]
fn following_cannot_begin_during_a_recording_with_cycle_on() {
    // A device present but not followed, and a device set to Transport and Clock with EXT off.
    for ext_off in [false, true] {
        let (mut r, drum) = rig(&format!("follow-cycle-other-order-{ext_off}"), if ext_off { Follow::Clock } else { Follow::Off }, true);
        if ext_off {
            // No host step is waited for: transit's transport is its own from the next command.
            r.run("midi.sync_follow", json!({"value": false})).unwrap();
        }
        assert!(!r.app.following_clock());
        r.run("transport.record", json!({})).unwrap();
        r.until("recording", |r| recording(r));
        let plan = r.app.take_plan.clone();
        let by_mode =
            r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": if ext_off { "transport" } else { "transport_and_clock" }}));
        let by_ext = r.run("midi.sync_follow", json!({"value": true}));
        assert!(by_mode.is_err(), "EXT off {ext_off}: the Follow mode changed during the take: {by_mode:?}");
        assert!(by_ext.is_err(), "EXT off {ext_off}: EXT switched on during the take: {by_ext:?}");
        r.steps(8);
        assert!(!r.app.following_clock(), "EXT off {ext_off}: the take is not followed");
        assert!(recording(&r) && cycle_on(&r), "EXT off {ext_off}: the take records on, Cycle on");
        assert_eq!(
            r.app.take_plan.as_ref().map(|p| (p.start, p.pass, p.cycle)),
            plan.as_ref().map(|p| (p.start, p.pass, p.cycle)),
            "the pass is as planned"
        );
        r.run("transport.stop", json!({})).unwrap();
        r.until("stopped", |r| r.app.lifecycle.phase == TransportPhase::Stopped && crate::host::testing::nothing_records(&r.app));
    }
}

/// The other order by the preferences route: `ui.set` with new sync preferences during a take with
/// Cycle on at transit's own tempo is refused as the sync settings commands are, with their
/// sentence, so following cannot begin under the take. The preferences, the pass and the cycle
/// under it stay as they were.
#[test]
fn ui_set_cannot_begin_following_during_a_recording_with_cycle_on() {
    let (mut r, drum) = rig("follow-cycle-other-order-ui-set", Follow::Off, true);
    r.run("transport.record", json!({})).unwrap();
    r.until("recording", |r| recording(r));
    r.steps(20);
    let plan = r.app.take_plan.as_ref().map(|p| (p.start, p.pass, p.cycle));
    let prefs = r.app.ui.midi_sync.clone();
    let sync = json!({"inputs": [{"port": port_json_of(&drum), "mode": "transport_and_clock"}], "following": "transport_and_clock"});
    let by_ui_set = r.run("ui.set", json!({"midi_sync": sync}));
    assert_eq!(
        by_ui_set.as_ref().map(|_| "accepted").map_err(String::as_str),
        Err(transit_model::midi_sync::REFUSED_NOT_EXCLUSIVE),
        "ui.set changed the sync preferences during the take"
    );
    assert!(r.app.ui.midi_sync == prefs, "the sync preferences are as they were");
    let mut seen: Vec<Seen> = Vec::new();
    for n in 0..260 {
        r.step();
        assert!(!r.app.following_clock(), "step {n}: the take is followed");
        seen.push(seen_now(n, &r));
    }
    span(&seen, 0, 260, "the take records on in its cycle", &|s| s.1 && s.2 && (REGION.0..REGION.1).contains(&s.4));
    assert!(wraps(&seen, 0, 260) >= 2, "the cycle wraps under the recording as planned: {} wraps", wraps(&seen, 0, 260));
    assert_eq!(r.app.take_plan.as_ref().map(|p| (p.start, p.pass, p.cycle)), plan, "the pass is as planned");
    // The same patch with nothing changed in it is not refused: a client may send the state back.
    r.run("ui.set", json!({"midi_sync": serde_json::to_value(&prefs).unwrap()})).unwrap();
    r.run("transport.stop", json!({})).unwrap();
    r.until("stopped", |r| r.app.lifecycle.phase == TransportPhase::Stopped && crate::host::testing::nothing_records(&r.app));
    // Stopped with nothing outstanding, the preferences change by this route as before.
    r.until("exclusive again", |r| r.app.sync_not_exclusive().is_none());
    r.run("ui.set", json!({"midi_sync": sync})).unwrap();
    assert!(r.app.following_clock(), "stopped: ui.set sets the sync preferences");
}

/// Cycle switched off and Record pressed in the same host step, the playhead in the cycle's last
/// block: the callback is given the cycle as it now is before the Record is submitted, so the
/// block that would have wrapped plays on and the punch records straight on. (The cycle reaches
/// the callback once per host step otherwise: the block between the two steps still had it.)
#[test]
fn a_record_right_after_cycle_off_does_not_wrap_at_the_old_cycles_end() {
    let (mut r, drum) = rig("follow-cycle-off-then-record", Follow::Clock, true);
    let port = r.fake.input_port(&drum).unwrap();
    let period = 60e9 / (24.0 * 120.0);
    let mut next = super::app_sync_tests::host(r.frames()) as f64;
    let mut clocks = 0u64;
    let mut pressed_at = None;
    // (playing, a record operation is engaged, position) after each step from the press on.
    let mut after: Vec<(bool, bool, i64)> = Vec::new();
    for _ in 0..3_000 {
        let now = super::app_sync_tests::host(r.frames()) as f64;
        while next <= now {
            if clocks == 24 {
                assert!(port.deliver_at(0, next as u64 - 1_000_000, &[START]));
            }
            assert!(port.deliver_at(0, next as u64, &[0xf8]));
            clocks += 1;
            next += period;
        }
        let at = r.app.position();
        if pressed_at.is_none() && clocks > 60 && r.app.is_playing() && (REGION.1 - 512..REGION.1).contains(&at) {
            r.run("options.loop_playback", json!({"value": false})).unwrap();
            r.run("transport.record", json!({})).unwrap();
            pressed_at = Some(at);
        }
        r.settle_ingress();
        r.step();
        if pressed_at.is_some() {
            after.push((r.app.is_playing(), r.app.record_engaged(), r.app.position()));
            if after.len() == 100 {
                break;
            }
        }
    }
    let pressed_at = pressed_at.expect("the playhead never stood in the cycle's last block at a host step");
    assert_eq!(after.len(), 100, "the loop ran on after the press");
    assert!(after.iter().all(|s| s.0 && s.1), "playback goes on and the punch is engaged: {:?}", &after[..6]);
    let mut before = pressed_at;
    for (step, s) in after.iter().enumerate() {
        assert!(s.2 >= before, "step {step} after the press at {pressed_at}: playback went back from {before} to {}", s.2);
        before = s.2;
    }
    assert!(before > REGION.1 + 24_000, "playback ran on past the old cycle's end: it reached {before}");
    assert!(recording(&r), "the punch records: {:?}", r.app.lifecycle.phase);
}
