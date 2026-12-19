//! The entries of time-locked MIDI clips (ADR 0066 sections 2, 3 and 7), driven directly as the
//! ownership tests drive the cursors: two sessions (the second retimed to a new tempo as the engine's
//! retime moves musical clips, a time-locked clip left at its sample), the ownership carried from one
//! to the other as an adoption does, re-anchored, and the blocks walked by [`owned_events`] at the
//! record's block sizes. Stepped positions and frames only. At 48 kHz a tick is 25 samples at 120
//! BPM and 50 at 60 BPM.

use super::*;
use crate::midi_own::{MidiOwnership, owned_events};
use transit_midi::{CtrlEvent, Note, Sequence};
use transit_time::{TempoMap, to_samples};

/// The block sizes every case runs at (the record's).
const BLOCKS: [usize; 5] = [1, 32, 97, 512, 1024];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    On(u8),
    Off(u8),
    Cc(u8, u8),
}

fn ev(e: ClipEvent) -> Ev {
    match e {
        ClipEvent::On(p, ..) => Ev::On(p),
        ClipEvent::Off(p, ..) => Ev::Off(p),
        ClipEvent::Control(m, _) => Ev::Cc(m[1], m[2]),
    }
}

fn note(pitch: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }
}

fn cc(tick: i64, cc: u8, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(cc), value }
}

/// An instrument track at `bpm` holding `clips`: (start, length, time-locked, sequence).
fn session(bpm: f64, clips: Vec<(Samples, Samples, bool, Sequence)>) -> (Session, TrackId, Vec<ClipId>) {
    let mut s = Session { tempo: TempoMap::new(bpm, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let mut ids = Vec::new();
    for (start, length, locked, seq) in clips {
        let id = s.new_clip_id();
        let mut c = Clip::midi(id, "m", start, length, seq);
        c.time_locked = locked;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        ids.push(id);
    }
    (s, t, ids)
}

/// `s` at a new tempo, its musical clips moved as the engine's retime moves them; a time-locked
/// clip stays where it is.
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

/// Where the record puts content tick `k` of a clip starting at sample `start` continued from `r`
/// under `old` to `at` under `new` (section 3: its tick at `r` lands on `at`, the new tempo from
/// there), computed apart from the entry, through the two maps, never rounding the base.
fn continued_at(old: &Session, new: &Session, start: Samples, r: Samples, at: Samples, k: i64) -> Samples {
    let sr = old.sample_rate;
    let q = old.tempo.samples_f_to_ticks_f(r as f64, sr) - old.tempo.samples_to_ticks(start, sr) as f64;
    let base = new.tempo.samples_f_to_ticks_f(at as f64, sr) - q;
    to_samples(new.tempo.ticks_f_to_samples_f(base + k as f64, sr))
}

/// A consumer of one track's clip events across sessions (the strip's with `rack`, or the external
/// output's without).
struct Consumer {
    t: TrackId,
    own: MidiOwnership,
    rack: bool,
    frame: u64,
    got: Vec<(Samples, Ev)>,
}

impl Consumer {
    fn new(s: &Session, t: TrackId, rack: bool) -> Self {
        Self { t, own: MidiOwnership::prepare(s, s.track(t).unwrap(), rack), rack, frame: 0, got: Vec::new() }
    }

    /// Plays `from..to` of `s` in blocks of `block` within 4096 samples of either end, of 1024 between.
    fn play(&mut self, s: &Session, from: Samples, to: Samples, block: usize) {
        let tr = s.track(self.t).unwrap();
        let mut pos = from;
        while pos < to {
            let near = pos - from < 4096 || to - pos <= 4096;
            let n = usize::try_from(to - pos).unwrap().min(if near { block } else { 1024 });
            let n = if near { n } else { n.min(usize::try_from(to - 4096 - pos).unwrap_or(n).max(1)) };
            let got = &mut self.got;
            owned_events(s, tr, &mut self.own, pos, n, self.frame, &mut |at, _, e| got.push((pos + at as i64, ev(e))));
            pos += n as i64;
            self.frame += n as u64;
        }
    }

    /// An adoption that re-anchors: `old` played to `was`, `new` plays on from `at`.
    fn re_anchor(&mut self, old: &Session, new: &Session, was: Samples, at: Samples) {
        let mut shell = MidiOwnership::prepare(new, new.track(self.t).unwrap(), self.rack);
        self.own.carry_into(&mut shell, old, new, self.t, was);
        self.own = shell;
        self.own.re_anchor(old, new, new.track(self.t).unwrap(), was, at);
    }

    /// An adoption with no re-anchor: `new` after `old`, the next block from `at`.
    fn adopt(&mut self, old: &Session, new: &Session, at: Samples) {
        let mut shell = MidiOwnership::prepare(new, new.track(self.t).unwrap(), self.rack);
        self.own.carry_into(&mut shell, old, new, self.t, at);
        self.own = shell;
    }

    fn count(&self, e: Ev) -> usize {
        self.got.iter().filter(|g| g.1 == e).count()
    }

    fn when(&self, e: Ev) -> Vec<Samples> {
        self.got.iter().filter(|g| g.1 == e).map(|g| g.0).collect()
    }
}

/// The record's finding case (section 3, revision 6): 120 BPM, a time-locked clip at 9 s with notes
/// from its tick 1920 (2 beats in, at 10 s) every beat; R = 10 s with the first on not yet sent;
/// 120 to 60 BPM, so R' = 20 s. The clip still starts at 9 s, where the document now puts that note
/// at 11 s. The on goes once at R' and the clip goes on from there at 60 BPM, one note a second;
/// nothing of the clip's next 9 beats is sent at once. On the instrument path's consumer and the
/// external output's. Base failure: no entry; the cursor sits at R' under the new plan, the first
/// notes are never sent and the rest come at the document's places. Control: `make_entries`
/// returns false at once.
#[test]
fn a_time_locked_midi_clip_sounding_at_a_slowdown_continues_from_its_own_tick() {
    let notes = (0..10).map(|k| note(50 + k as u8, 1_920 + 960 * k, 480)).collect::<Vec<_>>();
    let (old, t, ids) = session(120.0, vec![(432_000, 48_000 * 20, true, Sequence { notes: notes.into(), ..Default::default() })]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    assert_eq!(at, 960_000);
    for rack in [true, false] {
        for block in BLOCKS {
            let label = format!("block {block}, rack {rack}");
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            c.re_anchor(&old, &new, r, at);
            assert_eq!(c.own.entry_ids()[0], Some(ids[0]), "{label}: the clip is continued");
            c.play(&new, at, at + 48_000 * 11, block);
            for k in 0..10u8 {
                let on = continued_at(&old, &new, 432_000, r, at, 1_920 + 960 * i64::from(k));
                assert_eq!(c.when(Ev::On(50 + k)), vec![on], "{label}: note {k} once at its continued place");
                assert_eq!(on, 960_000 + 48_000 * i64::from(k), "{label}: one a second at 60 BPM");
                assert_eq!(c.count(Ev::Off(50 + k)), 1, "{label}: note {k} ends");
            }
            assert_eq!(c.got.iter().filter(|g| g.0 == at).count(), 1, "{label}: nothing at once at R': {:?}", &c.got[..4.min(c.got.len())]);
        }
    }
}

/// A note sounding across the edit (its on sent before R) ends at its own tick at the new tempo
/// (section 2: the clip plays on from where it was in its own content), once, never at R'; and the
/// ownership reports its off as owed, which keeps it sounding through the #556 edit release that
/// follows every adoption. Base failure: the off at the document's new place for it (before R':
/// owed at once at R'). Controls: `owed_offs` skips entry slots (the note is not reported); for
/// the timing, `rebase` and `make` place by the old base.
#[test]
fn a_continued_clips_note_sounding_across_the_edit_ends_at_its_own_tick() {
    let (old, t, _) = session(120.0, vec![(432_000, 48_000 * 20, true, Sequence { notes: vec![note(60, 960, 2_880)].into(), ..Default::default() })]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        assert_eq!(c.when(Ev::On(60)), vec![456_000], "block {block}: on before the edit");
        c.re_anchor(&old, &new, r, at);
        let mut owed = Vec::new();
        crate::midi_own::owed_offs(&new, new.track(t).unwrap(), &c.own, |_, pitch, _| owed.push(pitch));
        assert_eq!(owed, vec![60], "block {block}: its off is owed, so the edit release keeps it");
        c.play(&new, at, at + 48_000 * 4, block);
        let off = continued_at(&old, &new, 432_000, r, at, 3_840);
        assert_eq!(c.when(Ev::Off(60)), vec![off], "block {block}: ends once at its own tick");
        assert_eq!(off, 960_000 + 96_000, "block {block}: two beats at 60 BPM after R'");
        assert_eq!(c.count(Ev::On(60)), 1, "block {block}: not struck again");
    }
}

/// A sustain pedal held across the edit goes up at its own tick at the new tempo, once; one the
/// clip holds at its end is released at the entry's end. Base failure: the up at the document's new
/// place (before R': owed at once). Control: the release block in `visit` removed (the pedal held at
/// the clip's end stays down).
#[test]
fn a_held_pedal_across_the_edit_goes_up_at_its_own_tick_and_one_held_at_the_end_is_released() {
    let ctrls = vec![cc(960, CC_SUSTAIN, 127), cc(3_840, CC_SUSTAIN, 0), cc(4_800, CC_SUSTAIN, 127)];
    // The clip ends 4 s in under the old plan (content tick 7680).
    let (old, t, _) = session(120.0, vec![(432_000, 192_000, true, Sequence { ctrls, ..Default::default() })]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 48_000 * 8, block);
        let up = Ev::Cc(CC_SUSTAIN, 0);
        let (first_up, end) = (continued_at(&old, &new, 432_000, r, at, 3_840), continued_at(&old, &new, 432_000, r, at, 7_680));
        assert_eq!(c.when(up), vec![first_up, end], "block {block}: up at its own tick, then released at the entry's end");
        let downs = vec![456_000, continued_at(&old, &new, 432_000, r, at, 4_800)];
        assert_eq!(c.when(Ev::Cc(CC_SUSTAIN, 127)), downs, "block {block}: each down once");
        assert!(c.own.entry_ids()[0].is_none(), "block {block}: the entry ended");
        assert!(c.own.holding(), "block {block}: its clip stays suppressed until the next clearing change");
    }
}

/// A controller ramp (CC 1 every 48 ticks across R) continues in time with the clip's own ticks:
/// every value once, in order, none doubled or skipped, each at its continued place. Base failure:
/// the points between the document's new place and R' are lost. Control: `visit` placing by the
/// clip start's whole tick under the plan in force instead of the entry's base.
#[test]
fn a_controller_ramp_continues_in_time_with_the_clips_ticks() {
    let ctrls = (0..80).map(|i| cc(48 * i, 1, i as i32)).collect();
    let (old, t, _) = session(120.0, vec![(432_000, 48_000 * 20, true, Sequence { ctrls, ..Default::default() })]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 48_000 * 4, block);
        let values: Vec<u8> = c.got.iter().filter_map(|g| if let Ev::Cc(1, v) = g.1 { Some(v) } else { None }).collect();
        assert_eq!(values, (0..80u8).collect::<Vec<_>>(), "block {block}: every value once, in order");
        for (i, g) in c.got.iter().filter(|g| matches!(g.1, Ev::Cc(1, _))).enumerate().skip(41) {
            assert_eq!(g.0, continued_at(&old, &new, 432_000, r, at, 48 * i as i64), "block {block}: point {i} at its continued place");
        }
    }
}

/// Two edits in a row while the clip is continued: the read point stays continuous in the clip's
/// own coordinate through both (120 to 60, then 60 to 90 BPM): every note once, in order, each after
/// the second edit at the place the second re-anchor gives its tick. Base failure: the clip jumps
/// (notes lost) at each edit. Control: `rebase` not called (the second edit keeps the first base
/// under the newer map).
#[test]
fn two_tempo_edits_in_a_row_keep_the_continued_clips_read_point() {
    let notes = (0..12).map(|k| note(40 + k as u8, 1_920 + 480 * k, 240)).collect::<Vec<_>>();
    let (old, t, _) = session(120.0, vec![(432_000, 48_000 * 30, true, Sequence { notes: notes.into(), ..Default::default() })]);
    let mid = retimed(&old, 60.0);
    let last = retimed(&mid, 90.0);
    let (r, at) = (480_000, converted(&old, &mid, 480_000));
    let (r2, at2) = (at + 60_000, converted(&mid, &last, at + 60_000));
    let sr = old.sample_rate;
    // The read point at r2 in the clip's ticks, and the base the second re-anchor gives it.
    let q1 = old.tempo.samples_f_to_ticks_f(r as f64, sr) - old.tempo.samples_to_ticks(432_000, sr) as f64;
    let base1 = mid.tempo.samples_f_to_ticks_f(at as f64, sr) - q1;
    let q2 = mid.tempo.samples_f_to_ticks_f(r2 as f64, sr) - base1;
    let base2 = last.tempo.samples_f_to_ticks_f(at2 as f64, sr) - q2;
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &mid, r, at);
        c.play(&mid, at, r2, block);
        c.re_anchor(&mid, &last, r2, at2);
        c.play(&last, at2, at2 + 48_000 * 6, block);
        let ons: Vec<u8> = c.got.iter().filter_map(|g| if let Ev::On(p) = g.1 { Some(p) } else { None }).collect();
        assert_eq!(ons, (40..52u8).collect::<Vec<_>>(), "block {block}: every note once, in order");
        for k in 0..12i64 {
            let tick = 1_920 + 480 * k;
            if (tick as f64) > q2 + 1.0 {
                let want = to_samples(last.tempo.ticks_f_to_samples_f(base2 + tick as f64, sr));
                assert_eq!(c.when(Ev::On(40 + k as u8)), vec![want], "block {block}: note {k} at its place after the second edit");
            }
        }
    }
}

/// An edit then a locate: the locate (a clearing change) ends the entry and the suppression, and
/// the clip plays where the document puts it from there. Base failure: none (no entry on the base;
/// it guards the clearing). Control: `MidiOwnership::clear` keeps the entries.
#[test]
fn a_locate_after_a_tempo_edit_returns_the_time_locked_clip_to_the_document() {
    let notes = (0..20).map(|k| note(40 + k as u8, 960 * k, 240)).collect::<Vec<_>>();
    let (old, t, _) = session(120.0, vec![(432_000, 48_000 * 30, true, Sequence { notes: notes.into(), ..Default::default() })]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 4_096, block);
        // The jump: every clearing hook calls this.
        c.own.clear();
        assert!(c.own.entry_ids().iter().all(Option::is_none) && !c.own.holding(), "block {block}: cleared");
        c.got.clear();
        let to = 432_000 + 48_000 * 5;
        c.play(&new, to, to + 48_000 * 2, block);
        // The document's places at 60 BPM: the clip's tick 0 at 9 s, a note a second.
        let first = c.got.iter().find(|g| matches!(g.1, Ev::On(_))).copied();
        assert_eq!(first, Some((to, Ev::On(45))), "block {block}: from the document's place");
    }
}

/// A continued clip ends where the plan in force places the next clip of its playlist (a
/// time-locked neighbor the slowdown leaves in place): its sounding note is cut and the pedal it
/// holds released there, before the next clip's first note at the same sample; nothing of it after
/// that point sounds, while what lies before it in the clip's continued time does. Base failure: no
/// entry; the note at the clip's tick 2400 (which the document now puts before R') is never sent.
/// Control: `refresh` leaves `until` at `Samples::MAX` (note 63 sounds after A's end).
#[test]
fn a_continued_midi_clip_ending_at_the_next_clip_releases_its_notes_and_pedals() {
    let notes = vec![note(60, 0, 7_000), note(61, 2_400, 240), note(63, 3_840, 240)];
    let a = Sequence { notes: notes.into(), ctrls: vec![cc(0, CC_SUSTAIN, 127)] };
    let b = Sequence { notes: vec![note(62, 0, 480)].into(), ..Default::default() };
    let (old, t, _) = session(120.0, vec![(48_000, 192_000, true, a), (240_000, 240_000, true, b)]);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    assert_eq!(at, 192_000);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, 480_000, block);
        let at_b: Vec<Ev> = c.got.iter().filter(|g| g.0 == 240_000).map(|g| g.1).collect();
        assert_eq!(at_b, vec![Ev::Off(60), Ev::Cc(CC_SUSTAIN, 0), Ev::On(62)], "block {block}: A ends, then B begins");
        // A's tick 2400 in its continued time: (1920 + 2400) ticks at 60 BPM.
        assert_eq!(c.when(Ev::On(61)), vec![216_000], "block {block}: A plays on before B");
        assert_eq!(c.count(Ev::On(63)), 0, "block {block}: nothing of A after its end");
        assert_eq!(c.count(Ev::Off(60)), 1, "block {block}: cut once");
    }
}

/// The same cut exactly on a block boundary (review r2): the blocks before the next clip end at it,
/// at every block size (each size's own blocks within 4096 samples of it), and the next block
/// begins there. The block ending at the cut sends nothing of A's end (the off lies at the cut, not
/// before it); the block from the cut sends A's off, then its pedal release, then B's on, once each.
/// Base failure: as the case above. Control: `settle` drops the entry when its end lies at the
/// block's end (`stop + o <= end`): the off and the release are never sent.
#[test]
fn a_continued_midi_clip_cut_on_a_block_boundary_ends_once_in_order_at_every_block_size() {
    let notes = vec![note(60, 0, 7_000), note(61, 2_400, 240), note(63, 3_840, 240)];
    let a = Sequence { notes: notes.into(), ctrls: vec![cc(0, CC_SUSTAIN, 127)] };
    let b = Sequence { notes: vec![note(62, 0, 480)].into(), ..Default::default() };
    let (old, t, _) = session(120.0, vec![(48_000, 192_000, true, a), (240_000, 240_000, true, b)]);
    let new = retimed(&old, 60.0);
    let (r, at) = (96_000, converted(&old, &new, 96_000));
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, 240_000, block);
        assert!(c.got.iter().all(|g| g.0 < 240_000), "block {block}: nothing at or after the cut before it");
        assert_eq!(c.count(Ev::Off(60)), 0, "block {block}: A's note still sounding at the block's end");
        c.play(&new, 240_000, 480_000, block);
        let at_b: Vec<Ev> = c.got.iter().filter(|g| g.0 == 240_000).map(|g| g.1).collect();
        assert_eq!(at_b, vec![Ev::Off(60), Ev::Cc(CC_SUSTAIN, 0), Ev::On(62)], "block {block}: A ends, then B begins");
        assert_eq!((c.count(Ev::Off(60)), c.count(Ev::On(63))), (1, 0), "block {block}: cut once, nothing of A after");
    }
}

/// The external output's path (`external_midi_events_owned` over its own ownership) continues the
/// clip as the instrument path does: the finding's first note once at R', the next a second later.
/// Base failure: the first notes lost. Control: as the finding's case.
#[test]
fn the_external_output_continues_a_time_locked_clip() {
    let notes = (0..3).map(|k| note(50 + k as u8, 1_920 + 960 * k, 480)).collect::<Vec<_>>();
    let (mut old, t, _) = session(120.0, vec![(432_000, 48_000 * 20, true, Sequence { notes: notes.into(), ..Default::default() })]);
    old.track_mut(t).unwrap().midi_output = transit_model::MidiOutput::External {
        port: transit_model::MidiOutPort::default(),
        channel: transit_model::MidiOutChannel::AsRecorded,
        offset_ms: 0.0,
    };
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    for block in BLOCKS {
        let walk = |s: &Session, own: &mut MidiOwnership, from: Samples, to: Samples, got: &mut Vec<(Samples, Vec<u8>)>| {
            let mut pos = from;
            while pos < to {
                let n = usize::try_from(to - pos).unwrap().min(block);
                crate::external_midi::external_midi_events_owned(s, s.track(t).unwrap(), own, pos, n, 0, false, |e| {
                    got.push((pos + e.offset as i64, e.message().to_vec()));
                });
                pos += n as i64;
            }
        };
        let mut own = MidiOwnership::prepare(&old, old.track(t).unwrap(), false);
        let mut got = Vec::new();
        walk(&old, &mut own, r - 4_096, r, &mut got);
        let mut shell = MidiOwnership::prepare(&new, new.track(t).unwrap(), false);
        own.carry_into(&mut shell, &old, &new, t, r);
        own = shell;
        own.re_anchor(&old, &new, new.track(t).unwrap(), r, at);
        walk(&new, &mut own, at, at + 48_000 * 3, &mut got);
        let ons: Vec<(Samples, u8)> = got.iter().filter(|g| g.1[0] & 0xF0 == 0x90 && g.1[2] > 0).map(|g| (g.0, g.1[1])).collect();
        assert_eq!(ons, vec![(960_000, 50), (1_008_000, 51), (1_056_000, 52)], "block {block}");
    }
}

/// Layered MIDI clips (review r2): an ordinary MIDI clip sounding at R alongside a continued
/// time-locked clip is a layer, not the entry's next clip, so it never ends the entry; both play
/// on, the layer at its musical places. The finding case's time-locked clip (120 to 60 BPM at
/// 10 s, R' = 20 s) under a musical clip from 0 s (30 s) whose notes, from its tick 19 680 (just
/// after R) every beat, land at 20.5 s on. Base failure: the layer, under the playhead at R', was
/// taken as the next clip; the entry ended at R' and the time-locked clip fell silent. Control:
/// `layers_of` returns no layers.
#[test]
fn a_midi_clip_layered_over_a_continued_time_locked_clip_does_not_end_its_entry() {
    let locked = (0..4).map(|k| note(50 + k as u8, 1_920 + 960 * k, 480)).collect::<Vec<_>>();
    let layer = (0..4).map(|k| note(80 + k as u8, 19_680 + 960 * k, 240)).collect::<Vec<_>>();
    let (old, t, ids) = session(
        120.0,
        vec![
            (0, 48_000 * 30, false, Sequence { notes: layer.into(), ..Default::default() }),
            (432_000, 48_000 * 20, true, Sequence { notes: locked.into(), ..Default::default() }),
        ],
    );
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    assert_eq!(at, 960_000);
    for rack in [true, false] {
        for block in BLOCKS {
            let label = format!("block {block}, rack {rack}");
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            c.re_anchor(&old, &new, r, at);
            assert!(c.own.entry_ids().contains(&Some(ids[1])), "{label}: the time-locked clip is continued");
            c.play(&new, at, at + 48_000 * 5, block);
            for k in 0..4u8 {
                let on = continued_at(&old, &new, 432_000, r, at, 1_920 + 960 * i64::from(k));
                assert_eq!(c.when(Ev::On(50 + k)), vec![on], "{label}: the continued clip's note {k} once at its place");
                // The layer at its musical place: tick 19 680 + 960 k at 60 BPM (50 samples a tick).
                assert_eq!(c.when(Ev::On(80 + k)), vec![50 * (19_680 + 960 * i64::from(k))], "{label}: the layer's note {k} once at its place");
            }
        }
    }
}

/// ADR 0066 section 7, the entry capacity (judge G, ruled required 2026-12-12): three time-locked
/// MIDI clips sounding together at a slowdown (120 to 60 BPM at 10 s, R' = 20 s; the clips from 9,
/// 9.25 and 9.5 s, 20 s each, notes every beat from their tick 1 920) are all continued, and every
/// note of each sounds once at its continued place, on the instrument path and the external output.
/// Base failure (two slots): the third clip is not continued, its notes jump with the playhead.
/// Control: `ENTRIES` back to 2.
#[test]
fn three_time_locked_midi_clips_sounding_at_a_tempo_edit_are_all_continued() {
    let starts = [432_000i64, 444_000, 456_000];
    let clips = starts
        .iter()
        .enumerate()
        .map(|(j, &start)| {
            let notes = (0..4).map(|k| note(40 + 10 * j as u8 + k as u8, 1_920 + 960 * k, 240)).collect();
            (start, 48_000 * 20, true, Sequence { notes, ..Default::default() })
        })
        .collect();
    let (old, t, ids) = session(120.0, clips);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    for rack in [true, false] {
        for block in BLOCKS {
            let label = format!("block {block}, rack {rack}");
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            c.re_anchor(&old, &new, r, at);
            for id in &ids {
                assert!(c.own.entry_ids().contains(&Some(*id)), "{label}: clip {id:?} continued");
            }
            c.play(&new, at, at + 48_000 * 5, block);
            for (j, &start) in starts.iter().enumerate() {
                for k in 0..4u8 {
                    let on = continued_at(&old, &new, start, r, at, 1_920 + 960 * i64::from(k));
                    assert_eq!(c.when(Ev::On(40 + 10 * j as u8 + k)), vec![on], "{label}: clip {j}'s note {k} once at its place");
                }
            }
        }
    }
}

/// A looped time-locked clip continued (review r2: `spans`, `cycles` and `pedals_held` were not
/// exercised): a two-beat loop (1920 ticks, from the clip's start) holding a note at its start (60),
/// a note from tick 1800 across the seam (61), and the sustain pedal down at 960 and up at 1440.
/// 120 to 60 BPM at R = 470 000 (content tick 1520, inside the first pass). The clip goes on from
/// there through its repeats at the new tempo: each event of each repeat once, at its content tick
/// (repeat j's tick t at j x 1920 + t) through the record's formula, in order; every note ends
/// once, after its on; nothing of the first pass before R is sent. Base failure: no entry for a
/// looped clip (the cursor at R' under the new plan; the first notes lost and the rest at the
/// document's places). Control: `make_entries` returns false.
#[test]
fn a_looped_time_locked_midi_clip_continues_through_its_repeats_with_a_note_across_the_seam_and_a_pedal() {
    let notes = vec![note(60, 0, 240), note(61, 1_800, 240)];
    let seq = Sequence { notes: notes.into(), ctrls: vec![cc(960, CC_SUSTAIN, 127), cc(1_440, CC_SUSTAIN, 0)] };
    let (mut old, t, _) = session(120.0, vec![(432_000, 48_000 * 20, true, seq)]);
    old.track_mut(t).unwrap().playlist_mut().unwrap().clips[0].looping = Some(transit_model::ClipLoop { start: 0, end: 48_000 });
    let new = retimed(&old, 60.0);
    let (r, at) = (470_000, converted(&old, &new, 470_000));
    assert_eq!(at, 940_000);
    let place = |k: i64| continued_at(&old, &new, 432_000, r, at, k);
    for block in BLOCKS {
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        let before = c.got.len();
        c.re_anchor(&old, &new, r, at);
        c.play(&new, at, at + 48_000 * 4, block);
        let after = &c.got[before..];
        let label = format!("block {block}");
        // Content ticks 1520 to 5360: 61 at 1800 and 3720, 60 at 1920 and 3840; the pedal down at
        // 2880 and 4800, up at 3360 and 5280.
        let when = |e: Ev| after.iter().filter(|g| g.1 == e).map(|g| g.0).collect::<Vec<_>>();
        assert_eq!(when(Ev::On(61)), vec![place(1_800), place(3_720)], "{label}: the seam note in each repeat");
        assert_eq!(when(Ev::On(60)), vec![place(1_920), place(3_840)], "{label}: the loop's first note in each repeat");
        assert_eq!(when(Ev::Cc(CC_SUSTAIN, 127)), vec![place(2_880), place(4_800)], "{label}: the pedal down in each repeat");
        assert_eq!(when(Ev::Cc(CC_SUSTAIN, 0)), vec![place(3_360), place(5_280)], "{label}: the pedal up in each repeat");
        for p in [60u8, 61] {
            let (ons, offs) = (when(Ev::On(p)), when(Ev::Off(p)));
            assert_eq!(ons.len(), offs.len(), "{label}: note {p} ends as often as it starts: {after:?}");
            assert!(ons.iter().zip(&offs).all(|(on, off)| on < off), "{label}: note {p}, each off after its on");
        }
        let mut sorted = after.to_vec();
        sorted.sort_by_key(|g| g.0);
        assert_eq!(sorted.iter().map(|g| g.0).collect::<Vec<_>>(), after.iter().map(|g| g.0).collect::<Vec<_>>(), "{label}: in order");
    }
}

/// A timebase change while an entry plays (review r2: the retirement folded into the entries'
/// commit had no test of its own): a continued time-locked clip holding the sustain pedal down
/// (down at its tick 960, before R; up at 9600) is on a track switched to the samples timebase two
/// seconds after the edit. The adoption retires every cursor of the track (section 7: its state is
/// cleared there): the entry ends, the pedal the clip held goes up once at the next block's start,
/// and nothing of the entry sounds after it. Base failure (before the retirement): the entry went
/// on under a track that no longer takes entries. Control: `same` in `carry_into` ignores the
/// timebase.
#[test]
fn a_timebase_change_while_an_entry_plays_ends_it_and_releases_its_pedal_once() {
    let notes = (0..10).map(|k| note(50 + k as u8, 1_920 + 960 * k, 480)).collect::<Vec<_>>();
    let seq = Sequence { notes: notes.into(), ctrls: vec![cc(960, CC_SUSTAIN, 127), cc(9_600, CC_SUSTAIN, 0)] };
    let (old, t, ids) = session(120.0, vec![(432_000, 48_000 * 20, true, seq)]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    let mut samples = new.clone();
    samples.track_mut(t).unwrap().ticks_timebase = false;
    let switch = at + 96_000;
    for block in BLOCKS {
        let label = format!("block {block}");
        let mut c = Consumer::new(&old, t, true);
        c.play(&old, 0, r, block);
        assert_eq!(c.count(Ev::Cc(CC_SUSTAIN, 127)), 1, "{label}: the pedal went down before R");
        c.re_anchor(&old, &new, r, at);
        assert_eq!(c.own.entry_ids()[0], Some(ids[0]), "{label}: continued");
        c.play(&new, at, switch, block);
        let before = c.got.len();
        let mut shell = MidiOwnership::prepare(&samples, samples.track(t).unwrap(), true);
        c.own.carry_into(&mut shell, &new, &samples, t, switch);
        c.own = shell;
        assert!(c.own.entry_ids().iter().all(Option::is_none), "{label}: the entry ends with the track's cursors");
        c.play(&samples, switch, switch + 1_024, block);
        let after = &c.got[before..];
        let ups: Vec<Samples> = after.iter().filter(|g| g.1 == Ev::Cc(CC_SUSTAIN, 0)).map(|g| g.0).collect();
        assert_eq!(ups, vec![switch], "{label}: the held pedal goes up once at the switch: {after:?}");
    }
}

/// ADR 0071 C1 for a continued clip (ADR 0066 sections 3 and 7, the shared walk's seeds): at one
/// content tick after the edit, a note-off, a bank select (MSB, LSB), a program, a controller, a
/// note-on and its poly pressure, stored against that order, go at their one continued sample as
/// off, bank MSB, bank LSB, program, controller, on, poly pressure, on both consumers at every block
/// size. Base failure (the entry's two passes): off, on, then the controllers in stored order.
/// Control: the walk's sort without the rank (`(item.at, order)`).
#[test]
fn a_continued_clips_events_at_one_sample_keep_the_same_time_order() {
    let k = 2_880;
    let ctrls = vec![
        CtrlEvent { tick: k, channel: 0, kind: CtrlKind::PolyPressure(70), value: 50 },
        cc(k, 1, 64),
        CtrlEvent { tick: k, channel: 0, kind: CtrlKind::Program, value: 5 },
        cc(k, 32, 2),
        cc(k, 0, 1),
    ];
    let notes = vec![note(60, 2_400, 480), note(70, k, 480)];
    let (old, t, ids) = session(120.0, vec![(432_000, 48_000 * 20, true, Sequence { notes: notes.into(), ctrls })]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    let when = continued_at(&old, &new, 432_000, r, at, k);
    let expected = vec![Ev::Off(60), Ev::Cc(0, 1), Ev::Cc(32, 2), Ev::Cc(5, 0), Ev::Cc(1, 64), Ev::On(70), Ev::Cc(70, 50)];
    for rack in [true, false] {
        for block in BLOCKS {
            let label = format!("block {block}, rack {rack}");
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            c.re_anchor(&old, &new, r, at);
            assert_eq!(c.own.entry_ids()[0], Some(ids[0]), "{label}: the clip is continued");
            c.play(&new, at, when + 4096, block);
            let there: Vec<Ev> = c.got.iter().filter(|g| g.0 == when).map(|g| g.1).collect();
            assert_eq!(there, expected, "{label}: the same-time order at the continued sample");
        }
    }
}

/// Section 7, a layer an edit moves (the judge's case on review of the layers): time-locked clip A
/// at 9 s is continued at a 120 to 60 BPM edit at 10 s (R' = 20 s), and ordinary clip B, sounding
/// with it at the edit, is its layer. A later edit moves B, same clip, to start at 22 s, after the
/// playhead: B is now A's next clip, so A's note 60 (its ticks 2880 to 5760, 21 s to 24 s) is cut
/// at 22 s, before B's note-on there, once, on both consumers at every block size. Base failure:
/// the copied layer still exempts B, so the off comes at 24 s, after B's on. Control:
/// `revalidate_layers` keeps every layer.
#[test]
fn a_layer_an_edit_moves_after_the_playhead_ends_the_continued_clip_at_its_start() {
    let a = Sequence { notes: vec![note(60, 2_880, 2_880)].into(), ..Default::default() };
    let b = Sequence { notes: vec![note(67, 0, 480)].into(), ..Default::default() };
    let (old, t, ids) = session(120.0, vec![(432_000, 48_000 * 20, true, a), (384_000, 48_000 * 10, false, b)]);
    let new = retimed(&old, 60.0);
    let (r, at) = (480_000, converted(&old, &new, 480_000));
    let mut moved = new.clone();
    let b_at = 1_056_000;
    moved.track_mut(t).unwrap().playlist_mut().unwrap().clips[1].start = b_at;
    for rack in [true, false] {
        for block in BLOCKS {
            let label = format!("block {block}, rack {rack}");
            let mut c = Consumer::new(&old, t, rack);
            c.play(&old, 0, r, block);
            c.re_anchor(&old, &new, r, at);
            assert_eq!(c.own.entry_ids()[0], Some(ids[0]), "{label}: A is continued");
            c.play(&new, at, at + 1_024, block);
            c.adopt(&new, &moved, at + 1_024);
            c.play(&moved, at + 1_024, b_at + 4_096, block);
            assert_eq!(c.when(Ev::On(60)), vec![1_008_000], "{label}: A's note at its continued place");
            assert_eq!(c.when(Ev::Off(60)), vec![b_at], "{label}: cut once at B's new start");
            let (off, on) = (c.got.iter().position(|g| g.1 == Ev::Off(60)), c.got.iter().rposition(|g| g.1 == Ev::On(67)));
            assert!(off < on, "{label}: the cut before B's note-on: {:?}", c.got);
        }
    }
}
