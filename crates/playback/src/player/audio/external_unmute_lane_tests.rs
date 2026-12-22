//! A hardware track silenced by a Mute lane and heard again (#818, #888): the state it missed goes out
//! before its next note wherever the lane opens, inside a block too, and a lane and a button pressed
//! at the same samples leave the same bytes at the same frames.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::unmute_rule_tests::long_history;
use super::unmute_tests::*;
use super::*;
use transit_midi::{CtrlKind, Note};
use transit_model::{ClipContent, MidiOutChannel, TrackId};

/// The spans (from, to) over which a track is muted, in samples.
type Spans<'a> = &'a [(i64, i64)];

/// What mutes, by a button or a lane: the hardware track, its group, its VCA, its group's VCA.
fn holders(on: On) -> [(&'static str, TrackId); 4] {
    [("its own", on.hardware), ("its group's", on.group), ("its VCA's", on.vca), ("its group's VCA's", on.group_vca)]
}

/// How a holder is muted over its spans.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    /// The button, pressed and released in an edit at each edge.
    Button,
    /// The Mute lane; blocks end at each edge, as they do where an edit is adopted.
    Lane,
    /// The Mute lane, the blocks running on over the edges.
    LaneInsideBlocks,
}

/// The stretches `s` is played in from `start` to `until`: where each ends, and its session.
fn stretches(s: &Session, holders: &[(TrackId, Spans<'_>)], by: By, start: i64, until: i64) -> Vec<(i64, Session)> {
    let mut lanes = s.clone();
    if by != By::Button {
        holders.iter().for_each(|&(t, spans)| mute_lane(&mut lanes, t, spans));
    }
    if by == By::LaneInsideBlocks {
        return vec![(until, lanes)];
    }
    let mut edges: Vec<i64> = holders.iter().flat_map(|(_, spans)| spans.iter().flat_map(|&(a, b)| [a, b])).chain([start, until]).collect();
    edges.retain(|e| (start..=until).contains(e));
    edges.sort_unstable();
    edges.dedup();
    edges
        .windows(2)
        .map(|w| {
            let mut now = lanes.clone();
            if by == By::Button {
                holders.iter().for_each(|&(t, spans)| mute(&mut now, t, spans.iter().any(|&(a, b)| (a..b).contains(&w[0]))));
            }
            (w[1], now)
        })
        .collect()
}

/// Everything the audio side hands to the output from `start` to `until`: each event with its kind,
/// bytes and instant. No block allocates.
fn pushed(s: &Session, holders: &[(TrackId, Spans<'_>)], by: By, frames: usize, start: i64, until: i64) -> Vec<OutEvent> {
    let (out, mut rx) = crate::player::midi_out::test_ring(4096);
    let mut external = External::new(out);
    let (mut got, mut pos) = (Vec::new(), start);
    for (plan, (to, session)) in (1..).zip(stretches(s, holders, by, start, until)) {
        while pos < to {
            let frames = frames.min(usize::try_from(to - pos).unwrap());
            let block = Block {
                playing: true,
                position: pos,
                frames,
                host_ns: Some(H0 + pos as u64 * NS),
                delay_ns: 0,
                ns_per_frame: NS as f64,
                plan: PlanGeneration::from_raw(plan),
            };
            let ((), allocs) = transit_rt::testing::measure(|| external.block(&session, block));
            assert!(allocs.is_zero(), "{by:?}, at {pos}: {allocs:?}");
            got.extend(std::iter::from_fn(|| rx.pop().ok()));
            pos += frames as i64;
        }
    }
    got
}

/// [`pushed`], through the output to the port.
fn played(s: &Session, holders: &[(TrackId, Spans<'_>)], by: By, frames: usize, start: i64, until: i64) -> Rig {
    let mut rig = Rig::new(s.clone(), frames);
    rig.pos = start;
    for (to, session) in stretches(s, holders, by, start, until) {
        rig.edit(|s| *s = session);
        rig.play(to);
    }
    rig.received();
    rig
}

/// A note held from before the silence, one that starts in it and sounds past it (it stays silent), and
/// one on the opening's own sample.
fn around(opens: i64) -> Vec<Note> {
    vec![note(48, 0, 10, 6 * BAR_T), note(50, 0, 2 * BAR_T + 960, 3 * BAR_T), note(62, 0, opens, 240)]
}

/// Gives `t`'s clip more controller writes than two blocks' reading.
fn long(s: &mut Session, t: TrackId) {
    let clip = s.track_mut(t).unwrap().playlist_mut().unwrap().clips.get_mut(0).unwrap();
    let ClipContent::Midi { sequence } = &mut clip.content else { panic!("a MIDI clip") };
    sequence.ctrls.splice(5..5, long_history(0));
}

fn place(received: &[Vec<u8>], message: &[u8]) -> usize {
    received.iter().position(|m| m[..] == *message).unwrap_or_else(|| panic!("{message:x?} is missing: {received:x?}"))
}

/// Muted by a lane from bar 2 to bar 4, which opens on a block's edge or inside a block: the program,
/// bank and controllers written at bar 3 stay back while it is muted, and are on the wire before the
/// first note after it, one on the opening's own sample.
#[test]
fn a_mute_lane_that_opens_puts_the_state_before_the_first_note() {
    for (opens, on_an_edge) in [(3 * BAR_T, true), (3 * BAR_T + 7, false)] {
        for frames in [96, 256, 500] {
            let at = opens * TICK;
            assert_eq!(at % frames as i64 == 0, on_an_edge);
            let (s, on) = sequences(around(opens));
            for (whose, t) in holders(on) {
                let what = format!("{whose} lane, opens at tick {opens}, blocks of {frames}");
                let mut muted = s.clone();
                mute_lane(&mut muted, t, &[(BAR, at)]);
                let mut rig = Rig::new(muted, frames);
                rig.play(at - at % frames as i64);
                let before = rig.received();
                assert!(!before.iter().any(|m| m[..] == [0xC0, 9] || m[..] == [0xB0, 74, 33]), "{what}: nothing of bar 3 goes while muted");
                rig.play(4 * BAR + BAR / 4);
                let all = rig.received();
                let (program, controller, first) = (place(&all, &[0xC0, 9]), place(&all, &[0xB0, 74, 33]), place(&all, &[0x90, 62, 100]));
                assert!(program < first && controller < first, "{what}: {:x?}", &all[before.len()..]);
                let got = attacks(&all, 0);
                assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [60, 48, 62, 64], "{what}: note 50 began while muted");
                got[2..].iter().for_each(|a| from_bar_3(&a.1));
                assert_eq!(rig.wire.withheld(), 0, "{what}");
            }
        }
    }
}

/// The lane and the button, muted over the same samples: the output gets the same events for the same
/// frames, and the port the same bytes at the same instants, whoever's Mute it is; and the same events
/// and bytes with the lane's edges inside blocks.
#[test]
fn a_mute_lane_and_the_button_with_the_same_edges_send_the_same_bytes_at_the_same_frames() {
    let opens = 3 * BAR_T + 7;
    let (s, on) = sequences(around(opens));
    let spans = [(BAR + 333, opens * TICK), (3 * BAR + BAR / 2, 4 * BAR - 1)];
    for frames in [97, 512] {
        for (whose, t) in holders(on) {
            let what = format!("{whose} Mute, blocks of {frames}");
            let holders = [(t, &spans[..])];
            let events = |by| pushed(&s, &holders, by, frames, 0, 7 * BAR);
            let button = events(By::Button);
            assert!(button.iter().any(|e| matches!(e.kind, Kind::RestorePatch { .. })), "{what}: the button's release restores the patch");
            assert_eq!(events(By::Lane), button, "{what}: the lane");
            assert_eq!(events(By::LaneInsideBlocks), button, "{what}: the lane inside blocks");
            let wire = |by| played(&s, &holders, by, frames, 0, 7 * BAR).wire;
            let button = wire(By::Button);
            assert_eq!(wire(By::Lane).log(), button.log(), "{what}: the port");
            assert_eq!(wire(By::LaneInsideBlocks).received(), button.received(), "{what}: the port, inside blocks");
        }
    }
}

/// Two tracks on one port and channel open at once. The first has a history longer than two blocks'
/// reading and is silent again a block later, the second plays on: by a lane as by the button, the
/// second one gets its own patch, not the one of the track that is silent.
#[test]
fn a_track_a_lane_silences_while_its_ports_state_is_read_leaves_its_neighbor_its_own_patch() {
    let (mut s, on) = sequences(Vec::new());
    long(&mut s, on.hardware);
    let notes = (0..16).map(|k| note(70 + k, 0, 3 * BAR_T + i64::from(k) * 240, 200)).collect();
    let b = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), vec![ctrl(BAR_T + 3_000, 0, CtrlKind::Program, 3)], notes);
    let opens = 3 * BAR;
    let both = [(on.hardware, &[(BAR + BAR / 2, opens), (opens + 512, 8 * BAR)][..]), (b, &[(BAR + BAR / 2, opens)][..])];
    // From bar 2, so the long history is read, not played.
    let run = |by| played(&s, &both, by, 512, BAR, 4 * BAR);
    let button = run(By::Button);
    for by in [By::Button, By::Lane] {
        let rig = run(by);
        let got = attacks(&rig.wire.received(), 0);
        assert!(got.len() >= 13, "{by:?}: only notes at the start are withheld: {}", got.len());
        let patches: Vec<_> = got.iter().map(|g| (g.0, g.1.program)).collect();
        assert!(patches.iter().all(|&(key, program)| key >= 70 && program == Some(3)), "{by:?}: {patches:?}");
        assert_eq!(rig.wire.log(), button.wire.log(), "{by:?}");
    }
}

/// A lane that toggles in every block, at the blocks' edges and inside them: each value the track
/// missed goes once, what the port already has never, and as with the button.
#[test]
fn a_mute_lane_that_toggles_every_block_sends_only_what_the_port_does_not_have() {
    let toggles = |from: i64| -> Vec<(i64, i64)> { (0..40).map(|k| (from + (2 * k + 1) * 512, from + (2 * k + 2) * 512)).collect() };
    let missed = [&[0xC0, 9][..], &[0xE0, 0, 0], &[0xB0, 1, 90], &[0xD0, 40], &[0xB0, 74, 33]];
    for (inside, history) in [(0, false), (200, false), (0, true), (200, true)] {
        let what = format!("{inside} samples inside, long history {history}");
        let (mut s, on) = sequences(Vec::new());
        if history {
            long(&mut s, on.hardware);
        }
        // Nothing is written from bar 4 on: the port has everything.
        let from = 3 * BAR + inside;
        let idle = [(on.hardware, &toggles(from)[..])];
        let still = played(&s, &[], By::Button, 512, BAR, 4 * BAR - 512).wire.received();
        let toggled = played(&s, &idle, By::LaneInsideBlocks, 512, BAR, 4 * BAR - 512).wire.received();
        assert_eq!(toggled, still, "{what}: nothing was missed, so nothing goes");
        // Muted over bar 3's writes first: each goes once, before the note at bar 5.
        let spans = [vec![(BAR + BAR / 2, from)], toggles(from)].concat();
        let silent = [(on.hardware, &spans[..])];
        let run = |by| played(&s, &silent, by, 512, BAR, 4 * BAR + BAR / 4).wire;
        let all = run(By::LaneInsideBlocks).received();
        let restored = &all[place(&all, &[0xC0, 9])..];
        for m in missed {
            assert_eq!(restored.iter().filter(|x| x[..] == *m).count(), 1, "{what}: {m:x?} once: {restored:x?}");
        }
        let got = attacks(&all, 0);
        assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [64], "{what}");
        from_bar_3(&got[0].1);
        assert_eq!(run(By::Lane).log(), run(By::Button).log(), "{what}: as the button");
    }
}

/// Muted for 100 samples over the start of a note: the note stays silent, by the lane as by the button,
/// and the next one plays.
#[test]
fn a_note_that_starts_in_a_short_silence_stays_silent() {
    let (s, on) = sequences(vec![note(62, 0, BAR_T, 480), note(65, 0, BAR_T + 240, 480)]);
    let holders = [(on.group, &[(BAR, BAR + 100)][..])];
    for by in [By::Button, By::Lane, By::LaneInsideBlocks] {
        let got = pushed(&s, &holders, by, 512, 0, 2 * BAR);
        let starts: Vec<_> = got.iter().filter(|e| e.kind == Kind::Message && e.bytes[0] == 0x90).map(|e| (e.at_ns, e.bytes[1])).collect();
        assert_eq!(starts, [(H0, 60), (H0 + (BAR + 240 * TICK) as u64 * NS, 65)], "{by:?}");
    }
}
