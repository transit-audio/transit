//! The rules of a hardware track that becomes heard while playing (#888), beyond the causes
//! (`external_unmute_tests`): which notes start again, what is not sent twice, what the tracks
//! beside it on its port and channel notice, an opening inside a block, and the bounds.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_tests::*;
use super::*;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_model::{ChannelFormat, MidiOutChannel, TrackId, TrackKind};

const CH1: MidiOutChannel = MidiOutChannel::Channel(0);

fn program(tick: i64, value: i32) -> CtrlEvent {
    ctrl(tick, 0, CtrlKind::Program, value)
}

/// More controller writes than two blocks' reading, over the first bar, on `channel`.
pub(super) fn long_history(channel: u8) -> Vec<CtrlEvent> {
    (0..20_000).map(|k| ctrl(k % 3_000, channel, CtrlKind::Cc(74), (k % 128) as i32)).collect()
}

fn count(received: &[Vec<u8>], message: &[u8]) -> usize {
    received.iter().filter(|m| m[..] == *message).count()
}

/// Unmuted at bar 4. Note 48 started before the mute and was never released: it goes on, neither
/// ended nor struck again, and ends once. Note 50's onset came while the track was silent: it stays
/// silent, and the unmute sends the state alone.
#[test]
fn a_note_started_in_the_silent_span_stays_silent_at_the_unmute_and_a_held_one_goes_on() {
    let (s, on) = sequences(vec![note(48, 0, 10, 5 * BAR_T), note(50, 0, 2 * BAR_T + 960, 3 * BAR_T)]);
    let mut rig = Rig::new(s, 512);
    rig.play(BAR);
    rig.edit(|s| mute(s, on.hardware, true));
    rig.play(3 * BAR);
    let before = rig.received().len();
    rig.edit(|s| mute(s, on.hardware, false));
    rig.play(3 * BAR + 512);
    let at_unmute = rig.received()[before..].to_vec();
    assert!(!at_unmute.is_empty() && at_unmute.iter().all(|m| m[0] & 0xE0 != 0x80), "the state, and no note: {at_unmute:?}");
    rig.play(6 * BAR);
    let all = rig.received();
    let got = attacks(&all, 0);
    assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [60, 48, 64]);
    from_bar_3(&got[2].1);
    assert!(all.iter().all(|m| m[0] & 0xE0 != 0x80 || m[1] != 50), "nothing is sent for note 50");
    for key in [48, 60, 64] {
        assert_eq!(all.iter().filter(|m| m[0] == 0x80 && m[1] == key).count(), 1, "note {key} ends once");
    }
}

/// Nothing was written in the silent span: the port has everything, so the unmute sends nothing.
#[test]
fn an_unmute_sends_nothing_the_port_already_has() {
    let (s, on) = sequences(Vec::new());
    let mut rig = Rig::new(s, 512);
    rig.play(2 * BAR + BAR / 2);
    let before = rig.received();
    rig.edit(|s| mute(s, on.hardware, true));
    rig.play(3 * BAR);
    rig.edit(|s| mute(s, on.hardware, false));
    rig.play(4 * BAR - 512);
    assert_eq!(rig.received(), before);
}

/// Muted and unmuted at every block: each missed value goes once, and nothing piles up. With more
/// history than a block reads, each unmute starts the reading over; the first one left alone ends.
#[test]
fn toggling_a_mute_every_block_sends_each_value_once() {
    for long in [false, true] {
        let (mut s, on) = sequences(Vec::new());
        if long {
            let clip = s.track_mut(on.hardware).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
            let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
            sequence.ctrls.splice(5..5, long_history(0));
        }
        let mut rig = Rig::new(s, 512);
        // From bar 2, so the long history is read, not played.
        rig.pos = BAR;
        rig.play(BAR + BAR / 2);
        rig.edit(|s| mute(s, on.hardware, true));
        rig.play(3 * BAR);
        let before = rig.received().len();
        // Opened at even places, silenced at odd ones; the last leaves it open.
        for k in 0..81 {
            rig.edit(|s| mute(s, on.hardware, k % 2 == 1));
            rig.play(3 * BAR + (k + 1) * 512);
        }
        rig.play(4 * BAR + BAR / 4);
        let all = rig.received();
        for m in [&[0xC0, 9][..], &[0xE0, 0, 0], &[0xB0, 1, 90], &[0xD0, 40], &[0xB0, 74, 33]] {
            assert_eq!(count(&all[before..], m), 1, "long {long}: {m:x?} once: {:x?}", &all[before..]);
        }
        let got = attacks(&all, 0);
        assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [64], "long {long}");
        from_bar_3(&got[0].1);
    }
}

/// Opened for two blocks and silenced again while its long history is still being read: nothing of a
/// silent track goes to the port, where another track may play the same channel. By an edit (its
/// Mute), and by position with no edit (its Mute lane).
#[test]
fn a_track_silenced_again_before_its_state_is_read_sends_nothing() {
    for by_position in [false, true] {
        let (mut s, on) = sequences(Vec::new());
        let clip = s.track_mut(on.hardware).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
        let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
        sequence.ctrls.splice(5..5, long_history(0));
        let opened = 3 * BAR..3 * BAR + 1024;
        let spans = [(BAR + BAR / 2, opened.start), (opened.end, 8 * BAR)];
        if by_position {
            mute_lane(&mut s, on.hardware, &spans);
        }
        let set = |rig: &mut Rig, silent: bool| {
            if !by_position {
                rig.edit(|s| mute(s, on.hardware, silent));
            }
        };
        let mut rig = Rig::new(s, 512);
        rig.pos = BAR;
        rig.play(BAR + BAR / 2);
        set(&mut rig, true);
        rig.play(opened.start);
        let before = rig.received();
        set(&mut rig, false);
        rig.play(opened.end);
        assert!(rig.external.chase.pending(), "still being read");
        set(&mut rig, true);
        rig.play(opened.end + 512);
        assert!(!rig.external.chase.pending(), "nothing left to read for (by position {by_position})");
        rig.play(4 * BAR);
        assert_eq!(rig.received(), before, "by position {by_position}");
    }
}

/// The edit that opens the track also changes what it plays: the state is the edited clip's.
#[test]
fn an_unmute_adopted_with_an_edit_restores_the_edited_clips_state() {
    let (s, on) = sequences(Vec::new());
    let mut rig = Rig::new(s, 512);
    rig.play(BAR);
    rig.edit(|s| mute(s, on.hardware, true));
    rig.play(3 * BAR);
    rig.edit(|s| {
        mute(s, on.hardware, false);
        let clip = s.track_mut(on.hardware).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
        let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
        sequence.ctrls.iter_mut().filter(|c| c.kind == CtrlKind::Program && c.value == 9).for_each(|c| c.value = 77);
    });
    rig.play(4 * BAR + BAR / 4);
    let got = attacks(&rig.received(), 0);
    assert_eq!((got[1].0, got[1].1.program), (64, Some(77)));
}

/// A track activated while playing was silent until then: it gets its state too.
#[test]
fn a_track_activated_while_playing_gets_its_state() {
    let (mut s, on) = sequences(Vec::new());
    let full = Rig::new(s.clone(), 512);
    s.track_mut(on.hardware).unwrap().inactive = true;
    let mut rig = Rig { s, ..full };
    rig.pos = 3 * BAR;
    rig.play(3 * BAR + BAR / 2);
    rig.edit(|s| s.track_mut(on.hardware).unwrap().inactive = false);
    rig.play(4 * BAR + BAR / 4);
    let got = attacks(&rig.received(), 0);
    assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [64]);
    from_bar_3(&got[0].1);
}

/// What the port got on zero-based `channel`, with the host time of the pass that sent it.
fn timed(rig: &mut Rig, channel: u8) -> Vec<(u64, Vec<u8>)> {
    rig.received();
    rig.wire.log().into_iter().filter(|(_, m)| m[0] & 0x0F == channel).collect()
}

/// The track of the sequences beside a second one, `b` of `on_port` on zero-based `channel` with its
/// own patch and a note every beat, played from bar 2; the first is muted there and, with `unmute`,
/// heard from bar 4 on. The bytes and times on `channel`.
fn beside(on_port: &str, channel: u8, long: bool, unmute: bool) -> Vec<(u64, Vec<u8>)> {
    let (mut s, on) = sequences(Vec::new());
    if long {
        let clip = s.track_mut(on.hardware).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
        let transit_model::ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
        sequence.ctrls.splice(5..5, long_history(0));
    }
    let notes = (0..20).map(|k| note(70 + k as u8, channel, k * 960, 900)).collect();
    let ctrls = vec![ctrl(0, channel, CtrlKind::Program, 3), ctrl(0, channel, CtrlKind::Cc(1), 20)];
    let b = add_track(&mut s, &port(on_port), MidiOutChannel::Channel(channel), ctrls, notes);
    let mut rig = Rig::new(s, 512);
    if on_port != "Synth" {
        let synth = port("Synth");
        let other = rig.wire.add_port(on_port);
        rig.wire.route(&[(on.hardware.0, synth, CH1), (b.0, other, MidiOutChannel::Channel(channel))]);
    }
    rig.pos = BAR;
    rig.edit(|s| mute(s, on.hardware, true));
    rig.play(3 * BAR);
    if unmute {
        rig.edit(|s| mute(s, on.hardware, false));
    }
    rig.play(5 * BAR);
    timed(&mut rig, channel)
}

/// Another channel of the port, and another port: byte for byte and at the same times what goes out
/// when the first track stays muted, however long the first track's state takes to read.
#[test]
fn an_unmute_leaves_other_channels_and_other_ports_alone() {
    for long in [false, true] {
        for on_port in ["Synth", "Drums"] {
            let want = beside(on_port, 3, long, false);
            assert!(want.len() > 32, "track b plays");
            assert_eq!(beside(on_port, 3, long, true), want, "{on_port}, long {long}");
        }
    }
}

/// A second track on the same port and channel: no note of it is withheld, ended or moved, also while
/// the opened track's state is still being read. The channel holds one patch, so from the unmute on
/// the second track plays on the later write of the two, as it would had the first never been muted.
#[test]
fn a_track_sharing_the_channel_keeps_every_note_and_its_time() {
    let notes = |log: &[(u64, Vec<u8>)]| -> Vec<(u64, Vec<u8>)> {
        log.iter().filter(|(_, m)| m[0] & 0xE0 == 0x80 && m[1] >= 70).cloned().collect::<Vec<_>>()
    };
    for long in [false, true] {
        let (muted, opened) = (beside("Synth", 0, long, false), beside("Synth", 0, long, true));
        assert_eq!(notes(&muted).len(), 32, "sixteen notes, each with its off");
        assert_eq!(notes(&opened), notes(&muted), "long {long}");
        // Everything that goes out with the first track muted goes out in the same order at the same
        // times; what comes on top is that track's own state, each value once, and then its note.
        let mut rest = muted.iter().peekable();
        let extra: Vec<&Vec<u8>> = opened.iter().filter(|m| rest.next_if_eq(m).is_none()).map(|(_, m)| m).collect();
        assert!(rest.next().is_none(), "long {long}: nothing of b is missing, changed or moved");
        let (own_notes, state): (Vec<&Vec<u8>>, Vec<&Vec<u8>>) = extra.iter().partition(|m| m[0] & 0xE0 == 0x80);
        assert!(own_notes.iter().all(|m| m[1] == 64) && own_notes.len() == 2, "long {long}: {own_notes:?}");
        assert_eq!(extra[..state.len()], state[..], "long {long}: the state before the note");
        let kinds: std::collections::BTreeSet<_> = state.iter().map(|m| (m[0], if m[0] == 0xB0 { m[1] } else { 0 })).collect();
        assert_eq!(kinds.len(), state.len(), "long {long}: each value once: {state:?}");
        let bytes: Vec<Vec<u8>> = opened.into_iter().map(|(_, m)| m).collect();
        let patch = |key: u8| attacks(&bytes, 0).into_iter().find(|a| a.0 == key).unwrap().1.program;
        // Notes 81 and 83 are the last beat of bar 3 and the second of bar 4.
        assert_eq!((patch(81), patch(83)), (Some(3), Some(9)), "long {long}: b's patch, then the opened track's");
    }
}

/// A wheel the player moved by hand on another channel of the port is not reset by an unmute, on a
/// track that keeps its recorded channels too: only the channels its clips write are restored.
#[test]
fn an_unmute_on_recorded_channels_restores_only_the_channels_its_clips_write() {
    let mut s = Session::default();
    let synth = port("Synth");
    let a = add_track(&mut s, &synth, MidiOutChannel::AsRecorded, vec![program(0, 5), program(2 * BAR_T, 9)], vec![note(60, 0, 4 * BAR_T, 480)]);
    let b = add_track(&mut s, &synth, MidiOutChannel::AsRecorded, vec![ctrl(0, 1, CtrlKind::Cc(1), 20)], vec![note(62, 1, 4 * BAR_T, 480)]);
    let mut rig = Rig::new(s, 512);
    rig.play(BAR);
    rig.edit(|s| mute(s, a, true));
    rig.play(3 * BAR);
    let _ = rig.external.out.push(OutEvent { track: b.0, at_ns: H0 + rig.rendered * NS, bytes: [0xB1, 1, 99], len: 3, ..OutEvent::default() });
    rig.edit(|s| mute(s, a, false));
    rig.play(5 * BAR);
    let all = rig.received();
    assert_eq!(attacks(&all, 0)[0].1.program, Some(9));
    assert_eq!(attacks(&all, 1)[0].1.cc[1], Some(99), "the hand's value stays: {all:x?}");
}

/// Silence that ends inside a block (a Mute lane's, #818): the note on the very sample
/// where it ends plays, on the state written during the silence; two tracks of one port open at
/// different samples of one block, each on its own state; at every block size.
#[test]
fn an_opening_inside_a_block_restores_the_state_before_the_note_on_its_own_sample() {
    // Ticks: silent from 100; A opens at 210, B at 215, both inside one block of 512 samples.
    let track = |s: &mut Session, channel: u8, opens: i64| {
        let ctrls = vec![
            ctrl(0, channel, CtrlKind::Program, 5),
            ctrl(opens - 1, channel, CtrlKind::Program, 9),
            ctrl(opens - 1, channel, CtrlKind::Cc(1), 90),
        ];
        let notes = vec![note(60, channel, 0, 50), note(61, channel, 150, 10), note(64, channel, opens, 10)];
        add_track(s, &port("Synth"), MidiOutChannel::Channel(channel), ctrls, notes)
    };
    let mut s = Session::default();
    let (a, b) = (track(&mut s, 0, 210), track(&mut s, 1, 215));
    mute_lane(&mut s, a, &[(100 * TICK, 210 * TICK)]);
    mute_lane(&mut s, b, &[(100 * TICK, 215 * TICK)]);
    for block in [1, 32, 97, 512, 1024] {
        let mut rig = Rig::new(s.clone(), block);
        rig.play(400 * TICK);
        let all = rig.received();
        for channel in [0, 1] {
            let got = attacks(&all, channel);
            assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [60, 64], "block {block}, channel {channel}");
            assert_eq!((got[1].1.program, got[1].1.cc[1]), (Some(9), Some(90)), "block {block}, channel {channel}");
        }
    }
}

/// More openings in one block than it is cut at: whatever plays, plays on its state.
#[test]
fn more_openings_in_a_block_than_it_is_cut_at_never_play_a_note_on_the_wrong_state() {
    // 9 whole blocks of 1024 samples, each cut 7 times, so at least 3 openings of each play.
    // Silent for 1 tick of every 2; in each silence another program, in each opening a note.
    let ctrls = (0..200).map(|k| program(2 * k, k as i32 % 100)).collect();
    let notes = (0..200).map(|k| note((k % 100) as u8, 0, 2 * k + 1, 1)).collect();
    let mut s = Session::default();
    let a = add_track(&mut s, &port("Synth"), CH1, ctrls, notes);
    mute_lane(&mut s, a, &(0..200).map(|k| (2 * k * TICK, (2 * k + 1) * TICK)).collect::<Vec<_>>());
    let mut rig = Rig::new(s, 1024);
    rig.play(400 * TICK);
    let got = attacks(&rig.received(), 0);
    assert!(got.len() >= 27, "the openings a block is cut at play: {}", got.len());
    let mut last = None;
    for (key, d) in got {
        assert_eq!(d.program, Some(key), "note {key} on its own program (after {last:?})");
        last = Some(key);
    }
}

/// Two ports of sixteen channels, a hardware track on each, all inside one group; each with a patch
/// at bar 1, another at bar 3 with `writes` more controller values, and a note at the unmute's sample
/// (bar 4) and one at bar 5.
fn full_rig(writes: usize) -> (Session, TrackId, TrackId) {
    let mut s = Session::default();
    let group = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Group"));
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Other"));
    for k in 0..32usize {
        let c = (k % 16) as u8;
        let mut ctrls = vec![ctrl(0, c, CtrlKind::Program, 1), ctrl(2 * BAR_T, c, CtrlKind::Program, 40 + k as i32)];
        ctrls.extend((0..writes).map(|w| ctrl(2 * BAR_T + 1 + (w % 900) as i64, c, CtrlKind::Cc([1, 7, 10, 74][w % 4]), (w % 128) as i32)));
        let notes = vec![note(60, c, 3 * BAR_T, 480), note(64, c, 4 * BAR_T, 480)];
        let t = add_track(&mut s, &port(if k < 16 { "Synth" } else { "Drums" }), MidiOutChannel::Channel(c), ctrls, notes);
        s.track_mut(t).unwrap().folder = Some(group);
    }
    (s, group, other)
}

/// Thirty-two hardware tracks opened at once, by the group's Mute and by a Solo released: in every
/// block at most the chase's allowance goes and nothing allocates; a note goes behind its whole state
/// or is withheld and reported; with a usual amount of state none is withheld.
#[test]
fn a_group_of_32_opened_at_once_stays_within_the_bounds_and_every_note_has_its_state() {
    for (writes, solo) in [(4, false), (4, true), (2_000, false), (2_000, true)] {
        let (heard, group, other) = full_rig(writes);
        let mut silent = heard.clone();
        if solo {
            silent.track_mut(other).unwrap().mixer.solo = true;
        } else {
            mute(&mut silent, group, true);
        }
        let (out, mut rx) = crate::player::midi_out::test_ring(4096);
        let mut external = External::new(out);
        let mut pushed: Vec<(i64, OutEvent)> = Vec::new();
        let mut pos = BAR;
        while pos < 4 * BAR + BAR / 4 {
            let (session, plan) = if pos < 3 * BAR { (&silent, 1) } else { (&heard, 2) };
            let block = Block {
                playing: true,
                position: pos,
                frames: 512,
                host_ns: Some(H0 + pos as u64 * NS),
                delay_ns: 0,
                ns_per_frame: NS as f64,
                plan: PlanGeneration::from_raw(plan),
            };
            let ((), allocs) = transit_rt::testing::measure(|| external.block(session, block));
            assert!(allocs.is_zero(), "{writes} writes, solo {solo}, at {pos}: {allocs:?}");
            pushed.extend(std::iter::from_fn(|| rx.pop().ok()).map(|e| (pos, e)));
            pos += 512;
        }
        let cost = |e: &OutEvent| match e.kind {
            Kind::Restore { .. } => 1,
            Kind::RestorePatch { group, .. } => group.sends(None).iter().flatten().count(),
            _ => 0,
        };
        let mut per_block = std::collections::BTreeMap::<i64, usize>::new();
        for (at, e) in &pushed {
            *per_block.entry(*at).or_default() += cost(e);
        }
        assert!(per_block.values().all(|&n| n <= transit_mix::CHASE_PER_BLOCK), "{per_block:?}");
        assert_eq!(per_block.values().sum::<usize>(), 32 * 5, "a program and four values a track, once each");
        let mut withheld = 0;
        for t in heard.tracks.iter().filter(|t| t.kind == TrackKind::Midi) {
            let of: Vec<&OutEvent> = pushed.iter().map(|(_, e)| e).filter(|e| e.track == t.id.0).collect();
            let last = of.iter().rposition(|e| cost(e) > 0).unwrap();
            for (key, must_play) in [(60, writes == 4), (64, true)] {
                let on = of.iter().position(|e| e.kind == Kind::Message && e.bytes[0] & 0xF0 == 0x90 && e.bytes[1] == key);
                let held = of.iter().filter(|e| matches!(e.kind, Kind::Withheld { .. }) && e.bytes[1] == key).count();
                assert_eq!(usize::from(on.is_some()) + held, 1, "note {key} plays or is reported");
                assert!(on.is_none_or(|on| on > last), "note {key} behind its state");
                assert!(on.is_some() || !must_play, "{writes} writes: note {key} plays");
                withheld += held;
            }
        }
        assert_eq!(withheld > 0, writes > 4, "only a state that spans blocks holds a note back ({withheld})");
    }
}

/// The real plans and their ownership of the clips, with 0, 1, 2, 4 and 8 render workers: what leaves
/// for the port is the same. What this proves is narrow: the output path takes its events and its
/// ownership from the plan the engine holds, and running, adopting and rendering with workers does not
/// change them from one block to the next. It does not run the output path while strips are away on
/// workers: as in the callback, it runs on this thread before the block's strips are handed out, and
/// it shares nothing with them. In two alignments of the blocks: one begins on the unmute, where every
/// track has a note, so both notes of each play; or the unmute is adopted 128 samples after that note
/// began, so it was silent then and stays silent, and only the later one plays.
#[test]
fn the_unmutes_output_is_the_same_at_every_render_worker_count() {
    use transit_mix::{Adoption, DeviceGeneration, InstanceSpec, MixEngine, PlanCompiler, PlanLimits, RenderTarget};
    const FRAMES: usize = 512;
    let (heard, group, _) = full_rig(4);
    let mut silent = heard.clone();
    mute(&mut silent, group, true);
    let run = |start: i64, workers: usize| {
        let target = RenderTarget { device: DeviceGeneration(1), sample_rate: 48_000, max_block: FRAMES as u32, out_channels: 0, in_channels: 0 };
        let mut mix = MixEngine::realtime(target);
        MixEngine::force_serial(false);
        // Every strip is waited for: no block of this test ends by the clock.
        mix.set_strip_deadline(Some(std::time::Duration::from_secs(60)));
        assert_eq!(mix.start_render_workers_with(64, workers), workers);
        let mut compiler = PlanCompiler::new(target, PlanLimits::default());
        let mut maker =
            |spec: &InstanceSpec, _: transit_mix::SlotGen| transit_mix::create_instance(&spec.id, spec.state.as_deref(), 48_000.0, FRAMES, spec.ch);
        let (out, mut rx) = crate::player::midi_out::test_ring(4096);
        let mut external = External::new(out);
        let mut buffers = vec![vec![0.0f32; FRAMES]; 2];
        let mut got = Vec::new();
        let mut pos = start;
        for (plan, session, until) in [(1, &silent, 3 * BAR), (2, &heard, 4 * BAR + BAR / 4)] {
            let mut env =
                compiler.compile(std::sync::Arc::new(session.clone()), compiler.active(), PlanGeneration::from_raw(plan), &mut maker).unwrap();
            // Bounded: a worker that never returns fails the test at the shared stall bound.
            transit_rt::testing::stall::until("the render workers settle", || mix.render_workers_settled());
            assert_eq!(mix.adopt_plan(&mut env), Adoption::Adopted);
            compiler.reclaim(env);
            while pos < until {
                let block = Block {
                    playing: true,
                    position: pos,
                    frames: FRAMES,
                    host_ns: Some(H0 + pos as u64 * NS),
                    delay_ns: 0,
                    ns_per_frame: NS as f64,
                    plan: PlanGeneration::from_raw(plan),
                };
                let (s, mut own) = mix.external_midi();
                external.block_owned(s, &mut own, block);
                got.extend(std::iter::from_fn(|| rx.pop().ok()));
                mix.render_active(pos, FRAMES, &mut buffers);
                pos += FRAMES as i64;
            }
        }
        got
    };
    for (case, start, adopted, notes) in
        [("the unmute on the note's sample", BAR, 3 * BAR, 64), ("the unmute 128 samples after the note began", 2 * BAR + BAR / 2, 3 * BAR + 128, 32)]
    {
        assert_eq!(
            (3 * BAR - start + FRAMES as i64 - 1) / FRAMES as i64 * FRAMES as i64 + start,
            adopted,
            "{case}: the first block of the unmuted plan"
        );
        let serial = run(start, 0);
        assert_eq!(serial.iter().filter(|e| e.kind == Kind::Message && e.bytes[0] & 0xF0 == 0x90).count(), notes, "{case}: every track's notes");
        assert_eq!(serial.iter().filter(|e| matches!(e.kind, Kind::RestorePatch { .. })).count(), 32, "{case}: every track's patch");
        for workers in [1, 2, 4, 8] {
            assert_eq!(run(start, workers), serial, "{case}: {workers} workers");
        }
    }
}

/// The port has the program already, and nothing else is written on the track's channel: it is not sent
/// again at an unmute, also when that comes while a locate's chase is still reading what another
/// channel is owed (that channel's track has the long history).
#[test]
#[ignore = "#888: an unmute during a locate's chase sends an unchanged program again"]
fn an_unmute_during_a_locates_reading_does_not_send_an_unchanged_program_again() {
    for locate in [false, true] {
        let mut s = Session::default();
        let synth = port("Synth");
        let a = add_track(&mut s, &synth, CH1, vec![program(0, 9)], Vec::new());
        add_track(&mut s, &synth, MidiOutChannel::Channel(1), long_history(1), Vec::new());
        let mut rig = Rig::new(s, 512);
        rig.pos = BAR;
        rig.play(2 * BAR);
        assert_eq!(count(&rig.received(), &[0xC0, 9]), 1, "Play sends it");
        rig.edit(|s| mute(s, a, true));
        rig.play(2 * BAR + 512);
        if locate {
            rig.pos = 3 * BAR;
        }
        rig.play(rig.pos + 512);
        assert_eq!(rig.external.chase.pending(), locate, "the locate's state is still being read");
        rig.edit(|s| mute(s, a, false));
        rig.play(4 * BAR);
        assert!(!rig.external.chase.pending());
        assert_eq!(count(&rig.received(), &[0xC0, 9]), 1, "locate {locate}: the port has the program already");
    }
}

/// Two tracks on one channel: the first wrote bank 1/2 and a program, the second changes the program
/// alone just after the first is unmuted. The second's program selects from the bank in force, as it
/// does when the first was never muted, however long the first one's history takes to read.
#[test]
#[ignore = "#888: a neighbor's program sent while the state is still read cancels the restored bank"]
fn a_neighbors_program_at_an_unmute_selects_from_the_restored_bank() {
    for (long, silenced) in [(true, false), (false, true), (true, true)] {
        let mut s = Session::default();
        let synth = port("Synth");
        let mut ctrls = vec![ctrl(0, 0, CtrlKind::Cc(0), 1), ctrl(0, 0, CtrlKind::Cc(32), 2), program(0, 9)];
        if long {
            ctrls.extend(long_history(0));
        }
        let a = add_track(&mut s, &synth, CH1, ctrls, Vec::new());
        // 250 and 500 samples after the unmute: the block of the unmute.
        add_track(&mut s, &synth, CH1, vec![program(2 * BAR_T + 10, 40)], vec![note(70, 0, 2 * BAR_T + 20, 480)]);
        mute(&mut s, a, silenced);
        let mut rig = Rig::new(s, 512);
        rig.pos = BAR;
        rig.play(2 * BAR);
        rig.edit(|s| mute(s, a, false));
        rig.play(3 * BAR);
        let got: Vec<_> = attacks(&rig.received(), 0).into_iter().map(|(key, d)| (key, d.program, d.bank)).collect();
        assert_eq!(got, [(70, Some(40), [Some(1), Some(2)])], "long history {long}, unmuted just before {silenced}: program and its bank");
    }
}
