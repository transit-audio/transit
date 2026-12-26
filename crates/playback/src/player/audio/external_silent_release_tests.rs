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
#[ignore = "#818: a half pedal that was never a full press gets no 0 in a silence"]
fn a_half_pedal_that_was_never_a_full_press_goes_up_in_the_silence() {
    for pedal in PEDALS {
        for start in [0.0, 1.25] {
            let mut s = Session::default();
            let a = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), vec![cc(1.0, 0, pedal, 40), cc(2.0, 0, pedal, 0)], Vec::new());
            let mut rig = Rig::new(s, 512);
            rig.pos = at(start);
            rig.play(at(1.5));
            assert_eq!(values(&mut rig, pedal), [40], "pedal {pedal}, from beat {start}: heard");
            rig.edit(|s| mute(s, a, true));
            rig.play(at(4.0));
            assert_eq!(values(&mut rig, pedal), [40, 0], "pedal {pedal}, from beat {start}: up in the silence");
        }
    }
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
