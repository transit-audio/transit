//! The external output's chase computation (ADR 0071 C2) driven directly ([`ExternalChase`]): what
//! is required at a position, in which order, per port and destination channel; the bank and
//! program group; the exclusion of silenced tracks; the latch jump, the owed-event rule, a restart
//! after a re-anchor, the time offset and the port cap; the allowance and its continuation.
#![allow(clippy::unwrap_used)]

use super::*;
use transit_midi::{CtrlEvent, Sequence};
use transit_model::{ClipId, MidiOutChannel, MidiOutPort};

pub(super) const BEAT: i64 = 24_000;

pub(super) fn ctrl(tick: i64, channel: u8, kind: CtrlKind, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel, kind, value }
}

pub(super) fn add_clip(s: &mut Session, t: TrackId, start: i64, length: i64, ctrls: Vec<CtrlEvent>) -> ClipId {
    let id = s.new_clip_id();
    let seq = Sequence { ctrls, ..Sequence::default() };
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "c", start, length, seq));
    id
}

pub(super) fn ext_track_on(s: &mut Session, port: &str, channel: MidiOutChannel) -> TrackId {
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let port = MidiOutPort { name: port.into(), ..MidiOutPort::default() };
    s.track_mut(t).unwrap().midi_output = MidiOutput::External { port, channel, offset_ms: 0.0 };
    t
}

fn ext_track(s: &mut Session, port: &str) -> TrackId {
    ext_track_on(s, port, MidiOutChannel::Channel(0))
}

/// Each message (a group expanded whole) with the track it travels with.
fn expand(t: &Track, r: Restore, out: &mut Vec<(TrackId, Vec<u8>)>) {
    match r {
        Restore::Message(m) => out.push((t.id, m.message().to_vec())),
        Restore::Patch { channel, group } => {
            for (bytes, len) in group.messages(channel, None).into_iter().flatten() {
                out.push((t.id, bytes[..usize::from(len)].to_vec()));
            }
        }
    }
}

/// One block of the chase from `pos`: each message with the track it travels with.
pub(super) fn ext_block(chase: &mut ExternalChase, s: &Session, own: &mut [(TrackId, MidiOwnership)], pos: i64) -> Vec<(TrackId, Vec<u8>)> {
    let mut out = Vec::new();
    chase.block(s, &mut ExternalOwnership::for_chase_tests(own), pos, 512, |t, _, r| {
        expand(t, r, &mut out);
        true
    });
    out
}

pub(super) fn messages(out: Vec<(TrackId, Vec<u8>)>) -> Vec<Vec<u8>> {
    out.into_iter().map(|(_, m)| m).collect()
}

/// The chase of the session at `at`, one block.
fn chase_at(s: &Session, at: i64) -> Vec<Vec<u8>> {
    let mut chase = ExternalChase::new();
    chase.start(s, Jump::Locate, at);
    messages(ext_block(&mut chase, s, &mut [], at))
}

/// Every group of kinds, written in reverse of the chase's order at beat 0.
fn every_group() -> Vec<CtrlEvent> {
    vec![
        ctrl(0, 0, CtrlKind::Cc(74), 60),
        ctrl(0, 0, CtrlKind::Cc(1), 20),
        ctrl(0, 0, CtrlKind::ChannelPressure, 40),
        ctrl(0, 0, CtrlKind::PitchBend, 0),
        ctrl(0, 0, CtrlKind::Program, 7),
        ctrl(0, 0, CtrlKind::Cc(32), 3),
        ctrl(0, 0, CtrlKind::Cc(0), 2),
        ctrl(0, 0, CtrlKind::Cc(64), 127),
    ]
}

#[test]
fn the_chase_order_is_pedals_bank_and_program_bend_pressure_then_controllers() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, every_group());
    assert_eq!(
        chase_at(&s, 2 * BEAT),
        [
            vec![0xB0, 64, 127],
            vec![0xB0, 0, 2],
            vec![0xB0, 32, 3],
            vec![0xC0, 7],
            vec![0xE0, 0, 64],
            vec![0xD0, 40],
            vec![0xB0, 1, 20],
            vec![0xB0, 74, 60]
        ]
    );
    // Only what was written before the position: at beat 0 itself nothing is in force.
    assert_eq!(chase_at(&s, 0), Vec::<Vec<u8>>::new());
}

#[test]
fn the_chase_skips_parameter_number_channel_mode_and_note_prefix_controllers() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    let mut ctrls: Vec<CtrlEvent> = [6, 38, 84, 88, 96, 97, 98, 99, 100, 101, 120, 121, 122, 123, 124, 125, 126, 127]
        .into_iter()
        .map(|cc| ctrl(0, 0, CtrlKind::Cc(cc), 5))
        .collect();
    ctrls.push(ctrl(0, 0, CtrlKind::Cc(7), 100));
    add_clip(&mut s, a, 0, 16 * BEAT, ctrls);
    assert_eq!(chase_at(&s, BEAT), [vec![0xB0, 7, 100]]);
}

#[test]
fn a_bank_select_without_a_program_is_chased_as_the_latch() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Cc(0), 4)]);
    assert_eq!(chase_at(&s, BEAT), [vec![0xB0, 0, 4]]);
}

#[test]
fn a_locate_between_a_latched_bank_and_its_program_sounds_the_old_patch_and_keeps_the_new_bank() {
    // Bank 1 selects program 5; bank 3 is latched later with no program after it.
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Cc(0), 1), ctrl(10, 0, CtrlKind::Program, 5), ctrl(960, 0, CtrlKind::Cc(0), 3)]);
    assert_eq!(chase_at(&s, 2 * BEAT), [vec![0xB0, 0, 1], vec![0xC0, 5], vec![0xB0, 0, 3]]);
}

#[test]
fn a_pedal_from_an_ended_clip_chases_up() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, BEAT, vec![ctrl(0, 0, CtrlKind::Cc(64), 127)]);
    add_clip(&mut s, a, 4 * BEAT, 4 * BEAT, vec![]);
    assert_eq!(chase_at(&s, BEAT / 2), [vec![0xB0, 64, 127]], "inside the clip: down");
    assert_eq!(chase_at(&s, 5 * BEAT), [vec![0xB0, 64, 0]], "after its end: up");
}

#[test]
fn two_channels_chase_separately_and_channels_resolved_to_one_output_channel_chase_the_last_write() {
    // As recorded: channels 1 and 2 each keep their own program.
    let mut s = Session::default();
    let a = ext_track_on(&mut s, "A", MidiOutChannel::AsRecorded);
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Program, 1), ctrl(10, 1, CtrlKind::Program, 2)]);
    assert_eq!(chase_at(&s, BEAT), [vec![0xC0, 1], vec![0xC1, 2]]);
    // Both resolved to channel 3: the last write across them.
    s.track_mut(a).unwrap().midi_output = MidiOutput::External {
        port: MidiOutPort { name: "A".into(), ..MidiOutPort::default() },
        channel: MidiOutChannel::Channel(2),
        offset_ms: 0.0,
    };
    assert_eq!(chase_at(&s, BEAT), [vec![0xC2, 2]]);
}

#[test]
fn two_tracks_on_one_port_and_channel_chase_the_last_write_across_tracks_once() {
    // Program 5 at bar 3 on one track, program 1 at bar 1 on the other: a locate to bar 4 leaves 5,
    // sent once, with the track that wrote it.
    let bar = 4 * BEAT;
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    let b = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * bar, vec![ctrl(8 * 960, 0, CtrlKind::Program, 5)]);
    add_clip(&mut s, b, 0, 16 * bar, vec![ctrl(0, 0, CtrlKind::Program, 1)]);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, 3 * bar + BEAT);
    assert_eq!(ext_block(&mut chase, &s, &mut [], 3 * bar + BEAT), [(a, vec![0xC0, 5])]);
}

#[test]
fn bank_and_program_from_two_tracks_travel_with_the_programs_track() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    let b = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Cc(0), 2)]);
    add_clip(&mut s, b, 0, 16 * BEAT, vec![ctrl(10, 0, CtrlKind::Program, 5)]);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, BEAT);
    assert_eq!(ext_block(&mut chase, &s, &mut [], BEAT), [(b, vec![0xB0, 0, 2]), (b, vec![0xC0, 5])]);
}

#[test]
fn a_bank_select_on_a_later_track_at_a_programs_sample_latches_after_that_program() {
    // The program on the earlier track: continuous play sounds bank 1's program 5, bank 2 latched.
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    let b = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Cc(0), 1), ctrl(960, 0, CtrlKind::Program, 5)]);
    add_clip(&mut s, b, 0, 16 * BEAT, vec![ctrl(960, 0, CtrlKind::Cc(0), 2)]);
    assert_eq!(chase_at(&s, 2 * BEAT), [vec![0xB0, 0, 1], vec![0xC0, 5], vec![0xB0, 0, 2]], "program on the earlier track");
    // The bank on the earlier track: it goes out first, so the program sounds bank 2's patch.
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    let b = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Cc(0), 1), ctrl(960, 0, CtrlKind::Cc(0), 2)]);
    add_clip(&mut s, b, 0, 16 * BEAT, vec![ctrl(960, 0, CtrlKind::Program, 5)]);
    assert_eq!(chase_at(&s, 2 * BEAT), [vec![0xB0, 0, 2], vec![0xC0, 5]], "bank on the earlier track");
}

/// Two tracks on port A, channel 1: the first writes program 3 and modulation 20, the second
/// program 9 and modulation 90 later; `silence` then silences the second.
fn silenced_case(silence: impl FnOnce(&mut Session, TrackId, TrackId)) -> Vec<Vec<u8>> {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    let b = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Program, 3), ctrl(0, 0, CtrlKind::Cc(1), 20)]);
    add_clip(&mut s, b, 0, 16 * BEAT, vec![ctrl(100, 0, CtrlKind::Program, 9), ctrl(100, 0, CtrlKind::Cc(1), 90), ctrl(200, 0, CtrlKind::Cc(64), 0)]);
    silence(&mut s, a, b);
    chase_at(&s, 2 * BEAT)
}

#[test]
fn a_track_the_mix_silences_on_its_external_output_contributes_nothing_to_the_chase() {
    let heard = vec![vec![0xB0, 64, 0], vec![0xC0, 9], vec![0xB0, 1, 90]];
    let alone = vec![vec![0xC0, 3], vec![0xB0, 1, 20]];
    assert_eq!(silenced_case(|_, _, _| {}), heard, "both heard: the later writes");
    // Its own mute (release-valued controllers included: no pedal-up).
    assert_eq!(silenced_case(|s, _, b| s.track_mut(b).unwrap().mixer.mute = true), alone);
    // Another track's solo.
    assert_eq!(silenced_case(|s, a, _| s.track_mut(a).unwrap().mixer.solo = true), alone);
    // A muted group around it (#818).
    assert_eq!(
        silenced_case(|s, _, b| {
            let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
            s.track_mut(g).unwrap().mixer.mute = true;
            s.track_mut(b).unwrap().folder = Some(g);
        }),
        alone
    );
    // A muted VCA it is assigned to.
    assert_eq!(
        silenced_case(|s, _, b| {
            let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
            s.track_mut(v).unwrap().mixer.mute = true;
            s.track_mut(b).unwrap().mixer.vca = Some(v.0);
        }),
        alone
    );
    // The same VCA inactive: it controls nothing (ADR 0058 decision 6, amended 2026-12-14).
    assert_eq!(
        silenced_case(|s, _, b| {
            let v = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, None);
            let vca = s.track_mut(v).unwrap();
            vca.mixer.mute = true;
            vca.inactive = true;
            s.track_mut(b).unwrap().mixer.vca = Some(v.0);
        }),
        heard
    );
    // A group's Mute lane, read at the jump's position; muted elsewhere only, it silences nothing here.
    for (points, want) in [([(0, 0.0), (BEAT, 1.0), (3 * BEAT, 0.0)], &alone), ([(0, 1.0), (BEAT, 0.0), (3 * BEAT, 1.0)], &heard)] {
        let got = silenced_case(|s, _, b| {
            let g = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
            s.track_mut(g).unwrap().automation.push(crate::fader_tests::lane(AutoParam::Mute, &points));
            s.track_mut(b).unwrap().folder = Some(g);
        });
        assert_eq!(&got, want, "{points:?}");
        let own = silenced_case(|s, _, b| s.track_mut(b).unwrap().automation.push(crate::fader_tests::lane(AutoParam::Mute, &points)));
        assert_eq!(&own, want, "its own lane, {points:?}");
    }
    // An inactive track's solo solos nothing.
    assert_eq!(
        silenced_case(|s, _, _| {
            let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
            let tr = s.track_mut(t).unwrap();
            tr.mixer.solo = true;
            tr.inactive = true;
        }),
        heard
    );
}

#[test]
fn a_latch_jump_chases_the_port_of_the_track_that_jumped() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    let b = ext_track(&mut s, "B");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Program, 1)]);
    add_clip(&mut s, b, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Program, 2), ctrl(4 * 960, 0, CtrlKind::Program, 4)]);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, 2 * BEAT);
    assert_eq!(ext_block(&mut chase, &s, &mut [], 2 * BEAT), [(a, vec![0xC0, 1]), (b, vec![0xC0, 2])]);
    assert!(!chase.pending());
    // A recording latch made track B's events jump to beat 6: its port alone is chased there.
    chase.start_track(s.track(b).unwrap(), 6 * BEAT);
    assert_eq!(ext_block(&mut chase, &s, &mut [], 6 * BEAT), [(b, vec![0xC0, 4])]);
}

/// A recording latch's jump should chase its port like a locate: only the channels where a track
/// playing there has controller history start pending. Track A (channel 1) holds 20,000 controller
/// writes before the position, so the port's reading spans blocks; track B (channel 2, same port)
/// writes nothing. After the latch block channel 2 should not be held up (its notes play), while
/// channel 1 waits on the reading. Today the latch marks every channel of the port pending.
#[test]
#[ignore = "documented 0.8.0 limitation: a recording latch's jump holds up every channel of its port while a reading spans blocks (known issue chase-latch-jump-whole-port; later chase work)"]
fn a_latch_jump_holds_up_only_the_channels_with_controller_history() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "Synth");
    let b = ext_track_on(&mut s, "Synth", MidiOutChannel::Channel(1));
    add_clip(&mut s, a, 0, 16 * BEAT, (0..20_000).map(|k| ctrl(k % 3_000, 0, CtrlKind::Cc(74), (k % 128) as i32)).collect());
    add_clip(&mut s, b, 0, 16 * BEAT, Vec::new());
    let key = port_key(&s.track(a).unwrap().midi_output).unwrap();
    let mut chase = ExternalChase::new();
    chase.start_track(s.track(a).unwrap(), 6 * BEAT);
    let first = ext_block(&mut chase, &s, &mut [], 6 * BEAT);
    assert!(first.is_empty(), "the reading spans blocks: {first:?}");
    assert!(chase.continuing(key, 0), "channel 1 waits on the reading");
    assert!(!chase.continuing(key, 1), "channel 2, with nothing written, is not held up");
}

#[test]
fn on_a_track_holding_cursors_a_kind_written_since_the_jump_is_left_to_playback() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Program, 3), ctrl(10, 0, CtrlKind::Cc(7), 1), ctrl(1924, 0, CtrlKind::Cc(7), 2)]);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, 2 * BEAT);
    let mut own = [(a, MidiOwnership::for_chase_tests(true, 0))];
    assert_eq!(ext_block(&mut chase, &s, &mut own, 2 * BEAT), [(a, vec![0xC0, 3])]);
    chase.start(&s, Jump::Locate, 2 * BEAT);
    let mut own = [(a, MidiOwnership::for_chase_tests(false, 0))];
    assert_eq!(ext_block(&mut chase, &s, &mut own, 2 * BEAT), [(a, vec![0xC0, 3]), (a, vec![0xB0, 7, 1])]);
}

#[test]
fn a_chase_restarted_after_a_re_anchor_with_cursors_held_still_sends_what_was_written_before_the_new_position() {
    let mut s = Session { tempo: transit_time::TempoMap::new(100.0, 4, 4).unwrap(), ..Session::default() };
    let a = ext_track(&mut s, "A");
    add_clip(
        &mut s,
        a,
        0,
        2_000_000,
        vec![ctrl(0, 0, CtrlKind::Program, 5), ctrl(30 * 960, 0, CtrlKind::Cc(7), 1), ctrl(35 * 960, 0, CtrlKind::Cc(7), 2)],
    );
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, 960_000);
    chase.restart(1_152_000);
    let mut own = [(a, MidiOwnership::for_chase_tests(true, 0))];
    assert_eq!(ext_block(&mut chase, &s, &mut own, 1_152_000), [(a, vec![0xC0, 5]), (a, vec![0xB0, 7, 2])]);
}

#[test]
fn a_samples_timebase_tracks_chase_reads_its_events_at_its_time_offset() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(960, 0, CtrlKind::Program, 1), ctrl(5 * 960, 0, CtrlKind::Program, 2)]);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, 4 * BEAT);
    let mut own = [(a, MidiOwnership::for_chase_tests(false, 2 * BEAT))];
    assert_eq!(ext_block(&mut chase, &s, &mut own, 4 * BEAT), [(a, vec![0xC0, 2])]);
}

#[test]
fn ports_beyond_the_cap_are_not_chased_and_are_counted() {
    let mut s = Session::default();
    for p in 0..=CHASE_PORTS {
        let t = ext_track(&mut s, &format!("P{p}"));
        add_clip(&mut s, t, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Program, 1)]);
    }
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, BEAT);
    assert_eq!(chase.ports_not_chased(), 1);
    // 64 ports' reading spreads over a few blocks (the per-block budget).
    let mut sent = Vec::new();
    let mut pos = BEAT;
    while chase.pending() {
        sent.extend(ext_block(&mut chase, &s, &mut [], pos));
        pos += 512;
    }
    assert_eq!(sent.len(), CHASE_PORTS, "one program on each of the first 64 ports");
    assert!(!sent.iter().any(|(t, _)| *t == s.tracks.last().unwrap().id), "not the 65th port");
}

#[test]
fn a_program_on_the_landing_sample_gets_the_bank_in_force_before_it_and_leaves_the_program_to_playback() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(
        &mut s,
        a,
        0,
        16 * BEAT,
        vec![ctrl(0, 0, CtrlKind::Cc(0), 1), ctrl(0, 0, CtrlKind::Program, 10), ctrl(4 * 960, 0, CtrlKind::Program, 3)],
    );
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, 4 * BEAT);
    let mut offered = 0;
    let mut taken = Vec::new();
    chase.block(&s, &mut ExternalOwnership::for_chase_tests(&mut []), 4 * BEAT, 512, |t, _, r| {
        offered += 1;
        // Refused once: offered again in the same block, before the block's own program.
        let take = offered > 1;
        if take {
            expand(t, r, &mut taken);
        }
        take
    });
    assert_eq!(offered, 2, "refused once, offered again");
    assert_eq!(messages(taken), [vec![0xB0, 0, 1]], "the bank alone; the program is the block's");
    assert!(!chase.pending());
}

#[test]
fn a_kind_playback_sends_is_not_chased_after_it_and_a_program_cancels_the_group() {
    // 300 controllers' worth is more than one block's allowance; playback sends CC 90 and a program
    // before the continuation reaches them.
    let mut s = Session::default();
    let a = ext_track_on(&mut s, "A", MidiOutChannel::AsRecorded);
    let mut ctrls = vec![ctrl(0, 0, CtrlKind::Cc(0), 1), ctrl(0, 0, CtrlKind::Program, 2)];
    for channel in 0..16u8 {
        for cc in [1u8, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 90] {
            ctrls.push(ctrl(0, channel, CtrlKind::Cc(cc), 5));
        }
    }
    ctrls.push(ctrl(0, 15, CtrlKind::Program, 4));
    add_clip(&mut s, a, 0, 16 * BEAT, ctrls);
    let key = port_key(&s.track(a).unwrap().midi_output).unwrap();
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, BEAT);
    let first = messages(ext_block(&mut chase, &s, &mut [], BEAT));
    assert_eq!(first.len(), CHASE_PER_BLOCK, "one block's allowance");
    assert!(chase.pending());
    chase.played(key, &[0xBF, 90, 9]);
    chase.played(key, &[0xC0, 6]);
    let rest = messages(ext_block(&mut chase, &s, &mut [], BEAT + 512));
    assert!(!chase.pending());
    assert!(!rest.contains(&vec![0xBF, 90, 5]), "CC 90 on channel 16 went from playback");
    assert!(rest.contains(&vec![0xBE, 90, 5]), "channel 15's did not");
    let all: Vec<Vec<u8>> = first.iter().chain(&rest).cloned().collect();
    assert_eq!(all.len(), 16 * 19 + 3 - 1, "every write once, but the cancelled CC 90");
    assert_eq!(all.iter().filter(|m| m[0] & 0xF0 == 0xC0).count(), 2, "both programs went in the first block");
}

#[test]
fn a_channel_is_continuing_only_while_its_own_restoration_waits_for_a_later_block() {
    // Fifteen channels of 19 controllers (285 messages) and a program alone on channel 16: one
    // block's allowance sends channel 16's program and part of the controllers. Channel 16 has
    // nothing left (its notes may go); the others do, until the continuation has sent theirs.
    let mut s = Session::default();
    let a = ext_track_on(&mut s, "A", MidiOutChannel::AsRecorded);
    let mut ctrls = vec![ctrl(0, 15, CtrlKind::Program, 4)];
    for channel in 0..15u8 {
        for cc in [1u8, 2, 3, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 90] {
            ctrls.push(ctrl(0, channel, CtrlKind::Cc(cc), 5));
        }
    }
    add_clip(&mut s, a, 0, 16 * BEAT, ctrls);
    let key = port_key(&s.track(a).unwrap().midi_output).unwrap();
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, BEAT);
    assert!((0..16).all(|c| chase.continuing(key, c)), "before its first turn every channel waits");
    let first = messages(ext_block(&mut chase, &s, &mut [], BEAT));
    assert_eq!(first.len(), CHASE_PER_BLOCK);
    assert!(!chase.continuing(key, 15), "channel 16's program went out");
    assert!((0..15).all(|c| chase.continuing(key, c)));
    assert!(!chase.continuing(key.wrapping_add(1), 0), "another port has no chase");
    let _ = ext_block(&mut chase, &s, &mut [], BEAT + 512);
    assert!(!chase.pending());
    assert!((0..16).all(|c| !chase.continuing(key, c)));
}

#[test]
fn a_chase_pushes_at_most_the_allowance_per_block_and_never_splits_a_group() {
    // Sixteen channels of pedals and patches: 4 pedals each, then a three-message group each.
    let mut s = Session::default();
    let a = ext_track_on(&mut s, "A", MidiOutChannel::AsRecorded);
    let mut ctrls = Vec::new();
    for channel in 0..16u8 {
        for cc in [64u8, 66, 67, 69] {
            ctrls.push(ctrl(0, channel, CtrlKind::Cc(cc), 127));
        }
        ctrls.extend([ctrl(0, channel, CtrlKind::Cc(0), 1), ctrl(0, channel, CtrlKind::Cc(32), 2), ctrl(0, channel, CtrlKind::Program, 3)]);
        for cc in 1..20u8 {
            ctrls.push(ctrl(0, channel, CtrlKind::Cc(cc), 9));
        }
    }
    add_clip(&mut s, a, 0, 16 * BEAT, ctrls);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, BEAT);
    let mut blocks = Vec::new();
    while chase.pending() {
        let mut sizes = Vec::new();
        chase.block(&s, &mut ExternalOwnership::for_chase_tests(&mut []), BEAT, 512, |_, _, r| {
            sizes.push(match r {
                Restore::Message(_) => 1,
                Restore::Patch { group, .. } => group.sends(None).iter().flatten().count(),
            });
            true
        });
        blocks.push(sizes.iter().sum::<usize>());
    }
    assert!(blocks.iter().all(|&n| n <= CHASE_PER_BLOCK), "{blocks:?}");
    assert_eq!(blocks.iter().sum::<usize>(), 16 * (4 + 3 + 18), "every write once (CC 6 is not chased)");
    assert!(blocks.len() > 1, "{blocks:?}");
}

#[test]
fn retire_ends_a_pending_chase() {
    let mut s = Session::default();
    let a = ext_track(&mut s, "A");
    add_clip(&mut s, a, 0, 16 * BEAT, vec![ctrl(0, 0, CtrlKind::Program, 1)]);
    let mut chase = ExternalChase::new();
    chase.start(&s, Jump::Locate, BEAT);
    chase.retire();
    assert!(!chase.pending());
    assert!(ext_block(&mut chase, &s, &mut [], BEAT).is_empty());
}

// The group rule on its own: what of a bank and program group goes, by place.

/// What the destination was last sent: CC 0, CC 32, program, and the bank latched when that program
/// went out (`None`: nothing).
fn sent_patch(bank: [Option<u8>; 2], program: Option<u8>, at: [Option<u8>; 2]) -> BankProgramSent {
    let v = |b: Option<u8>| b.map_or(UNSENT, i16::from);
    BankProgramSent([v(bank[0]), v(bank[1]), v(program), v(at[0]), v(at[1])])
}

#[test]
fn a_group_goes_whole_at_a_start_or_a_locate() {
    let g = BankProgram { selecting: [Some(1), None], program: Some(5), latch: [Some(3), None] };
    assert_eq!(g.sends(None), [Some(1), None, Some(5), Some(3), None]);
    let g = BankProgram { selecting: [Some(1), None], program: Some(5), latch: [Some(1), Some(2)] };
    assert_eq!(g.sends(None), [Some(1), None, Some(5), None, Some(2)]);
    let g = BankProgram { latch: [Some(4), Some(3)], ..BankProgram::default() };
    assert_eq!(g.sends(None), [None, None, None, Some(4), Some(3)]);
    assert_eq!(BankProgram::default().sends(None), [None; 5]);
}

#[test]
fn a_wrap_reloads_the_patch_when_the_program_or_its_selecting_bank_differs() {
    let g = BankProgram { selecting: [Some(0), None], program: Some(5), latch: [Some(0), None] };
    let whole = [Some(0), None, Some(5), None, None];
    assert_eq!(g.sends(Some(&sent_patch([Some(0), None], Some(6), [Some(0), None]))), whole);
    assert_eq!(g.sends(Some(&sent_patch([Some(0), None], Some(5), [Some(1), None]))), whole);
    assert_eq!(g.sends(Some(&sent_patch([Some(0), None], Some(5), [None, None]))), whole);
    assert_eq!(g.sends(Some(&BankProgramSent::default())), whole);
}

#[test]
fn a_wrap_sends_only_the_latch_that_differs_when_the_patch_matches() {
    let g = BankProgram { selecting: [Some(0), None], program: Some(5), latch: [Some(1), None] };
    assert_eq!(g.sends(Some(&sent_patch([Some(2), None], Some(5), [Some(0), None]))), [None, None, None, Some(1), None]);
    assert_eq!(g.sends(Some(&sent_patch([Some(1), None], Some(5), [Some(0), None]))), [None; 5]);
    let g = BankProgram { selecting: [Some(0), None], program: Some(5), latch: [Some(0), None] };
    assert_eq!(g.sends(Some(&sent_patch([Some(0), Some(9)], Some(5), [Some(0), Some(9)]))), [None; 5]);
    let g = BankProgram { latch: [Some(4), Some(3)], ..BankProgram::default() };
    assert_eq!(g.sends(Some(&sent_patch([Some(4), Some(2)], None, [None, None]))), [None, None, None, None, Some(3)]);
}
