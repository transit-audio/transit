//! The boundary ownership of MIDI clip events (ADR 0066 section 3), driven directly: two sessions
//! (the second retimed to a new tempo as the engine's retime moves musical clips), ownership carried
//! from one to the other as an adoption does, cursors set by [`MidiOwnership::re_anchor`], and the
//! blocks walked by [`owned_events`] at several block sizes. Stepped positions and frames only.

use super::*;
use transit_midi::{CtrlEvent, Note, Sequence};
use transit_time::{TempoMap, to_samples};

/// The block sizes every case runs at (the record's).
const BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    On(u8),
    Off(u8),
    Cc(u8, u8, u8),
}

fn ev(e: ClipEvent) -> Ev {
    match e {
        ClipEvent::On(p, ..) => Ev::On(p),
        ClipEvent::Off(p, ..) => Ev::Off(p),
        ClipEvent::Control(m, ch) => Ev::Cc(m[1], m[2], ch),
    }
}

/// What a consumer got: the placed sample of each event (the block start for an owed one), its
/// render frame, and the event.
type Got = Vec<(Samples, u64, Ev)>;

fn note(pitch: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }
}

fn cc(tick: i64, cc: u8, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(cc), value }
}

/// An instrument track at `bpm` with one MIDI clip at `start` of `length` samples.
fn session(bpm: f64, start: Samples, length: Samples, seq: Sequence) -> (Session, TrackId) {
    let mut s = Session { tempo: TempoMap::new(bpm, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", start, length, seq));
    (s, t)
}

/// `s` at a new tempo, its musical clips moved as the engine's retime moves them (start and end
/// kept as musical positions; a time-locked clip stays where it is).
fn retimed(s: &Session, bpm: f64) -> Session {
    let mut n = s.clone();
    n.tempo = TempoMap::new(bpm, 4, 4).unwrap();
    let sr = s.sample_rate;
    let at = |x: Samples| to_samples(n.tempo.ticks_f_to_samples_f(s.tempo.samples_f_to_ticks_f(x as f64, sr), sr));
    for t in n.tracks.iter_mut() {
        for c in t.playlist_mut().map(|p| &mut p.clips).into_iter().flatten() {
            if c.time_locked {
                continue;
            }
            let (start, end) = (at(c.start), at(c.end()));
            c.looping = c.looping.map(|l| ClipLoop { start: at(c.start + l.start) - start, end: at(c.start + l.end) - start });
            c.start = start;
            c.length = end - start;
        }
    }
    n
}

/// The exact position R' a re-anchor converts `r` to (rule 1.2).
fn converted(old: &Session, new: &Session, r: Samples) -> Samples {
    let sr = old.sample_rate;
    to_samples(new.tempo.ticks_f_to_samples_f(old.tempo.samples_f_to_ticks_f(r as f64, sr), sr))
}

/// A consumer of one track's clip events across sessions, as the strip's or the external output's.
struct Consumer {
    t: TrackId,
    own: MidiOwnership,
    rack: bool,
    frame: u64,
    got: Got,
}

impl Consumer {
    fn new(s: &Session, t: TrackId, rack: bool) -> Self {
        Self { t, own: MidiOwnership::prepare(s, s.track(t).unwrap(), rack), rack, frame: 0, got: Vec::new() }
    }

    /// Plays `from..to` of `s` in blocks of `block` within 4096 samples of either end (where the
    /// boundaries are), of 1024 between (to keep the cases quick).
    fn play(&mut self, s: &Session, from: Samples, to: Samples, block: usize) {
        let tr = s.track(self.t).unwrap();
        let mut pos = from;
        while pos < to {
            let near = pos - from < 4096 || to - pos <= 4096;
            let n = usize::try_from(to - pos).unwrap().min(if near { block } else { 1024 });
            let n = if near { n } else { n.min(usize::try_from(to - 4096 - pos).unwrap_or(n).max(1)) };
            let (frame, got) = (self.frame, &mut self.got);
            owned_events(s, tr, &mut self.own, pos, n, frame, &mut |at, _, e| got.push((pos + at as i64, frame + at as u64, ev(e))));
            pos += n as i64;
            self.frame += n as u64;
        }
    }

    /// An adoption of `new` after `old` (the shells of `new`, the cursors carried).
    fn adopt(&mut self, old: &Session, new: &Session) {
        let mut shell = MidiOwnership::prepare(new, new.track(self.t).unwrap(), self.rack);
        self.own.carry_into(&mut shell, old, new, self.t, 0);
        self.own = shell;
    }

    /// An adoption that re-anchors: `old` played to `was`, `new` plays on from `at`.
    fn re_anchor(&mut self, old: &Session, new: &Session, was: Samples, at: Samples) {
        self.adopt(old, new);
        self.own.re_anchor(old, new, new.track(self.t).unwrap(), was, at);
    }

    fn events(&self) -> Vec<Ev> {
        self.got.iter().map(|g| g.2).collect()
    }
}

/// A tick whose exact sample under `s` lies `d` before the whole sample R above it, with `d` in
/// `lo..hi` and `pred(R)`: (tick, R).
fn tick_before_whole(s: &Session, lo: f64, hi: f64, pred: impl Fn(Samples) -> bool) -> (i64, Samples) {
    let sr = s.sample_rate;
    (960..400_000)
        .find_map(|t| {
            let x = s.tempo.tick_to_samples_f(t, sr);
            let r = x.ceil();
            let d = r - x;
            (d > lo && d < hi && pred(r as i64)).then_some((t, r as i64))
        })
        .expect("a tick with that fraction")
}

#[test]
fn the_event_window_counts_the_last_512_frames_and_never_less() {
    let mut w = EventWindow::default();
    for f in 0..320 {
        w.note(1000 + f, false);
    }
    assert_eq!(w.room(1319), (512 - 320, 384 - 320));
    // Long after, the window is empty again.
    assert_eq!(w.room(1319 + 600), (512, 384));
}

/// The finding's case (section 3): one tempo, a note-off at exact old sample R - d (0.1 < d < 0.5),
/// rounded to R, not yet sent; a fivefold slowdown places it at 5R - 5d, before the new block at
/// R' = 5R. It is sent once, at the first frame of that block, and nothing else repeats.
/// Base failure: the off is never sent (the note holds). Control: `owned_events` ignores cursors
/// (`if own.holding` replaced by `if false`).
#[test]
fn a_note_off_left_behind_by_a_five_fold_slowdown_is_sent_at_the_boundary() {
    let (probe, _) = session(113.0, 0, 1, Sequence::default());
    let (tick, r) = tick_before_whole(&probe, 0.1, 0.5, |_| true);
    let seq = Sequence { notes: vec![note(60, 0, tick)].into(), ..Default::default() };
    let (old, t) = session(113.0, 0, 4 * r, seq);
    let new = retimed(&old, 113.0 / 5.0);
    let at = converted(&old, &new, r);
    assert_eq!(at, 5 * r);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4096, block);
        assert_eq!(c.events(), vec![Ev::On(60), Ev::Off(60)], "block {block}");
        let off = c.got.iter().find(|g| g.2 == Ev::Off(60)).unwrap();
        assert_eq!(off.0, at, "the off at the boundary block's first frame, block {block}");
    }
}

/// The converse (section 3): a note-on at exact old sample R - d (0.5 < d < 1), sent at R - 1; a
/// fivefold speedup puts it at R/5 - d/5, which rounds to R' = R/5. It belongs before and is not
/// sent again. Base failure: two note-ons. Control: as above.
#[test]
fn a_note_sent_before_a_five_fold_speedup_is_not_sent_again() {
    let (probe, _) = session(113.0, 0, 1, Sequence::default());
    let (tick, r) = tick_before_whole(&probe, 0.55, 0.95, |r| r % 5 == 0);
    let seq = Sequence { notes: vec![note(60, tick, 960)].into(), ..Default::default() };
    let (old, t) = session(113.0, 0, 8 * r, seq);
    let new = retimed(&old, 113.0 * 5.0);
    let at = converted(&old, &new, r);
    assert_eq!(at, r / 5);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        assert_eq!(c.events(), vec![Ev::On(60)], "sent before the boundary, block {block}");
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4 * 4096, block);
        assert_eq!(c.events(), vec![Ev::On(60), Ev::Off(60)], "block {block}");
    }
}

/// A clip's grid-end off and its clip-end pedal release on the boundary (section 3): the clip ends
/// at R, its exact end tick d before R; a fivefold slowdown puts the grid end before R' and the clip
/// end at R'. Each is sent once. Base failure: the grid-end off is never sent. Control: as above.
#[test]
fn a_pedal_release_and_a_grid_end_off_on_the_boundary_are_sent_once_at_a_five_fold_step() {
    let (probe, _) = session(113.0, 0, 1, Sequence::default());
    let (tick, r) = tick_before_whole(&probe, 0.1, 0.5, |_| true);
    let seq = Sequence { notes: vec![note(60, 0, 4 * tick)].into(), ctrls: vec![cc(10, CC_SUSTAIN, 127)] };
    let (old, t) = session(113.0, 0, r, seq);
    let new = retimed(&old, 113.0 / 5.0);
    let at = converted(&old, &new, r);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4096, block);
        assert_eq!(c.events(), vec![Ev::On(60), Ev::Cc(CC_SUSTAIN, 127, 0), Ev::Off(60), Ev::Cc(CC_SUSTAIN, 0, 0)], "block {block}");
    }
}

/// One note per sixteenth (pitch 20 + k, at tick 240 k, 120 ticks long) on a track with a MIDI Track
/// Offset of +100 ms; the edit at R = 2 s.
fn offset_case(bpm: f64, to: f64) -> (Session, Session, TrackId, Samples, Samples) {
    let notes = (0..40).map(|k| note(20 + k as u8, 240 * k, 120)).collect::<Vec<_>>();
    let (mut old, t) = session(bpm, 0, 48_000 * 30, Sequence { notes: notes.into(), ..Default::default() });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, to);
    let r = 96_000;
    let at = converted(&old, &new, r);
    (old, new, t, r, at)
}

/// Every clip event once (a note owed whole too, since item 18 changed); every on followed by its
/// off; owed events in clip order (non-decreasing ticks).
fn check_once(c: &Consumer, label: &str) {
    let got = c.events();
    for k in 0..40u8 {
        let p = 20 + k;
        let ons: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::On(p)).map(|(i, _)| i).collect();
        let offs: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::Off(p)).map(|(i, _)| i).collect();
        assert_eq!((ons.len(), offs.len()), (1, 1), "{label}: note {p} once");
        assert!(ons[0] < offs[0], "{label}: note {p} on before off");
    }
    let pitches: Vec<u8> = got
        .iter()
        .map(|e| match e {
            Ev::On(p) | Ev::Off(p) => *p,
            Ev::Cc(..) => 0,
        })
        .collect();
    assert!(pitches.windows(2).all(|w| w[0] <= w[1]), "{label}: in order: {pitches:?}");
}

/// Section 3 with a MIDI Track Offset across a large step, a slowdown and a speedup, to the
/// instrument path (rack walk) and to an external output (own clips only): every clip event once
/// (a note owed whole too, since item 18 changed on 2026-12-11), every on followed by its off,
/// owed events in order. Base failure: on the slowdown the notes between the two maps' images of
/// R - o are never sent and their offs lost (on the speedup, sent twice). Control: as above.
#[test]
fn a_track_with_a_midi_track_offset_sends_every_clip_event_once_across_a_large_step() {
    for (to, label) in [(60.0, "slowdown"), (240.0, "speedup")] {
        let (old, new, t, r, at) = offset_case(120.0, to);
        for rack in [true, false] {
            for block in BLOCKS {
                let mut c = Consumer::new(&old, t, rack);
                c.play(&old, 0, r, block);
                c.re_anchor(&old, &new, r, at);
                c.play(&new, at, at + 48_000 * 8, block);
                check_once(&c, &format!("{label}, rack walk {rack}, block {block}"));
            }
        }
    }
}

/// Two re-anchors in quick succession, the second while the first's cursors are in force (a
/// speedup's events sent ahead keep them), section 3: nothing is sent twice and nothing is lost.
/// Base failure: events sent twice at the first boundary and lost at the second. Control: as above.
#[test]
fn a_second_re_anchor_inside_an_ownership_window_sends_nothing_twice() {
    for block in BLOCKS {
        let (old, mid, t, r, at) = offset_case(120.0, 240.0);
        let last = retimed(&mid, 100.0);
        let r2 = at + 1_000;
        let at2 = converted(&mid, &last, r2);
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &mid, r, at);
        c.play(&mid, at, r2, block);
        assert!(c.own.holding(), "block {block}: the first cursors are still in force");
        c.re_anchor(&mid, &last, r2, at2);
        c.play(&last, at2, at2 + 48_000 * 8, block);
        check_once(&c, &format!("block {block}"));
    }
}

/// A looped clip (its loop one bar) through three re-anchors across two of its cycles (section 3):
/// each cycle's note sounds once, on before off. Base failure: a cycle's note sent twice or its off
/// lost at a boundary. Control: as above.
#[test]
fn ownership_cursors_survive_three_re_anchors_across_two_loop_cycles() {
    let notes = (0..4).map(|k| note(60 + k as u8, 960 * k, 480)).collect::<Vec<_>>();
    let (mut s0, t) = session(120.0, 0, 48_000 * 20, Sequence { notes: notes.into(), ..Default::default() });
    s0.edit.values.insert(format!("midi.offset.{}", t.0), 2_400.0);
    let bar = 4 * 24_000;
    s0.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].looping = Some(ClipLoop { start: 0, end: bar });
    for block in BLOCKS {
        let mut c = Consumer::new(&s0, t, true);
        let (mut s, mut pos) = (s0.clone(), 0);
        for (bpm, until) in [(100.0, 30_000), (140.0, 70_000), (90.0, 120_000)] {
            c.play(&s, pos, until, block);
            let n = retimed(&s, bpm);
            let at = converted(&s, &n, until);
            c.re_anchor(&s, &n, until, at);
            (s, pos) = (n, at);
        }
        // Two cycles and some: play past the second cycle's end.
        let end = s.tempo.tick_to_samples(3 * 3840, s.sample_rate);
        c.play(&s, pos, end, block);
        let got = c.events();
        for k in 0..4u8 {
            let ons = got.iter().filter(|e| **e == Ev::On(60 + k)).count();
            let offs = got.iter().filter(|e| **e == Ev::Off(60 + k)).count();
            assert_eq!(ons, offs, "block {block}: note {} balanced: {got:?}", 60 + k);
            assert!(ons >= 2, "block {block}: note {} every cycle: {got:?}", 60 + k);
        }
        // Never two ons of one pitch without an off between.
        let mut open = [false; 128];
        for e in &got {
            match e {
                Ev::On(p) => {
                    assert!(!open[usize::from(*p)], "block {block}: {p} doubled: {got:?}");
                    open[usize::from(*p)] = true;
                }
                Ev::Off(p) => open[usize::from(*p)] = false,
                Ev::Cc(..) => {}
            }
        }
    }
}

/// `n` controller points at one tick and a note after them, on a track with +100 ms of offset; the
/// slowdown 120 to 60 BPM at R = 2 s owes every point (the finding's case of section 3).
fn backlog_case(n: usize, tick: i64) -> (Session, Session, TrackId, Samples, Samples) {
    let ctrls = (0..n).map(|i| cc(tick, 1, (i % 128) as i32)).collect();
    let notes = vec![note(90, tick + 30, 30)];
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ctrls });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let r = 96_000;
    let at = converted(&old, &new, r);
    (old, new, t, r, at)
}

/// The finding's case (section 3, bounded delivery): 600 owed controller points go 384 in the
/// first 512-frame window, 216 when it has passed, in order, none dropped, the track's own later
/// events after them. Base failure: none of the 600 is ever sent. Control: `room` returns
/// `(usize::MAX, usize::MAX)` (all 600 at the boundary).
#[test]
fn owed_controllers_beyond_a_blocks_allowance_wait_in_order_for_the_next_block() {
    // Tick 3700: after the old edge (tick 3648 before R - o) and before the new one (3744).
    let (old, new, t, r, at) = backlog_case(600, 3_700);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        let base = c.frame;
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 48_000 * 2, block);
        let points: Vec<(u64, u8)> = c.got.iter().filter_map(|g| if let Ev::Cc(1, v, _) = g.2 { Some((g.1, v)) } else { None }).collect();
        assert_eq!(points.len(), 600, "block {block}: none dropped");
        assert!(points.iter().map(|p| p.1).eq((0..600).map(|i| (i % 128) as u8)), "block {block}: in order");
        assert!(points[..384].iter().all(|p| p.0 == base), "block {block}: 384 at the boundary");
        let later = points[384].0;
        // The window counts 32-frame buckets, so the bucket holding the 384 leaves it up to one
        // bucket after 512 frames (frame base + 543 at block 1), as in the 320-releases case.
        assert!(
            later >= base + 512 - 32 && later <= base + 512 + 32 + block as u64,
            "block {block}: the rest when the window has passed: {}",
            later - base
        );
        assert!(points[384..].iter().all(|p| p.0 == later), "block {block}: 216 together");
        let on = c.got.iter().position(|g| g.2 == Ev::On(90)).unwrap();
        let last_point = c.got.iter().rposition(|g| matches!(g.2, Ev::Cc(1, ..))).unwrap();
        assert!(on > last_point, "block {block}: the track's later events wait behind the backlog");
    }
}

/// Section 3: a sustain pedal down at 127 before the boundary (sent), then owed values 100 and 0:
/// they go 100 then 0, and the pedal ends up. Base failure: neither owed value is sent (the pedal
/// stays down). Control: as above.
#[test]
fn owed_events_keep_their_order_and_a_sustain_value_then_release_ends_released() {
    let ctrls = vec![cc(100, CC_SUSTAIN, 127), cc(3_700, CC_SUSTAIN, 100), cc(3_710, CC_SUSTAIN, 0)];
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { ctrls, ..Default::default() });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &retimed(&old, 60.0), 96_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4096, block);
        assert_eq!(c.events(), vec![Ev::Cc(CC_SUSTAIN, 127, 0), Ev::Cc(CC_SUSTAIN, 100, 0), Ev::Cc(CC_SUSTAIN, 0, 0)], "block {block}");
    }
}

/// The record's example (section 3): 256 notes and 64 pedals pressed just before the boundary, all
/// 320 releases owed: 192 go in the 512 frames that hold the presses, the other 128 when those frames
/// have passed; none hangs. Base failure: no release is ever sent. Control: as above.
#[test]
fn three_hundred_twenty_owed_releases_drain_within_512_frames_and_none_hangs() {
    // Presses at tick 3640 (sent before R - o at tick 3648), releases at 3700 (owed).
    let mut notes = Vec::new();
    for ch in 0..2u8 {
        for p in 0..128u8 {
            notes.push(Note { channel: ch, ..note(p, 3_640, 60) });
        }
    }
    let mut ctrls = Vec::new();
    for ch in 0..16u8 {
        for k in [CC_SUSTAIN, CC_SOSTENUTO, CC_SOFT, CC_HOLD2] {
            ctrls.push(CtrlEvent { channel: ch, ..cc(3_640, k, 127) });
            ctrls.push(CtrlEvent { channel: ch, ..cc(3_700, k, 0) });
        }
    }
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ctrls });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    for block in [1, 32, 97, 512] {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        let presses = c.got.iter().filter(|g| matches!(g.2, Ev::On(_) | Ev::Cc(_, 127, _))).map(|g| g.1).max().unwrap();
        let base = c.frame;
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4096, block);
        let releases: Vec<u64> = c.got.iter().filter(|g| matches!(g.2, Ev::Off(_) | Ev::Cc(_, 0, _))).map(|g| g.1).collect();
        assert_eq!(releases.len(), 320, "block {block}: none hangs");
        assert_eq!(releases.iter().filter(|f| **f == base).count(), 192, "block {block}: 192 in the presses' window");
        let last = *releases.iter().max().unwrap();
        assert!(last <= presses + 512 + 32 + block as u64, "block {block}: drained {} frames after the presses", last - presses);
    }
}

/// Section 3 (revision 7): 384 of 600 owed points at one position sent, then a second edit whose
/// new boundary lies past all 600: the remaining 216 still go, in order, before anything later.
/// Base failure: the 216 are never sent. Control: `re_anchor` recomputes a held cursor (drop the
/// `continue` for a slot that has one).
#[test]
fn a_second_re_anchor_with_a_backlog_pending_sends_the_backlog_first() {
    let (old, mid, t, r, at) = backlog_case(600, 3_700);
    for block in [32, 97, 512] {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &mid, r, at);
        c.play(&mid, at, at + block as i64, block);
        assert_eq!(c.got.iter().filter(|g| matches!(g.2, Ev::Cc(1, ..))).count(), 384, "block {block}: 384 sent");
        let last = retimed(&mid, 40.0);
        let r2 = at + block as i64;
        let at2 = converted(&mid, &last, r2);
        c.re_anchor(&mid, &last, r2, at2);
        c.play(&last, at2, at2 + 48_000, block);
        let points: Vec<u8> = c.got.iter().filter_map(|g| if let Ev::Cc(1, v, _) = g.2 { Some(v) } else { None }).collect();
        assert!(points.iter().copied().eq((0..600).map(|i| (i % 128) as u8)), "block {block}: all 600 in order");
        let on = c.got.iter().position(|g| g.2 == Ev::On(90)).unwrap();
        assert!(on > c.got.iter().rposition(|g| matches!(g.2, Ev::Cc(1, ..))).unwrap(), "block {block}: the backlog first");
    }
}

/// Section 3, item 18 as changed 2026-12-11 (a drum hit must not vanish because the tempo was
/// touched): a one-shot whose on and off both fall in the span a slowdown's re-anchor jumps over
/// (here: a +100 ms MIDI Track Offset, 120 to 60 BPM, so the notes between the two maps' images of
/// R - o are owed) sounds once: its on, then its off, both at the first frame of the block at the
/// boundary, to the instrument path (rack walk) and to an external output, at every block size; the
/// note after it, whose off is not owed, sounds once as before. Base failure: neither edge of the
/// one-shot is sent (dropped). Control: the owed walk skips an owed event whose note is owed whole
/// (`owed_whole` restored).
#[test]
fn a_one_shot_inside_the_span_a_re_anchor_jumps_over_sounds_once_at_the_boundary() {
    let notes = vec![note(70, 3_660, 20), note(71, 3_690, 100)];
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ..Default::default() });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    // Both edges of note 70 lie before R' under the new plan (after the offset), so it is owed whole.
    let sr = old.sample_rate;
    assert!(new.tempo.tick_to_samples(3_680, sr) + 4_800 < at, "the one-shot lies in the skipped span");
    assert!(old.tempo.tick_to_samples(3_660, sr) + 4_800 >= r, "and was not sent before the boundary");
    for rack in [true, false] {
        for block in BLOCKS {
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            c.re_anchor(&old, &new, r, at);
            c.play(&new, at, at + 8192, block);
            assert_eq!(c.events(), vec![Ev::On(70), Ev::Off(70), Ev::On(71), Ev::Off(71)], "rack walk {rack}, block {block}");
            let one_shot: Vec<(Samples, u64)> = c.got.iter().filter(|g| matches!(g.2, Ev::On(70) | Ev::Off(70))).map(|g| (g.0, g.1)).collect();
            let boundary = c.got.iter().find(|g| g.2 == Ev::On(70)).unwrap().1;
            assert_eq!(one_shot, vec![(at, boundary), (at, boundary)], "rack walk {rack}, block {block}: on and off at the boundary's first frame");
        }
    }
}

/// Item 18 across a long sweep: a drum pattern (a 30-tick one-shot every sixteenth) on a track with a
/// +200 ms MIDI Track Offset, played through 200 tempo steps alternating 80 and 120 BPM, one step
/// every 1000 samples, so each slowdown owes the one-shots between the two maps' images of R - o
/// (about 128 ticks) whole and each speedup has sent events ahead.
/// Every one-shot the playhead passes sounds exactly once, on before off: nothing doubled, nothing
/// dropped, at every block size, to the instrument path and to an external output. Base failure:
/// the one-shots owed whole at the slowdowns are missing. Control: as above.
#[test]
fn a_200_step_sweep_over_a_drum_pattern_doubles_and_drops_no_one_shot() {
    let notes: Vec<Note> = (0..160).map(|k| note(20 + (k % 100) as u8, 240 * k as i64, 30)).collect();
    let (mut base, t) = session(120.0, 0, 48_000 * 60, Sequence { notes: notes.into(), ..Default::default() });
    base.edit.values.insert(format!("midi.offset.{}", t.0), 9_600.0);
    let bpm = |i: usize| if i.is_multiple_of(2) { 80.0 } else { 120.0 };
    for rack in [true, false] {
        for block in BLOCKS {
            let mut c = Consumer::new(&base, t, rack);
            let mut s = base.clone();
            let mut pos = 0;
            c.play(&s, 0, 48_000, block);
            pos += 48_000;
            for i in 0..200 {
                let next = retimed(&s, bpm(i));
                let at = converted(&s, &next, pos);
                c.re_anchor(&s, &next, pos, at);
                c.play(&next, at, at + 1_000, block);
                (s, pos) = (next, at + 1_000);
            }
            c.play(&s, pos, pos + 4_096, block);
            // The last tick the final plan has played (after the offset): every one-shot whose on
            // lies before it has sounded once, on before off.
            let played = s.tempo.samples_to_ticks(pos + 4_096 - 9_600, s.sample_rate);
            let got = c.events();
            for k in 0..160usize {
                let on_tick = 240 * k as i64;
                let (p, label) = (20 + (k % 100) as u8, format!("rack walk {rack}, block {block}, one-shot {k}"));
                let ons: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::On(p)).map(|(i, _)| i).collect();
                let offs: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::Off(p)).map(|(i, _)| i).collect();
                // Pitches repeat every 100 one-shots: count this one's occurrence among them.
                let nth = k / 100;
                let same = |j: &usize| j % 100 == k % 100;
                let expected_ons = (0..160usize).filter(|j| same(j) && 240 * (*j as i64) < played).count();
                let expected_offs = (0..160usize).filter(|j| same(j) && 240 * (*j as i64) + 30 < played).count();
                assert_eq!((ons.len(), offs.len()), (expected_ons, expected_offs), "{label}: each sounds once");
                if on_tick + 30 < played {
                    assert!(ons[nth] < offs[nth], "{label}: on before off");
                }
            }
        }
    }
}

/// Section 3 (revision 7): owed events never reorder, so an owed release never precedes its own
/// owed start: 384 owed points use the window's non-release room, so the owed note-on behind them
/// waits, and its off waits behind it. Base failure: the on is never sent (only its off, nothing
/// started). Control: a blocked owed event is passed over instead of stopping the walk (`return
/// true` without delivering it).
#[test]
fn an_owed_release_never_precedes_its_own_owed_start() {
    let mut ctrls: Vec<CtrlEvent> = (0..384).map(|i| cc(3_700, 1, i % 128)).collect();
    ctrls.push(cc(3_701, 1, 5));
    let notes = vec![note(80, 3_702, 50)];
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ctrls });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4096, block);
        let (on, off) = (c.events().iter().position(|e| *e == Ev::On(80)), c.events().iter().position(|e| *e == Ev::Off(80)));
        assert!(on.is_some() && off.is_some() && on < off, "block {block}: on {on:?} off {off:?}");
    }
}

/// Section 3 (revision 6): a time-locked MIDI clip not sounding at R that a slowdown's playhead
/// jumps into (its events between the old and the new playhead in its own time) sends nothing of
/// them late. Base failure: none (today nothing is owed either); the control is the case: a cursor
/// made at the old edge (`then` not filtered for a time-locked clip) owes those events at once.
#[test]
fn a_time_locked_midi_clip_the_playhead_jumps_into_sends_nothing_late() {
    let notes = (0..8).map(|k| note(40 + k as u8, 480 * k, 240)).collect::<Vec<_>>();
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: vec![note(30, 0, 30_000)].into(), ..Default::default() });
    let id = old.new_clip_id();
    let mut locked = Clip::midi(id, "locked", 100_000, 96_000, Sequence { notes: notes.into(), ..Default::default() });
    locked.time_locked = true;
    old.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(locked);
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + block as i64, block);
        let late: Vec<&(Samples, u64, Ev)> = c.got.iter().filter(|g| matches!(g.2, Ev::On(p) if p >= 40) && g.0 == at).collect();
        assert!(late.is_empty(), "block {block}: nothing of the locked clip late: {late:?}");
    }
}

/// Section 3 (revision 8, the judge's case): 384 of a clip's 600 owed events sent, then event 100
/// is deleted: the clip's cursor and its 216 remaining owed events are discarded (none sent, none
/// twice), the pedal it held down is released at the next block, and the clip plays on from the
/// block start. Base failure: no cursor, nothing owed (the 600 are never sent). Control:
/// `same_music` returns true (the cursor kept: event 385 skipped).
#[test]
fn deleting_an_event_of_a_clip_with_a_backlog_retires_its_cursor() {
    let (mut old, mid, t, r, at) = backlog_case(600, 3_700);
    // A pedal held down by the clip before the boundary.
    let add = |s: &mut Session| {
        if let ClipContent::Midi { sequence } = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].content {
            sequence.ctrls.insert(0, cc(100, CC_SUSTAIN, 127));
        }
    };
    add(&mut old);
    let mut mid = mid;
    add(&mut mid);
    for block in [32, 97, 512] {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &mid, r, at);
        c.play(&mid, at, at + block as i64, block);
        assert_eq!(c.got.iter().filter(|g| matches!(g.2, Ev::Cc(1, ..))).count(), 384, "block {block}");
        let mut edited = mid.clone();
        if let ClipContent::Midi { sequence } = &mut edited.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].content {
            sequence.ctrls.remove(101);
        }
        c.adopt(&mid, &edited);
        let before = c.got.len();
        c.play(&edited, at + block as i64, at + 48_000, block);
        let after: Vec<Ev> = c.got[before..].iter().map(|g| g.2).collect();
        assert_eq!(after.first(), Some(&Ev::Cc(CC_SUSTAIN, 0, 0)), "block {block}: the held pedal released first: {after:?}");
        assert!(!after.iter().any(|e| matches!(e, Ev::Cc(1, ..))), "block {block}: the rest of the backlog discarded");
    }
}

/// Section 3 (revision 8): a clip removed while it holds a backlog drops its cursor and releases the
/// pedal it held; nothing more of it is sent. Base failure: as above. Control: `carry_into` keeps
/// a cursor whose clip is gone (skip the retirement).
#[test]
fn removing_a_clip_with_a_backlog_releases_its_notes_and_pedals_and_drops_its_cursor() {
    let (mut old, mut mid, t, r, at) = backlog_case(600, 3_700);
    for s in [&mut old, &mut mid] {
        if let ClipContent::Midi { sequence } = &mut s.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].content {
            sequence.ctrls.insert(0, cc(100, CC_SUSTAIN, 127));
        }
    }
    for block in [32, 97, 512] {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &mid, r, at);
        c.play(&mid, at, at + block as i64, block);
        let mut gone = mid.clone();
        gone.track_mut(t).unwrap().playlist_mut().unwrap().clips.clear();
        c.adopt(&mid, &gone);
        let before = c.got.len();
        c.play(&gone, at + block as i64, at + 48_000, block);
        let after: Vec<Ev> = c.got[before..].iter().map(|g| g.2).collect();
        assert_eq!(after, vec![Ev::Cc(CC_SUSTAIN, 0, 0)], "block {block}");
        assert!(!c.own.holding(), "block {block}: the cursor dropped");
    }
}

/// Without a re-anchor nothing changes: the owned walk is today's walk (the same events at the
/// same offsets) at every block size, and a re-anchor whose events change side on no clip leaves
/// the track without cursors. Base: holds. Control: `re_anchor` always takes cursors (the `changes`
/// test dropped): the second half fails.
#[test]
fn a_track_whose_events_change_side_nowhere_takes_no_cursors() {
    let notes = (0..20).map(|k| note(40 + k as u8, 240 * k, 120)).collect::<Vec<_>>();
    let (old, t) = session(120.0, 0, 48_000 * 10, Sequence { notes: notes.into(), ..Default::default() });
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, 48_000, block);
        let mut want = Vec::new();
        let tr = old.track(t).unwrap();
        crate::midi::sorted_track_events(&old, tr, 0, 48_000, |at, _, e| want.push((at as i64, ev(e))));
        assert_eq!(c.got.iter().map(|g| (g.0, g.2)).collect::<Vec<_>>(), want, "block {block}");
    }
    // 120 to 60 BPM on a beat: every event on its tick keeps its side.
    let new = retimed(&old, 60.0);
    let mut c = Consumer::new(&old, t, true);
    c.play(&old, 0, 24_000, 512);
    c.re_anchor(&old, &new, 24_000, converted(&old, &new, 24_000));
    assert!(!c.own.holding());
}

/// Section 7's bound on the work per adoption ("bounded by that track's clips"): on a track of 2000
/// MIDI clips with a MIDI Track Offset (so every clip takes a cursor), the re-anchor and the carry
/// of the cursors into the next plan's shells each find every clip in the other plan with a
/// number of comparisons linear in the clips, also when a clip was inserted before all the others
/// (one scan, then the shift is known). Step counts, not time. Base failure: a scan per slot, about
/// 2 million comparisons per call (n squared over two). Control: `ClipFinder::find` skips its hint
/// (the `checked_add_signed` probe removed), so every find scans.
#[test]
fn a_re_anchor_and_a_carry_on_a_track_of_two_thousand_midi_clips_are_linear_in_its_clips() {
    const N: usize = 2_000;
    let (mut old, t) = session(120.0, 0, 480, Sequence { notes: vec![note(60, 0, 120)].into(), ..Default::default() });
    for k in 1..N {
        let id = old.new_clip_id();
        let seq = Sequence { notes: vec![note(60, 0, 120)].into(), ..Default::default() };
        old.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "m", 1_000 * k as i64, 480, seq));
    }
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (1_000_000, converted(&old, &new, 1_000_000));
    let mut c = Consumer::new(&old, t, true);
    c.adopt(&old, &new);
    let steps = crate::continuation::find_steps(|| c.own.re_anchor(&old, &new, new.track(t).unwrap(), r, at));
    assert!(c.own.holding(), "every clip took a cursor");
    assert!(steps <= 2 * N as u64 + 2, "the re-anchor: {steps} comparisons for {N} clips");
    // An unrelated adoption: every cursor carried, one comparison each.
    let same = new.clone();
    let steps = crate::continuation::find_steps(|| c.adopt(&new, &same));
    assert!(c.own.holding());
    assert!(steps <= N as u64 + 1, "the carry: {steps} comparisons for {N} clips");
    // A clip inserted before all the others: one scan finds the shift, the rest hit.
    let mut inserted = same.clone();
    let id = inserted.new_clip_id();
    inserted.track_mut(t).unwrap().playlist_mut().unwrap().clips.insert(0, Clip::midi(id, "m", -10_000, 480, Sequence::default()));
    let steps = crate::continuation::find_steps(|| c.adopt(&same, &inserted));
    assert!(c.own.holding());
    assert!(steps <= 2 * N as u64 + 2, "the carry over an inserted clip: {steps} comparisons for {N} clips");
}

/// ADR 0057's bound over what a consumer got: in any 512 frames at most 512 events, at most 384 of
/// them not releases (note-offs and pedal values below 64 here).
fn within_the_event_bound(got: &Got, label: &str) {
    let release =
        |e: &Ev| matches!(e, Ev::Off(_)) || matches!(e, Ev::Cc(cc, v, _) if *v < 64 && matches!(*cc, CC_SUSTAIN | CC_SOSTENUTO | CC_SOFT | CC_HOLD2));
    for &(_, f, _) in got {
        let window = got.iter().filter(|g| g.1 <= f && g.1 + 512 > f);
        let (all, non) = window.fold((0, 0), |(a, n), g| (a + 1, n + usize::from(!release(&g.2))));
        assert!(all <= 512 && non <= 384, "{label}: {all} events, {non} not releases, in the 512 frames to {f}");
    }
}

/// Section 3: the owed delivery counts the block's own events. 384 owed controller points fill the
/// window's non-release room at the boundary; notes the new plan places in the next 300 frames
/// (on time) then wait, in order, until the window has room, instead of going past ADR 0057's
/// bound: every note once, on before off, after the points, the bound held in every 512 frames.
/// Base failure: the on-time note-ons go in the window that holds the 384 points (385 or more non
/// releases in 512 frames). Control: the room test in `owned_events`' on-time walk removed.
#[test]
fn a_dense_block_after_an_owed_backlog_waits_for_the_window_and_keeps_its_order() {
    let ctrls = (0..384).map(|i| cc(3_700, 1, i % 128)).collect();
    // On time under the new plan: its edge R' - o is tick 3744, a tick is 50 samples at 60 BPM.
    let notes = (0..6).map(|k| note(70 + k as u8, 3_746 + k, 1)).collect::<Vec<_>>();
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ctrls });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4096, block);
        let label = format!("block {block}");
        within_the_event_bound(&c.got, &label);
        let got = c.events();
        assert_eq!(got.iter().filter(|e| matches!(e, Ev::Cc(1, ..))).count(), 384, "{label}: every point");
        let last_point = got.iter().rposition(|e| matches!(e, Ev::Cc(1, ..))).unwrap();
        for k in 0..6u8 {
            let on: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::On(70 + k)).map(|(i, _)| i).collect();
            let off: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::Off(70 + k)).map(|(i, _)| i).collect();
            assert_eq!((on.len(), off.len()), (1, 1), "{label}: note {} once: {got:?}", 70 + k);
            assert!(last_point < on[0] && on[0] < off[0], "{label}: note {} after the points, on before off", 70 + k);
        }
    }
}

/// A time-locked MIDI clip at a second re-anchor while the track still holds cursors: a 600-point
/// backlog keeps them in force; the first slowdown's playhead jumps into the clip (not sounding
/// at the first boundary: nothing of it the new playhead passed is sent late, revision 6), and at
/// the second slowdown it is sounding, so it is continued from its own tick (its entry, section 3):
/// its notes before that point in its own time (40 to 43) are never sent, and every later one (44
/// to 47, from its tick 1920) sounds once, on before off, in order. Base failure (before the
/// fifth builder's interim): a late burst behind the backlog; without the entries: notes 44 and 45
/// lost. Controls: the time-locked advance in `MidiOwnership::re_anchor` removed (a late burst);
/// `make_entries` returning false (44 and 45 lost).
#[test]
fn a_time_locked_midi_clip_at_a_second_re_anchor_with_cursors_held_sends_nothing_late() {
    let notes = (0..8).map(|k| note(40 + k as u8, 480 * k, 240)).collect::<Vec<_>>();
    let ctrls = (0..600).map(|i| cc(3_700, 1, i % 128)).collect();
    // The backlog's clip ends before the locked clip's continued read point at the second boundary
    // under every plan (94 000 samples at 120 BPM, 376 000 at 30), so it does not end the entry
    // there as a clip under the playhead would (section 7).
    let (mut old, t) = session(120.0, 0, 94_000, Sequence { ctrls, ..Default::default() });
    let id = old.new_clip_id();
    let mut locked = Clip::midi(id, "locked", 100_000, 480_000, Sequence { notes: notes.into(), ..Default::default() });
    locked.time_locked = true;
    old.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(locked);
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let mid = retimed(&old, 60.0);
    let last = retimed(&mid, 30.0);
    let (r, at) = (96_000, converted(&old, &mid, 96_000));
    let (r2, at2) = (at + 100, converted(&mid, &last, at + 100));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &mid, r, at);
        c.play(&mid, at, r2, block);
        assert!(c.own.holding(), "block {block}: the backlog keeps the cursors");
        c.re_anchor(&mid, &last, r2, at2);
        c.play(&last, at2, at2 + 288_000, block);
        let got = c.events();
        assert!(!got.iter().any(|e| matches!(e, Ev::On(40..=43) | Ev::Off(40..=43))), "block {block}: nothing passed sent late: {got:?}");
        let ons: Vec<u8> = got.iter().filter_map(|e| if let Ev::On(p) = e { Some(*p) } else { None }).collect();
        assert_eq!(ons, vec![44, 45, 46, 47], "block {block}: the continued notes once, in order");
        for p in 44u8..=47 {
            let (on, off) = (got.iter().position(|e| *e == Ev::On(p)), got.iter().position(|e| *e == Ev::Off(p)));
            assert!(on < off && got.iter().filter(|e| **e == Ev::Off(p)).count() == 1, "block {block}: note {p} ends once");
        }
    }
}

/// The interim rule for a time-locked MIDI clip that is not continued (revision 6, kept for clips
/// not sounding at the boundary): a 600-point backlog keeps the track's cursors in force, and a
/// time-locked clip at 300 000 samples is not sounding at either boundary (96 000 under 120 BPM,
/// then 192 100 under 60 BPM), so it gets no entry; the second slowdown (to 30 BPM) puts the
/// playhead at 384 200, inside it. Its cursor follows the newest playhead: its notes the new
/// playhead has passed (40 and 41, at 300 000 and 348 000 plus the 4 800-sample MIDI Track Offset)
/// are never sent late, and every later one sounds once at the document's place (a note every
/// 48 000 samples from 396 000). This restores the test of the advance that the entries' test no
/// longer exercises (review r2). Base failure (the advance removed): notes 40 and 41 burst late at
/// the second boundary. Control: the time-locked advance in `MidiOwnership::re_anchor` removed.
#[test]
fn a_time_locked_midi_clip_not_sounding_at_a_second_re_anchor_with_cursors_held_sends_nothing_late() {
    let notes = (0..8).map(|k| note(40 + k as u8, 480 * k, 240)).collect::<Vec<_>>();
    let ctrls = (0..600).map(|i| cc(3_700, 1, i % 128)).collect();
    let (mut old, t) = session(120.0, 0, 94_000, Sequence { ctrls, ..Default::default() });
    let id = old.new_clip_id();
    let mut locked = Clip::midi(id, "locked", 300_000, 480_000, Sequence { notes: notes.into(), ..Default::default() });
    locked.time_locked = true;
    old.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(locked);
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let mid = retimed(&old, 60.0);
    let last = retimed(&mid, 30.0);
    let (r, at) = (96_000, converted(&old, &mid, 96_000));
    let (r2, at2) = (at + 100, converted(&mid, &last, at + 100));
    assert_eq!(at2, 384_200);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &mid, r, at);
        c.play(&mid, at, r2, block);
        assert!(c.own.holding(), "block {block}: the backlog keeps the cursors");
        c.re_anchor(&mid, &last, r2, at2);
        assert!(c.own.entry_ids().iter().all(Option::is_none), "block {block}: not sounding at either boundary, so not continued");
        c.play(&last, at2, at2 + 300_000, block);
        let got = c.events();
        assert!(!got.iter().any(|e| matches!(e, Ev::On(40 | 41) | Ev::Off(40 | 41))), "block {block}: nothing passed sent late: {got:?}");
        for k in 2..8u8 {
            let at = 300_000 + 48_000 * i64::from(k) + 4_800;
            let ons: Vec<Samples> = c.got.iter().filter(|g| g.2 == Ev::On(40 + k)).map(|g| g.0).collect();
            assert_eq!(ons, vec![at], "block {block}: note {} once at the document's place", 40 + k);
        }
    }
}

/// The same-time controllers of the order tests at tick `t0`, stored against the order (poly
/// pressure on key 70, modulation, program 5, bank LSB 2, bank MSB 1).
fn same_time_ctrls(t0: i64) -> Vec<CtrlEvent> {
    vec![
        CtrlEvent { tick: t0, channel: 0, kind: CtrlKind::PolyPressure(70), value: 50 },
        cc(t0, 1, 64),
        CtrlEvent { tick: t0, channel: 0, kind: CtrlKind::Program, value: 5 },
        cc(t0, 32, 2),
        cc(t0, 0, 1),
    ]
}

/// ADR 0071 C1 for owed events (ADR 0066 section 3, "in the same-time order"): a slowdown owes, at
/// one tick, a note-off, a bank select (MSB, LSB), a program, a controller, a note-on and that
/// note's poly pressure, stored against that order; drained at the boundary block's first frame,
/// they go off, bank MSB, bank LSB, program, controller, on, poly pressure, on the instrument path
/// and the external output, at every block size. Base failure (the owed walk in the old order):
/// off, on, then the controllers in stored order. Control: the walk's sort without the rank
/// (`(item.at, order)`).
#[test]
fn an_owed_backlog_drained_at_one_sample_keeps_the_same_time_order() {
    // Tick 3700: after the old edge (tick 3648 before R - o) and before the new one (3744). Note 60
    // starts before the old edge (sent) and ends at 3700 (owed); note 70 starts there and ends after
    // the new edge (not owed whole).
    let t0 = 3_700;
    let notes = vec![note(60, 3_600, 100), note(70, t0, 400)];
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ctrls: same_time_ctrls(t0) });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    let expected = vec![Ev::Off(60), Ev::Cc(0, 1, 0), Ev::Cc(32, 2, 0), Ev::Cc(5, 0, 0), Ev::Cc(1, 64, 0), Ev::On(70), Ev::Cc(70, 50, 0)];
    for rack in [true, false] {
        for block in BLOCKS {
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            assert_eq!(c.events(), vec![Ev::On(60)], "block {block}, rack {rack}: only note 60's on before the edit");
            c.re_anchor(&old, &new, r, at);
            c.play(&new, at, at + 4096, block);
            let owed: Vec<Ev> = c.got.iter().skip(1).filter(|g| g.0 == at).map(|g| g.2).collect();
            assert_eq!(owed, expected, "block {block}, rack {rack}: the owed events in the same-time order");
        }
    }
}

/// The record's failure case for the ranked clip order (ADR 0066 section 3 with ADR 0071 C1): 600
/// controller points and four note-ons at one tick, all owed; the event window blocks the drain
/// inside that one sample after 384 points. Each clip sends its events in clip order (the points'
/// rank before the ons'), so the cursor never marks an unsent on as sent: every on goes once, after
/// the 600 points, and its off once after it. Base failure (a walk that sends in rank order while
/// the cursor keys keep another order): the four ons lost and their offs sent alone. Control:
/// `Seed`'s fields reordered with `index` first (the key no longer follows the rank).
#[test]
fn a_window_that_blocks_inside_one_sample_loses_no_note_on() {
    let (t0, n) = (3_700, 600);
    let ctrls = (0..n).map(|i| cc(t0, 1, (i % 128) as i32)).collect();
    let notes = (0..4).map(|k| note(80 + k, t0, 400)).collect::<Vec<_>>();
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ctrls });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    for rack in [true, false] {
        for block in BLOCKS {
            let label = format!("block {block}, rack {rack}");
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            let base = c.frame;
            c.re_anchor(&old, &new, r, at);
            c.play(&new, at, at + 48_000 * 2, block);
            let got = c.events();
            let points: Vec<usize> = got.iter().enumerate().filter(|(_, e)| matches!(e, Ev::Cc(1, ..))).map(|(i, _)| i).collect();
            assert_eq!(points.len(), n, "{label}: every point once");
            assert_eq!(c.got.iter().filter(|g| g.1 == base).count(), 384, "{label}: the window blocks after 384 at the boundary");
            for k in 0..4u8 {
                let ons: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::On(80 + k)).map(|(i, _)| i).collect();
                let offs: Vec<usize> = got.iter().enumerate().filter(|(_, e)| **e == Ev::Off(80 + k)).map(|(i, _)| i).collect();
                assert_eq!((ons.len(), offs.len()), (1, 1), "{label}: note {} on and off once", 80 + k);
                assert!(ons[0] > points[n - 1] && offs[0] > ons[0], "{label}: note {} after the points, off after on", 80 + k);
            }
        }
    }
}

/// A recording latch while a time-locked clip's entry holds pedals down (ADR 0066 sections 5 and 7,
/// the judge's case on review of the latch): the clip at 9 s holds note 60 from its tick 480 and
/// sustain, sostenuto and soft pedal down from its tick 960, each up at its tick 4800; a 120 to 60
/// BPM edit at 10 s continues it (R' = 20 s), and a punch-in then clears the ownership. The entry's
/// pedal-ups lay ahead in it and the plain walk places them before the playhead (at 14 s), so the
/// latch must release the three pedals itself, at the next block's first frame, on the external
/// output's consumer, at every block size. Base failure: no pedal-up at all (the device's sustain
/// held until Stop). Control: `clear_latch` keeps no pedals (`latch_pedals` left 0).
#[test]
fn a_recording_latch_while_an_entry_holds_pedals_down_releases_them_at_the_next_block() {
    let pedals = [CC_SUSTAIN, CC_SOSTENUTO, CC_SOFT];
    let ctrls = pedals.iter().flat_map(|&p| [cc(960, p, 127), cc(4_800, p, 0)]).collect();
    let (mut old, t) = session(120.0, 432_000, 48_000 * 20, Sequence { notes: vec![note(60, 480, 5_280)].into(), ctrls });
    old.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].time_locked = true;
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    assert_eq!(at, 960_000);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, false);
        c.play(&old, 0, r, block);
        let downs: Vec<Ev> = pedals.iter().map(|&p| Ev::Cc(p, 127, 0)).collect();
        assert_eq!(c.events()[1..], downs[..], "block {block}: the pedals went down before the edit");
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 2_048, block);
        let mark = c.got.len();
        c.own.clear_latch(&new, new.track(t).unwrap());
        assert!(c.own.take_latched(), "block {block}: the latch cleared cursors in force");
        c.play(&new, at + 2_048, at + 48_000, block);
        let after: Vec<(Samples, Ev)> = c.got[mark..].iter().map(|g| (g.0, g.2)).collect();
        let ups: Vec<(Samples, Ev)> = pedals.iter().map(|&p| (at + 2_048, Ev::Cc(p, 0, 0))).collect();
        assert_eq!(after, ups, "block {block}: each pedal up once at the next block's first frame");
    }
}

/// Known limit (g) as the record states it (section 3, "the grid-end key collision"), searched: a clip's
/// grid-end off keyed at the nearest tick of its sample could share its key tick with an on or a
/// controller up to half a tick before it, so that a block boundary between them while cursors are
/// held would advance the cursor past the off and leave the note held. Searched here: a clip whose
/// end lies d samples off its last tick's sample (d of 0, 1, 12 and 13 either way at 25 samples a
/// tick; 97.3 and 143.9 BPM after the edit, which move it a further sample or two), a note
/// crossing the end (its off cut at the grid end), a controller on each of the clip's last three
/// ticks (and on every tick before them, so the cursors stay in force over the end), a sustain pedal held to the end (its clip-end release), unlooped and looped (a one-bar
/// loop whose cycles cross the re-anchor), with a +100 ms MIDI Track Offset; a slowdown or a speedup
/// re-anchors a few hundred frames before the clip's end, so the cursors are in force there; blocks
/// of 1 and 97 frames, so a block boundary falls between every two samples. Every note on is
/// followed by its off, the pedal ends up, and nothing is sent twice: the collision was not
/// reached. Why (read): `grid_end` snaps the clip's end to its nearest tick's sample, or keeps an end
/// that lies before that sample; in the first case no event of that tick sounds (each is at or past
/// the grid end), in the second the off's nearest tick is the tick after the last one that sounds,
/// so the off's key is above every event placed before it; a loop's seams are snapped to ticks
/// (`loop_frame_in`). Since 2026-12-11 the keys no longer rely on that snapping: every event of the
/// shared walk is keyed at the first tick placed at or after its sample (`first_tick_at_or_after`),
/// so an unsnapped cut keys above every event placed before it. Base: holds. Controls: the grid end
/// left unsnapped (`grid_end` returns `clip.end()`) with the nearest-tick keys of the base: note 60
/// hangs (the collision); the same with the new keys: holds.
#[test]
fn a_grid_end_off_after_a_controller_on_the_clips_last_tick_is_never_skipped_while_cursors_are_held() {
    let mut cases = 0;
    for looped in [false, true] {
        for to in [97.3, 143.9] {
            for d in [-13i64, -12, -1, 0, 1, 12, 13] {
                // 120 BPM: 25 samples a tick. The clip ends d samples off tick 7680's sample (two bars).
                let end = 7_680 * 25 + d;
                // A controller on every tick before the last three, so the re-anchor always owes
                // some (a slowdown) or has sent some ahead (a speedup): the cursors stay in force
                // over the clip's end.
                // Looped: the events sit at the end of the one-bar loop, whose last cycle ends where
                // the clip does.
                let last = if looped { 3_840 } else { 7_680 };
                let mut ctrls: Vec<CtrlEvent> = (last - 280..last - 3).map(|k| cc(k, 2, (k % 100) as i32)).collect();
                ctrls.extend([cc(last - 3, 1, 10), cc(last - 2, 1, 20), cc(last - 1, 1, 30), cc(0, CC_SUSTAIN, 127)]);
                let notes = vec![note(60, last - 680, 2_000), note(61, last - 2_000, 1_000)];
                let (mut old, t) = session(120.0, 0, end, Sequence { notes: notes.into(), ctrls });
                old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
                if looped {
                    let clip = &mut old.track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
                    clip.looping = Some(ClipLoop { start: 0, end: 3_840 * 25 });
                    clip.length = 4 * 3_840 * 25 + d;
                }
                let new = retimed(&old, to);
                let clip_end = new.track(t).unwrap().clips()[0].end() + 4_800;
                for lead in [150i64, 400] {
                    // R chosen so the clip's end lies `lead` frames after R' under the new plan.
                    let r = (clip_end - lead) as f64 * to / 120.0;
                    let r = r.round() as i64;
                    let at = converted(&old, &new, r);
                    for block in [1usize, 97] {
                        let mut c = Consumer::new(&old, t, true);
                        c.play(&old, 0, r, block);
                        c.re_anchor(&old, &new, r, at);
                        c.play(&new, at, clip_end + 2_000, block);
                        let what = format!("looped {looped}, 120 to {to} BPM, end {d} off its tick, lead {lead}, block {block}");
                        for p in [60u8, 61] {
                            let (mut sounding, mut ons) = (false, 0);
                            for e in c.events() {
                                match e {
                                    Ev::On(q) if q == p => {
                                        assert!(!sounding, "{what}: note {p} on twice without an off");
                                        (sounding, ons) = (true, ons + 1);
                                    }
                                    Ev::Off(q) if q == p => sounding = false,
                                    _ => {}
                                }
                            }
                            assert!(!sounding && ons > 0, "{what}: note {p} hangs (or never sounded): {:?}", c.events());
                        }
                        let last_pedal = c.events().into_iter().rev().find_map(|e| match e {
                            Ev::Cc(CC_SUSTAIN, v, _) => Some(v),
                            _ => None,
                        });
                        assert_eq!(last_pedal, Some(0), "{what}: the pedal ends up");
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 2 * 2 * 7 * 2 * 2);
}

/// A note owed whole split by the event window (ADR 0066 decision 18 as changed, and limit (c)):
/// 383 controller points, 128 pedal-ups and a short note (ticks 3 700 to 3 710) all lie in the span
/// the 120 to 60 BPM re-anchor jumps over (the old edge tick 3 648, the new 3 744, `backlog_case`), so
/// all are owed. The first window takes 384 non-releases (the points and the note's on) and 512
/// events in all (the pedal-ups); the note's off, the 513th, waits for a later window. The note sounds once: its on in the first block, its off in a later
/// one, never dropped, never twice, never before its on. Base: holds (guard of the split). Control:
/// `room` unbounded: the off goes in the first block with its on (fails the later-block assertion).
#[test]
fn an_owed_whole_note_split_by_the_event_window_sounds_once_with_its_off_in_a_later_block() {
    // 383 points, then (with the note's on) the window's 384 non-releases; 128 pedal-ups (releases)
    // at tick 3 705 fill its 512 events; the note's off at tick 3 710 is the 513th.
    let ctrls = (0..383).map(|i| cc(3_700, 1, i % 128)).chain((0..128).map(|_| cc(3_705, CC_SUSTAIN, 0))).collect();
    let notes = vec![note(90, 3_700, 10)];
    let (mut old, t) = session(120.0, 0, 48_000 * 30, Sequence { notes: notes.into(), ctrls });
    old.edit.values.insert(format!("midi.offset.{}", t.0), 4_800.0);
    let new = retimed(&old, 60.0);
    let r = 96_000;
    let at = converted(&old, &new, r);
    for block in [32, 97, 512] {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        let base = c.frame;
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 48_000, block);
        let on: Vec<u64> = c.got.iter().filter(|g| g.2 == Ev::On(90)).map(|g| g.1).collect();
        let off: Vec<u64> = c.got.iter().filter(|g| g.2 == Ev::Off(90)).map(|g| g.1).collect();
        assert_eq!(on, [base], "block {block}: the on once, in the first window");
        assert_eq!(off.len(), 1, "block {block}: the off once: {off:?}");
        assert!(off[0] > base, "block {block}: the off in a later block than its on ({} against {base})", off[0]);
    }
}
