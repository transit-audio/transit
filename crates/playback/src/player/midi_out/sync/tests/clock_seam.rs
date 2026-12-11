//! ADR 0066 sections 4 and 6 in the sender: a tempo plan adopted exactly at the loop end (the
//! callback wraps there under the new plan and publishes a Wrap record naming it, no Tempo record),
//! and a Tempo record that arrives while a start is unsent (the start keeps the crossing it chose).
//! The fixture of `tests.rs`: 48 kHz, every record, time and outcome injected.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::clock::{at, clocked};
use super::clock_late::receive_pattern;
use super::clock_review::{receive, run_stamped};
use super::*;

/// How far ahead of its presentation a record is observed (the output latency).
const LATENCY: u64 = 10_000_000;

fn map(bpm: f64) -> Arc<TempoMap> {
    Arc::new(TempoMap::new(bpm, 4, 4).unwrap())
}

/// Section 4's seam with section 6's wrap rule, in both modes: a four-bar loop at 120 BPM played
/// from its start (frame 48 000); a tempo plan (60 BPM, the loop retimed to its four bars) adopted
/// exactly at the loop end, where the callback wraps under the new plan and publishes a Wrap record
/// naming it with the new loop (no Tempo record). The old lap's crossings 0 to 383 all go on its
/// grid, the wrap happens once, and the new lap's crossings go on the new map's grid from the wrap:
/// a pattern receiver counts on through it with nothing lost, a song receiver counts each Clock as
/// the crossing it is; no fault. Base: holds (guard; the seam rule is the first pass's). Control:
/// the Wrap record scheduled under the old plan's map (its run timed at 120 BPM), which puts the
/// new lap's crossings off the 60 BPM grid.
#[test]
fn a_tempo_edit_adopted_exactly_at_the_loop_end_wraps_once_and_loses_no_crossing() {
    let (old_loop, new_loop) = (Range::new(0, 384_000), Range::new(0, 768_000));
    let wrap = 48_000 + 384_000;
    for song in [false, true] {
        let what = if song { "Song" } else { "Pattern" };
        let mut rig = Rig::new(PortConfig { song_position: song, ..clocked() });
        rig.map = map(120.0);
        rig.feed(looped(record(0, AppliedKind::Start, 0, true, 48_000), old_loop), H0);
        let observed = host(wrap) - LATENCY;
        let mut stamped = run_stamped(&mut rig.sender, H0, observed);
        rig.map = map(60.0);
        rig.feed(looped(record(1, AppliedKind::Wrap, 0, true, wrap), new_loop), observed);
        stamped.extend(run_stamped(&mut rig.sender, observed, at(wrap + 400_000)));
        assert_eq!(rig.sender.counts(0).faults, 0, "{what}: no fault");
        let wires: Vec<Wire> = stamped.iter().map(|(_, w)| *w).collect();
        let stops = wires.iter().filter(|w| w.message == Message::Stop).count();
        assert_eq!(stops, usize::from(song), "{what}: one wrap (a Song restart's Stop, nothing in Pattern)");
        // The deadline of crossing k of the old lap and of the new one.
        let old = |k: i64| at(48_000 + 1_000 * k as u64);
        let new = |k: i64| at(wrap + 2_000 * k as u64);
        if song {
            let counted = receive(&wires);
            assert!(counted.len() > 500, "{what}: {} counted", counted.len());
            for &(q, d) in &counted {
                let want = if d < at(wrap) { old(q) } else { new(q) };
                assert_eq!(d, want, "{what}: song position {q} counted at {d}");
            }
            let stop = stamped.iter().position(|(_, w)| w.message == Message::Stop).unwrap();
            let last = stamped[..stop].iter().rfind(|(_, w)| w.message == Message::Clock).unwrap();
            assert_eq!(last.1.deadline_ns, old(383), "{what}: the old lap ends on its last crossing");
        } else {
            let counted = receive_pattern(&wires);
            assert!(counted.len() > 500, "{what}: {} counted", counted.len());
            for &(n, d) in &counted {
                let want = if n < 384 { old(n) } else { new(n - 384) };
                assert_eq!(d, want, "{what}: the {n}th Clock");
            }
        }
    }
}

/// Section 6, "An unsent start": a Tempo record that arrives while a start is unsent replans it
/// from the Tempo record's anchor keeping the crossing it chose: a Pattern start keeps its bar line
/// (crossing 96), a Song start keeps its sixteenth (the Song Position it would have sent with no
/// tempo change). The start is played from position 6001 at frame 48 000 at 120 BPM; the tempo
/// becomes 60 BPM at frame 51 000 (position 9001, re-anchored to 18 002), before either start's
/// first byte. Every Clock the receiver counts is the crossing it counts it as, on the 60 BPM grid
/// from the Tempo record; no fault. Base failure: none since the first pass (it built the replan;
/// the Song start's old-map deadline rule is the second pass's). Control: the unsent start replanned
/// from its record's old-map sample under the new map (crossing 96 then lands at sample 96 000 under
/// 60 BPM, off the bar line, and the Song Position names another sixteenth than the first Clock).
#[test]
fn a_tempo_record_while_a_start_is_unsent_keeps_the_starts_crossing() {
    let (edit, moved) = (51_000u64, 18_002i64);
    // Crossing k's deadline on the 60 BPM grid from the Tempo record.
    let grid = |k: i64| at(edit + u64::try_from(2_000 * k - moved).unwrap());
    let play = |song: bool, tempo: bool| {
        let mut rig = Rig::new(PortConfig { song_position: song, ..clocked() });
        rig.map = map(120.0);
        rig.feed(record(0, AppliedKind::Start, 6_001, true, 48_000), H0);
        let observed = host(edit) - LATENCY;
        let mut stamped = run_stamped(&mut rig.sender, H0, observed);
        assert!(!stamped.iter().any(|(_, w)| matches!(w.message, Message::Start | Message::Continue)), "the start is unsent at the record");
        if tempo {
            rig.map = map(60.0);
            rig.feed(record(1, AppliedKind::Tempo, moved, true, edit), observed);
        }
        stamped.extend(run_stamped(&mut rig.sender, observed, at(edit + 600_000)));
        assert_eq!(rig.sender.counts(0).faults, 0, "song {song}, tempo {tempo}: no fault");
        stamped.into_iter().map(|(_, w)| w).collect::<Vec<Wire>>()
    };
    // Pattern: the Start, then crossing 96 (the bar line) as the receiver's first Clock.
    let wires = play(false, true);
    assert_eq!(wires.iter().filter(|w| w.message == Message::Start).count(), 1);
    let counted = receive_pattern(&wires);
    assert!(counted.len() > 100, "{} counted", counted.len());
    for &(n, d) in &counted {
        assert_eq!(d, grid(96 + n), "Pattern: the {n}th Clock is crossing {} on the new grid", 96 + n);
    }
    // Song: the same Song Position as with no tempo change, and every Clock on its crossing.
    let spp = |wires: &[Wire]| wires.iter().find_map(|w| if let Message::SongPosition(n) = w.message { Some(n) } else { None });
    let (plain, edited) = (play(true, false), play(true, true));
    assert_eq!(spp(&edited), spp(&plain), "Song: the start keeps its sixteenth");
    let counted = receive(&edited);
    assert!(counted.len() > 100, "{} counted", counted.len());
    for &(q, d) in &counted {
        assert_eq!(d, grid(q), "Song: song position {q} counted at {d}");
    }
}
