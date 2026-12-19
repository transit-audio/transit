#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Sending sync while following a clock (rig builds; elsewhere these tests say so and check
//! nothing). The maintainer, 2026-12-18: "Defer simultaneous clock send and follow until after
//! 0.8.0. Independent master and follower operation satisfies the hardware sync gate for this
//! release." So while transit follows an external clock (Transport and Clock), nothing is sent to
//! the sync outputs: each sending output's row and EXT's hover pane say so in one plain line, and
//! sending resumes when following is switched off. No half state: an output is either served
//! (following off) or not hosted at all (following on).
use super::app_follow_recovery_tests::run_loop;
use super::app_follow_rig_tests::rig_build;
use super::app_follow_tests::START;
use super::app_sync_tests::{Rig, port_json_of};
use super::follow::CAPTION_NOT_SENDING;
use crate::midi_sync::Caption;
use serde_json::json;
use transit_midi_io::fake::Fake;

/// `nothing_is_sent_to_sync_outputs_while_following_a_clock`: a sequencer on its own output with
/// Clock, Transport, Song Position and Idle clock on; transit follows a drum machine (another
/// device) at 180 BPM through its Start: the sequencer receives nothing, its row says why, EXT's
/// pane says so; following switched off, a local Play sends it its Start and Clocks again.
#[test]
fn nothing_is_sent_to_sync_outputs_while_following_a_clock() {
    if !rig_build() {
        return;
    }
    let fake = Fake::default();
    let drum = fake.add_input("Drum");
    let seq = fake.add_output("Seq");
    let mut r = Rig::new(fake, "rig-follow-send");
    r.until("the ports are listed", |r| r.app.sync_world().inputs.iter().any(|p| p.name == "Drum") && r.view().outputs.iter().any(|o| o.connected));
    r.run("midi.sync_output", json!({"port": port_json_of(&seq), "clock": true, "transport": true, "song_position": true, "idle_clock": true}))
        .unwrap();
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "transport_and_clock"})).unwrap();
    r.until("following", |r| r.app.follow_view(&r.app.sync_world()).state == "following");
    r.until("the followed port is open", |r| r.app.player.as_ref().unwrap().midi_guard_view().is_some_and(|g| g.source_opening.is_some()));
    let before = r.bytes(&seq).len();
    let port = drum.clone();
    let seen = run_loop(&mut r, 600, &|| port.clone(), &|_| true, &mut |n, _| if n == 24 { vec![START] } else { Vec::new() });
    assert!(seen.iter().filter(|s| s.0 > 40).all(|s| s.1), "the followed Start did not play");
    let sent: Vec<Vec<u8>> = r.bytes(&seq).into_iter().skip(before).collect();
    let clocks = sent.iter().filter(|b| b.as_slice() == [0xf8]).count();
    let other: Vec<&Vec<u8>> = sent.iter().filter(|b| b.as_slice() != [0xf8]).collect();
    assert!(
        sent.is_empty(),
        "sent to a sync output while following: {clocks} Clocks and {:?} over {} Clocks of the master",
        other,
        seen.last().unwrap().0
    );
    let view = r.view();
    let row = Rig::output(&view, &seq);
    assert_eq!((row.served, row.caption), (false, Some(Caption::Text(CAPTION_NOT_SENDING))), "the row: {row:?}");
    let pane = r.app.follow_view(&r.app.sync_world()).pane();
    assert!(pane.rows.iter().any(|(_, v)| v == CAPTION_NOT_SENDING), "EXT's pane does not say it: {pane:?}");
    // Following off: the sequencer is served again; a local Play sends its Start.
    r.run("transport.stop", json!({})).unwrap();
    let steps = |r: &mut Rig, n: usize| {
        for _ in 0..n {
            r.settle_ingress();
            r.step();
        }
    };
    steps(&mut r, 50);
    assert!(!r.app.is_playing(), "the local Stop did not stop");
    r.run("midi.sync_input", json!({"port": port_json_of(&drum), "mode": "off"})).unwrap();
    steps(&mut r, 200);
    let view = r.view();
    let row = Rig::output(&view, &seq);
    assert!(row.served && row.caption != Some(Caption::Text(CAPTION_NOT_SENDING)), "following off: not served again: {row:?}");
    let before = r.bytes(&seq).len();
    r.run("transport.play", json!({})).unwrap();
    steps(&mut r, 300);
    let sent: Vec<Vec<u8>> = r.bytes(&seq).into_iter().skip(before).collect();
    assert!(sent.iter().any(|b| b.as_slice() == [0xfa]), "following off: a local Play sent no Start: {:?}", &sent[..sent.len().min(4)]);
}
