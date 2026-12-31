//! What a silent hardware track's clips still end (#818): only what the track itself put on the wire.
//! Two tracks play one port and channel; a pedal-up whose press the silence kept, or an all notes off,
//! would end what the other one holds.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_tests::*;
use super::*;
use transit_midi::{CtrlEvent, CtrlKind};
use transit_model::{MidiOutChannel, TrackId};

const PEDALS: [u8; 4] = [64, 66, 67, 69];
const BEAT: i64 = 960;

/// What silences a track over a span of samples from the start: its button, or a lane.
#[derive(Clone, Copy, Debug)]
enum By {
    Button,
    Lane,
}

fn cc(beats: f64, channel: u8, number: u8, value: i32) -> CtrlEvent {
    ctrl((beats * BEAT as f64) as i64, channel, CtrlKind::Cc(number), value)
}

fn at(beats: f64) -> i64 {
    (beats * BEAT as f64) as i64 * TICK
}

/// Track `A`, recorded on channel 4, and `B`, both sent to channel 1 of one port.
fn two(a: Vec<CtrlEvent>, b: Vec<CtrlEvent>) -> (Session, TrackId, TrackId) {
    let mut s = Session::default();
    let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), a, Vec::new());
    let b = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), b, vec![note(60, 0, 3 * BEAT / 2, BEAT)]);
    (s, a, b)
}

/// The values controller `number` was sent, in order.
fn values(rig: &mut Rig, number: u8) -> Vec<u8> {
    rig.received().iter().filter(|m| m[..2] == [0xB0, number]).map(|m| m[2]).collect()
}

/// `A` is silent throughout and holds a pedal in its clip over beats 1 to 2; `B` holds the same one over
/// 1.5 to 3. What `A` does not press it does not lift.
#[test]
fn a_silent_tracks_pedal_does_not_lift_its_neighbors() {
    for pedal in PEDALS {
        for by in [By::Button, By::Lane] {
            for block in [97, 512] {
                let (mut s, a, _) = two(vec![cc(1.0, 3, pedal, 127), cc(2.0, 3, pedal, 0)], vec![cc(1.5, 0, pedal, 127), cc(3.0, 0, pedal, 0)]);
                match by {
                    By::Button => mute(&mut s, a, true),
                    By::Lane => mute_lane(&mut s, a, &[(0, 8 * BAR)]),
                }
                let mut rig = Rig::new(s, block);
                rig.play(at(2.5));
                assert_eq!(values(&mut rig, pedal), [127], "pedal {pedal}, {by:?}, blocks of {block}: B holds it");
                rig.play(at(4.0));
                assert_eq!(values(&mut rig, pedal), [127, 0], "pedal {pedal}, {by:?}, blocks of {block}");
            }
        }
    }
}

/// `B` is heard again on the sample `A`'s unsent pedal ends: the press `B` is owed there goes out.
#[test]
fn a_silent_tracks_pedal_up_does_not_cancel_the_pedal_a_neighbor_is_owed() {
    for pedal in PEDALS {
        let (mut s, a, b) = two(vec![cc(1.0, 3, pedal, 127), cc(2.0, 3, pedal, 0)], vec![cc(0.5, 0, pedal, 127), cc(3.0, 0, pedal, 0)]);
        mute(&mut s, a, true);
        mute(&mut s, b, true);
        let mut rig = Rig::new(s, 512);
        rig.play(at(2.0));
        assert_eq!(values(&mut rig, pedal), [0u8; 0], "pedal {pedal}: both silent");
        rig.edit(|s| mute(s, b, false));
        rig.play(at(2.5));
        assert_eq!(values(&mut rig, pedal), [127], "pedal {pedal}: restored for B");
        rig.play(at(4.0));
        assert_eq!(values(&mut rig, pedal), [127, 0], "pedal {pedal}");
    }
}

/// An all sound off, a reset of the controllers and an all notes off in a silent track's clip are not
/// sent: they would end the neighbor's notes and pedals. A heard track's are.
#[test]
fn a_silent_tracks_channel_mode_messages_are_not_sent() {
    for number in [120, 121, 123] {
        for (silent, by) in [(true, By::Button), (true, By::Lane), (false, By::Button)] {
            let (mut s, a, _) = two(vec![cc(2.0, 3, number, 0)], Vec::new());
            match by {
                By::Button => mute(&mut s, a, silent),
                By::Lane => mute_lane(&mut s, a, &[(0, 8 * BAR)]),
            }
            let mut rig = Rig::new(s, 512);
            rig.play(at(4.0));
            let want: &[u8] = if silent { &[] } else { &[0] };
            assert_eq!(values(&mut rig, number), want, "CC {number}, silent {silent}, {by:?}");
        }
    }
}

/// A pedal that went out before its track fell silent goes up at its own time in the silence: pressed by
/// the clip, or by the chase of a start behind the press.
#[test]
fn a_pedal_pressed_before_the_silence_goes_up_in_it() {
    for pedal in PEDALS {
        for start in [0.0, 1.25] {
            for by in [By::Button, By::Lane] {
                let (mut s, a, _) = two(vec![cc(1.0, 3, pedal, 127), cc(2.0, 3, pedal, 0)], Vec::new());
                if let By::Lane = by {
                    mute_lane(&mut s, a, &[(at(1.5), 8 * BAR)]);
                }
                let mut rig = Rig::new(s, 512);
                rig.pos = at(start);
                rig.play(at(1.5));
                assert_eq!(values(&mut rig, pedal), [127], "pedal {pedal}, from beat {start}, {by:?}");
                if let By::Button = by {
                    rig.edit(|s| mute(s, a, true));
                }
                rig.play(at(4.0));
                assert_eq!(values(&mut rig, pedal), [127, 0], "pedal {pedal}, from beat {start}, {by:?}");
            }
        }
    }
}

/// A pedal easing up as its track falls silent goes on to where its clip takes it: each value below 64
/// goes out until 0, for an instrument that half-pedals. One that never gets to 0 rests where it would
/// on a heard track.
#[test]
fn a_pedal_easing_up_as_its_track_falls_silent_goes_all_the_way() {
    for pedal in PEDALS {
        for ramp in [&[127, 100, 60, 30, 0][..], &[127, 100, 60, 30]] {
            for by in [By::Button, By::Lane] {
                let clip = (2..).zip(ramp).map(|(half, v)| cc(f64::from(half) / 2.0, 3, pedal, i32::from(*v))).collect();
                let (mut s, a, _) = two(clip, Vec::new());
                if let By::Lane = by {
                    mute_lane(&mut s, a, &[(at(1.75), 42 * BAR)]); // to past the end of the run
                }
                let mut rig = Rig::new(s, 512);
                rig.play(at(1.75));
                assert_eq!(values(&mut rig, pedal), [127, 100], "pedal {pedal}, {by:?}: heard");
                if let By::Button = by {
                    rig.edit(|s| mute(s, a, true));
                }
                rig.block = 8192;
                rig.play(41 * BAR); // past the clip's end
                assert_eq!(values(&mut rig, pedal), ramp, "pedal {pedal}, {by:?}: silent from 100 on");
            }
        }
    }
}

/// A wrap lifts what the track held; its pedal-up in the silent lap after it has nothing to lift.
#[test]
fn a_pedal_a_wrap_lifted_is_not_lifted_again_in_the_silence() {
    for pedal in PEDALS {
        let (s, a, _) = two(vec![cc(1.0, 3, pedal, 127), cc(2.0, 3, pedal, 0)], Vec::new());
        let mut rig = Rig::new(s, 512);
        rig.play(at(1.5));
        rig.edit(|s| mute(s, a, true));
        rig.wrap(0, at(1.5));
        rig.play(at(4.0));
        assert_eq!(values(&mut rig, pedal), [127, 0], "pedal {pedal}");
    }
}

/// One track on a channel of its own rests its pedal half way down (40) without pressing it past 64,
/// played by the clip or restored by a start behind it, and falls silent: the clip's 0 still goes out,
/// or a half-pedaling instrument stays part way down through the silence.
#[test]
fn a_half_pedal_that_was_never_a_full_press_goes_up_in_the_silence() {
    let mut wrong = Vec::new();
    for pedal in PEDALS {
        for start in [0.0, 1.25] {
            for by in [By::Button, By::Lane] {
                let mut s = Session::default();
                let clip = vec![cc(1.0, 0, pedal, 40), cc(2.0, 0, pedal, 0)];
                let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), clip, Vec::new());
                if let By::Lane = by {
                    mute_lane(&mut s, a, &[(at(1.5), 8 * BAR)]);
                }
                let mut rig = Rig::new(s, 512);
                rig.pos = at(start);
                rig.play(at(1.5));
                assert_eq!(values(&mut rig, pedal), [40], "pedal {pedal}, from beat {start}, {by:?}: heard");
                if let By::Button = by {
                    rig.edit(|s| mute(s, a, true));
                }
                rig.play(at(4.0));
                let sent = values(&mut rig, pedal);
                if sent != [40, 0] {
                    wrong.push((pedal, start, by, sent));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "not lifted in the silence, wanted [40, 0] (pedal, from beat, by, sent): {wrong:?}");
}

/// A half pedal the silence kept is not the track's to lift: its 0 does not go out, and the pedal a
/// neighbor holds on the channel stays down.
#[test]
fn a_half_pedal_kept_by_the_silence_lifts_nothing() {
    for pedal in PEDALS {
        for by in [By::Button, By::Lane] {
            let (mut s, a, _) = two(vec![cc(1.0, 3, pedal, 40), cc(2.0, 3, pedal, 0)], vec![cc(0.5, 0, pedal, 127), cc(3.0, 0, pedal, 0)]);
            match by {
                By::Button => mute(&mut s, a, true),
                By::Lane => mute_lane(&mut s, a, &[(0, 8 * BAR)]),
            }
            let mut rig = Rig::new(s, 512);
            rig.play(at(2.5));
            assert_eq!(values(&mut rig, pedal), [127], "pedal {pedal}, {by:?}: B holds it");
            rig.play(at(4.0));
            assert_eq!(values(&mut rig, pedal), [127, 0], "pedal {pedal}, {by:?}");
        }
    }
}

/// What comes between a pedal at rest and its clip's 0, both in the silence.
#[derive(Clone, Copy, Debug)]
enum Then {
    /// The loop wraps to the start.
    Wrap,
    /// A locate to this beat.
    Locate(f64),
    /// Stop, then Play from this beat.
    Restart(f64),
}

/// One track on a channel of its own rests `pedal` at 40, never pressed fully or eased up from 127,
/// and is muted at beat 1.5; `then` comes at 1.75, and the clip takes the pedal to 0 at beat 2. The
/// values it was sent, to beat 4.
fn resting(pedal: u8, first: i32, then: Then) -> Vec<u8> {
    let mut s = Session::default();
    let clip = vec![cc(1.0, 0, pedal, first), cc(1.25, 0, pedal, 40), cc(2.0, 0, pedal, 0)];
    let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), clip, Vec::new());
    let mut rig = Rig::new(s, 512);
    rig.play(at(1.5));
    rig.edit(|s| mute(s, a, true));
    rig.play(at(1.75));
    match then {
        Then::Wrap => rig.wrap(0, at(1.75)),
        Then::Locate(to) => rig.pos = at(to),
        Then::Restart(from) => {
            rig.stop();
            rig.pos = at(from);
        }
    }
    rig.play(at(4.0));
    values(&mut rig, pedal)
}

/// A half pedal still down after a wrap or a locate made in the silence goes up where the clip lifts
/// it: the jump lifted only what was pressed fully. A locate past the clip's 0 leaves it where it rests.
#[test]
fn a_half_pedal_goes_up_in_the_silence_after_a_jump() {
    let mut wrong = Vec::new();
    for pedal in PEDALS {
        for first in [40, 127] {
            for (then, up) in [(Then::Wrap, true), (Then::Locate(0.0), true), (Then::Locate(1.5), true), (Then::Locate(3.0), false)] {
                let sent = resting(pedal, first, then);
                if sent.last() != Some(if up { &0 } else { &40 }) {
                    wrong.push((pedal, first, then, sent));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "the pedal ends in the wrong place (pedal, first value, then, sent): {wrong:?}");
}

/// The same after Stop and Play: Stop lifts sustain itself, whose 0 is not sent again, and leaves the
/// other three where they rest.
#[test]
fn a_half_pedal_goes_up_in_the_silence_after_stop_and_play() {
    let mut wrong = Vec::new();
    for pedal in PEDALS {
        for first in [40, 127] {
            for from in [0.0, 1.75] {
                let sent = resting(pedal, first, Then::Restart(from));
                let zeros = sent.iter().filter(|v| **v == 0).count();
                if sent.last() != Some(&0) || zeros != 1 {
                    wrong.push((pedal, first, from, sent));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "not lifted once (pedal, first value, Play from beat, sent): {wrong:?}");
}

/// A track that rests a pedal half way is muted and goes to another port with a locate, or while
/// stopped: its clip's 0 belongs to the old port, and the pedal a neighbor holds at the new one stays
/// down.
#[test]
fn a_half_pedal_left_at_another_port_lifts_nothing_at_the_new_one() {
    for (pedal, stopped) in PEDALS.into_iter().flat_map(|p| [(p, false), (p, true)]) {
        let mut s = Session::default();
        let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), vec![cc(1.0, 0, pedal, 40), cc(2.0, 0, pedal, 0)], Vec::new());
        add_track(&mut s, &port("Drums"), MidiOutChannel::Channel(0), vec![cc(0.5, 0, pedal, 127), cc(3.0, 0, pedal, 0)], Vec::new());
        let mut rig = Rig::planned(s, 512);
        rig.wire.add_port("Drums");
        rig.wire.poll();
        rig.play(at(1.5));
        if stopped {
            rig.stop();
        }
        rig.edit(|s| {
            mute(s, a, true);
            s.track_mut(a).unwrap().midi_output = MidiOutput::External { port: port("Drums"), channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
        });
        rig.pos = at(1.25);
        rig.play(at(2.5));
        rig.received();
        let sent: Vec<u8> = rig.wire.received_on(&port("Drums")).iter().filter(|m| m[..2] == [0xB0, pedal]).map(|m| m[2]).collect();
        assert_eq!(sent.last(), Some(&127), "pedal {pedal}, stopped {stopped}: the neighbor holds it: {sent:?}");
    }
}

/// One track on a channel of its own rests `pedal` at 40 (never pressed fully, or eased up from 127) and
/// is muted. The clip's 0 at beat 2 is rendered and still waits at the output, 4 ms ahead or 10 ms by the
/// track's MIDI `offset`, when `drop` discards it; the clip then plays from beat 1.5 again. The
/// values before and after.
fn dropped(pedal: u8, first: i32, offset: bool, drop: impl Fn(&mut Rig)) -> (Vec<u8>, Vec<u8>) {
    let mut s = Session::default();
    let clip = vec![cc(1.0, 0, pedal, first), cc(1.25, 0, pedal, 40), cc(2.0, 0, pedal, 0)];
    let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), clip, Vec::new());
    if offset {
        s.track_mut(a).unwrap().midi_output = MidiOutput::External { port: port("Synth"), channel: MidiOutChannel::Channel(0), offset_ms: 10.0 };
    }
    let mut rig = Rig::planned(s, 512);
    rig.ahead = if offset { 0 } else { 4_096 };
    rig.play(at(1.5));
    rig.edit(|s| mute(s, a, true));
    rig.play(at(2.0));
    rig.play(at(2.0) + 512);
    let before: Vec<u8> = rig.wire.received().iter().filter(|m| m[..2] == [0xB0, pedal]).map(|m| m[2]).collect();
    drop(&mut rig);
    rig.pos = at(1.5);
    rig.play(at(5.0));
    (before, values(&mut rig, pedal))
}

/// Stop discards what still waits at the output. A 0 among it lifted nothing: the clip's 0 goes out in
/// the next lap. Sustain, which Stop lifts itself, is not lifted again.
#[test]
fn a_half_pedals_zero_that_stop_discards_goes_out_in_the_next_lap() {
    let mut wrong = Vec::new();
    for pedal in PEDALS {
        for (first, offset) in [(40, false), (127, false), (40, true), (127, true)] {
            let (before, sent) = dropped(pedal, first, offset, |rig| {
                if offset {
                    // 4 ms on, twice what the audio side allows for a late send.
                    let on = rig.pos + 4_096;
                    rig.play(on);
                }
                rig.stop();
            });
            assert_eq!(before, [first as u8, 40], "pedal {pedal}: the 0 waits as the transport stops");
            if sent != [first as u8, 40, 0] {
                wrong.push((pedal, first, offset, sent));
            }
        }
    }
    assert!(wrong.is_empty(), "not lifted once (pedal, first value, by offset, sent): {wrong:?}");
}

/// The same for a locate that takes back the last block, rendered ahead: the output discards that
/// block's messages at the jump.
#[test]
fn a_half_pedals_zero_that_a_locate_discards_goes_out_in_the_next_lap() {
    let mut wrong = Vec::new();
    for pedal in PEDALS {
        for (first, offset) in [(40, false), (127, false), (40, true), (127, true)] {
            let (before, sent) = dropped(pedal, first, offset, |rig| rig.rendered -= 512);
            assert_eq!(before, [first as u8, 40], "pedal {pedal}: the 0 waits as the locate is made");
            if sent != [first as u8, 40, 0] {
                wrong.push((pedal, first, offset, sent));
            }
        }
    }
    assert!(wrong.is_empty(), "not lifted once (pedal, first value, by offset, sent): {wrong:?}");
}

/// A 0 that went out before Stop ended the track's claim: after Play the silent clip's 0 is not sent
/// again, and the pedal a neighbor holds then stays down.
#[test]
fn a_half_pedal_lifted_before_stop_is_not_lifted_again() {
    for pedal in PEDALS {
        let clip = vec![cc(1.0, 3, pedal, 40), cc(2.0, 3, pedal, 0)];
        let (mut s, a, b) = two(clip, vec![cc(1.6, 0, pedal, 127), cc(3.0, 0, pedal, 0)]);
        mute(&mut s, b, true);
        let mut rig = Rig::new(s, 512);
        rig.ahead = 4_096;
        rig.play(at(1.5));
        rig.edit(|s| mute(s, a, true));
        rig.play(at(2.5));
        assert_eq!(values(&mut rig, pedal), [40, 0], "pedal {pedal}: lifted in the silence");
        rig.stop();
        let stopped = values(&mut rig, pedal).len();
        rig.edit(|s| mute(s, b, false));
        rig.pos = at(1.5);
        rig.play(at(2.5));
        assert_eq!(values(&mut rig, pedal)[stopped..], [127], "pedal {pedal}: the neighbor holds it");
    }
}

/// The same with a loop wrap between the 0 and Stop: at the wrap the 0 still waits and is kept, and the
/// Stop just after it discards it.
#[test]
fn a_half_pedals_zero_that_stop_discards_after_a_wrap_goes_out_in_the_next_lap() {
    for pedal in PEDALS {
        let (before, sent) = dropped(pedal, 40, false, |rig| {
            let end = rig.pos;
            rig.wrap(0, end);
            rig.play(512);
            rig.stop();
        });
        assert_eq!((before, sent), (vec![40, 40], vec![40, 40, 0]), "pedal {pedal}: lifted once");
    }
}

/// One track on a channel of its own rests `pedal` at 40; its clip then presses it, and that 127 still
/// waits at the output when Stop, or a locate that takes its block back, discards it. The track is then
/// muted. The pedal still rests where the 40 left it, so the clip's 0 goes out in the next lap.
#[test]
#[ignore = "#931: a press that Stop or a locate discarded counts as sent, so the clip's 0 is held back"]
fn a_half_pedal_whose_press_was_discarded_goes_up_in_the_silence() {
    let mut wrong = Vec::new();
    for (pedal, stop) in PEDALS.into_iter().flat_map(|p| [(p, true), (p, false)]) {
        let mut s = Session::default();
        let clip = vec![cc(1.0, 0, pedal, 40), cc(2.0, 0, pedal, 127), cc(3.0, 0, pedal, 0)];
        let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), clip, Vec::new());
        let mut rig = Rig::planned(s, 512);
        rig.ahead = 4_096;
        rig.play(at(2.0));
        rig.play(at(2.0) + 512);
        let before = rig.wire.received().iter().filter(|m| m[..2] == [0xB0, pedal]).count();
        assert_eq!(before, 1, "pedal {pedal}: only the 40 went out, the press waits");
        if stop {
            rig.stop();
        } else {
            rig.rendered -= 512;
        }
        rig.edit(|s| mute(s, a, true));
        rig.pos = at(1.5);
        rig.play(at(5.0));
        let sent = values(&mut rig, pedal);
        if sent != [40, 0] {
            wrong.push((pedal, stop, sent));
        }
    }
    assert!(wrong.is_empty(), "not lifted once (pedal, by Stop, sent): {wrong:?}");
}

/// One track on a channel of its own, heard throughout; its loop ends with the pedal down, fully (100)
/// or easing up (40), and the lap begins before the clip's first pedal event. The wrap lifts it.
#[test]
#[ignore = "#818: a pedal between 1 and 63 is not lifted at a loop wrap"]
fn a_wrap_lifts_a_pedal_that_is_easing_up() {
    for pedal in PEDALS {
        for last in [100, 40] {
            let mut s = Session::default();
            let ctrls = vec![cc(1.0, 0, pedal, 127), cc(2.0, 0, pedal, last), cc(3.0, 0, pedal, 0)];
            add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), ctrls, Vec::new());
            let mut rig = Rig::new(s, 512);
            rig.play(at(2.5));
            rig.wrap(0, at(2.5));
            rig.play(at(0.5));
            assert_eq!(values(&mut rig, pedal), [127, last as u8, 0], "pedal {pedal} at {last} at the loop's end: up in the next lap");
        }
    }
}

/// One armed track on a channel of its own. The player holds the pedal by hand from before the track is
/// muted; its clip holds the pedal over beats 1 to 2, in the silence. Heard for a moment meanwhile
/// (`opened`), the track sends nothing, for the port has the pedal down: the clip put no pedal on the
/// wire, and its pedal-up in the silence does not lift the player's.
#[test]
#[ignore = "#818: a restored press the output skipped still counts as the clip's own"]
fn a_silent_clip_does_not_lift_a_pedal_held_by_hand() {
    for opened in [false, true] {
        let mut s = Session::default();
        let ctrls = vec![cc(1.0, 0, 64, 127), cc(2.0, 0, 64, 0)];
        let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), ctrls, Vec::new());
        s.track_mut(a).unwrap().mixer.record_arm = true;
        let mut rig = Rig::planned(s, 512);
        let set = |rig: &mut Rig, silent: bool| {
            rig.edit(|s| mute(s, a, silent));
            let asked = crate::player::midi_out::Destination::of_session(&rig.s, rig.pos);
            rig.wire.request(asked);
        };
        rig.play(at(0.5));
        rig.wire.live(a.0, [0xB0, 64, 127]);
        rig.play(at(0.75));
        set(&mut rig, true);
        rig.play(at(1.25));
        set(&mut rig, !opened);
        rig.play(at(1.5));
        set(&mut rig, true);
        rig.play(at(1.75));
        assert_eq!(values(&mut rig, 64), [127], "opened {opened}: the player's press alone");
        rig.play(at(3.0));
        assert_eq!(values(&mut rig, 64), [127], "opened {opened}: the silent clip lifts nothing");
    }
}
