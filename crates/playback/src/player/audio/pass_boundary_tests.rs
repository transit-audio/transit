//! The boundaries of a pass over a followed clock, through the callback: the harness of `follow_tests` (the
//! follower, the callback's slot, `Audio::fill` block by block) with the records installed. Where a boundary
//! says playback was is checked against the playhead the callback published meanwhile and against the
//! master's own time line, neither of which reads the records.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, Run};
use super::*;
use crate::player::audio::pass_publication::Known;
use std::collections::HashMap;
use transit_mix::EngineEpoch;
use transit_time::TempoMap;

const MS: u64 = 1_000_000;

/// The master's Clocks at `bpm` until `until` (ms from [`BASE`]), and `events` at theirs.
fn master(bpm: f64, until: u64, events: &[(u64, Ev)]) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * bpm);
    let mut out: Vec<(u64, Ev)> =
        (0..).map(|k| BASE + (f64::from(k) * period) as u64).take_while(|t| *t < BASE + until * MS).map(|t| (t, Ev::Clock)).collect();
    out.extend(events.iter().map(|(ms, e)| (BASE + ms * MS, *e)));
    out.sort_by_key(|(t, _)| *t);
    out
}

/// A 120 BPM session under a master, with a pass held for its first Start.
struct Recorded {
    run: Run,
    script: Vec<(u64, Ev)>,
    start: start::Control,
    ticket: start::Ticket,
    staging: Option<Staging>,
    readers: HashMap<u64, [Reader; 2]>,
    known: Known,
    input: Arc<InputHistory>,
    /// After each callback: its next output frame, the session sample published for it, whether that frame
    /// presents playback (not so while the converter leads in), and the input frames received before that callback.
    seen: Vec<(u64, Samples, bool, u64)>,
}

/// The published playhead reads the timeline's whole sample, so between two rates it lags by up to one render
/// frame (1.25 samples of the session at 150 BPM over 120), and is rounded to a sample.
const ROUNDED: f64 = 1.76;

/// Input frames received between two callbacks.
const RECEIVED: usize = 100;

impl Recorded {
    fn new(script: Vec<(u64, Ev)>, device_rate: u32, callback: usize, installed: bool) -> Self {
        let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
        s.edit.click = true;
        let mut run = Run::with_device(Presentation::Map, s, device_rate);
        let (mut start, publisher) = start::pair(EngineEpoch(1));
        run.audio.transport.record_start = publisher;
        let input = Arc::new(InputHistory::new(48_000, 1));
        let staging = installed.then(|| {
            let (boundaries, staging) = boundaries();
            run.audio.set_pass_boundaries(boundaries);
            staging
        });
        run.block(&[], false);
        run.callback = callback;
        let ticket = start.prepare().unwrap().ticket();
        let mut pass = Self { run, script, start, ticket, staging, readers: HashMap::new(), known: Known::default(), input, seen: Vec::new() };
        pass.stage(ticket);
        pass.until(100);
        pass.send(Command::Record { ticket, from: Some(0), end: None, looped: None, count_in: None });
        pass
    }

    fn stage(&mut self, ticket: start::Ticket) {
        if let Some(staging) = &mut self.staging {
            self.readers.insert(ticket.sequence(), staging.stage(ticket.sequence(), Some(Arc::clone(&self.input))).unwrap().0);
        }
    }

    /// The ticket of another Record, staged.
    fn next(&mut self) -> start::Ticket {
        let ticket = self.start.prepare().unwrap().ticket();
        self.stage(ticket);
        ticket
    }

    fn send(&mut self, command: Command) {
        self.run.control.send_action(command, true).unwrap();
    }

    /// Runs callbacks until the next one's first frame is presented `ms` after [`BASE`].
    fn until(&mut self, ms: u64) {
        while self.run.presented_at(self.run.next_frame()) < BASE + ms * MS {
            self.fill();
        }
    }

    /// One callback.
    fn fill(&mut self) {
        let received = (self.seen.len() * RECEIVED) as u64;
        self.input.write(received, &[0.0; RECEIVED]);
        self.run.block(&self.script, true);
        let audio = &self.run.audio;
        let playing = audio.transport.playing && audio.transport.hold.is_none();
        self.seen.push((self.run.next_frame(), audio.shared.read_position().unwrap().0, playing, received + RECEIVED as u64));
    }

    /// One callback after a fault: silence, and no error again.
    fn faulted_fill(&mut self) {
        let mut out = [1.0f32; 512];
        self.run.audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
        assert!(out.iter().all(|x| *x == 0.0));
    }

    /// The pass's records so far, from both rings.
    fn records(&mut self, ticket: start::Ticket) -> Vec<Boundary> {
        let [a, b] = self.readers.get_mut(&ticket.sequence()).unwrap().each_mut().map(|reader| {
            let mut out = Vec::new();
            let known = reader.read(|boundary| out.push(boundary));
            assert!(!known.incomplete);
            (out, known)
        });
        assert_eq!(a, b, "both readers are told the same");
        self.known = a.1;
        a.0
    }

    fn heard(&self, frame: u64) -> Heard {
        self.run.audio.transport.boundaries.as_ref().unwrap().history.at(frame)
    }

    /// Every position published while playing is what the history has for its frame, but for one published for
    /// a frame that a boundary then took.
    fn history_agrees(&self, records: &[Boundary]) -> usize {
        let mut checked = 0;
        for &(frame, sample, playing, _) in &self.seen {
            if !playing || frame >= self.run.next_frame() || records.iter().any(|r| r.output_frame == frame) {
                continue;
            }
            let Heard::Played { q, .. } = self.heard(frame) else { panic!("frame {frame}, published at {sample}: {:?}", self.heard(frame)) };
            // 120 BPM at 48 kHz: 1,000 samples a tick.
            assert!((q * 1000.0 - sample as f64).abs() <= ROUNDED, "frame {frame}: {} in the history, {sample} published", q * 1000.0);
            checked += 1;
        }
        checked
    }
}

/// The callback's side with a pass of ticket 1 latched, and its readers.
fn pair(input: Option<Arc<InputHistory>>) -> (Box<PassBoundaries>, [Reader; 2]) {
    let (mut callback, mut staging) = boundaries();
    let (readers, _events) = staging.stage(1, input).unwrap();
    assert!(callback.install(1));
    (callback, readers)
}

/// What a reader is given when the fill is over.
fn given(callback: &mut PassBoundaries, reader: &mut Reader) -> (Vec<Boundary>, Known) {
    callback.fill_ends(true);
    let mut out = Vec::new();
    let known = reader.read(|boundary| out.push(boundary));
    (out, known)
}

fn ends(records: &[Boundary]) -> Vec<(u16, &'static str)> {
    records
        .iter()
        .map(|r| {
            let what = match r.what {
                What::Begin { .. } => "begin",
                What::End { why: EndedBy::MasterStop, .. } => "stop",
                What::End { why: EndedBy::Restart, .. } => "restart",
                What::End { why: EndedBy::ClockLost, .. } => "lost",
                What::End { why: EndedBy::SourceGone, .. } => "gone",
                What::End { why: EndedBy::Closed, .. } => "closed",
                What::Close { .. } => "close",
            };
            (r.part, what)
        })
        .collect()
}

/// A Stop and, a pause later, a Continue; a Start with no Stop; Clocks that fail and a new Start; the
/// record-off. Each boundary is written where it was applied, whatever the device's rate, and says where
/// playback was: at 150 BPM over a session at 120, five quarters of the time that went by.
#[test]
fn each_boundary_says_where_and_when_playback_was_cut() {
    for (rate, callback) in [(48_000, 256), (44_100, 256), (96_000, 512), (44_100, 97), (48_000, 1024)] {
        let what = format!("{rate} Hz, {callback} frames");
        let mut script = master(150.0, 6_000, &[(500, Ev::Start), (1_700, Ev::Stop), (2_100, Ev::Continue), (3_000, Ev::Start), (4_600, Ev::Start)]);
        script.retain(|(t, e)| *e != Ev::Clock || !(BASE + 3_700 * MS..BASE + 4_550 * MS).contains(t));
        let mut pass = Recorded::new(script, rate, callback, true);
        pass.until(5_500);
        pass.send(Command::Recording(false));
        pass.until(5_600);
        let ticket = pass.ticket;
        let records = pass.records(ticket);
        eprintln!("{what}: {records:#?}");
        let want = [(0, "begin"), (0, "stop"), (1, "begin"), (1, "restart"), (2, "begin"), (2, "lost"), (3, "begin"), (3, "closed"), (3, "close")];
        assert_eq!(ends(&records), want, "{what}");
        assert_eq!(records.last().unwrap().what, What::Close { why: ClosedBy::RecordOff });
        assert!(records.windows(2).all(|w| w[0].output_frame <= w[1].output_frame), "{what}: in order");
        for r in &records {
            assert_eq!(r.ticket, ticket.sequence());
            let at = pass.run.presented_at(r.output_frame);
            assert!(r.host_ns.unwrap().abs_diff(at) < 2_000, "{what}: {r:?} is presented at {at}");
            // The callback that applied it is the first one to end past it, or the one before when a start
            // leads in.
            let k = pass.seen.partition_point(|s| s.0 <= r.output_frame);
            let received = r.input_seen.unwrap();
            assert!((k.saturating_sub(1)..=k).any(|k| pass.seen[k].3 == received), "{what}: {r:?} in callback {k}: {}", pass.seen[k].3);
        }
        for pair in records.chunks(2).take(4) {
            let (What::Begin { position: from }, What::End { position: to, .. }) = (pair[0].what, pair[1].what) else { panic!("{pair:?}") };
            let seconds = (pair[1].output_frame - pair[0].output_frame) as f64 / f64::from(rate);
            let played = (to - from) as f64 / 48_000.0;
            // When the Clocks fail, playback runs on for the beat it takes to say so, or holds.
            let lost = matches!(pair[1].what, What::End { why: EndedBy::ClockLost, .. });
            // A quarter of a tick at 120 BPM.
            let off = played - seconds * 1.25;
            assert!(
                off.abs() < 0.005_3 || lost && off < 0.0 && played > 0.7 * 1.25 - 0.03,
                "{what}: {played} s of the session in {seconds} s: {pair:?}"
            );
            // The playhead published for the frame before the cut.
            if let Some(s) = pass.seen.iter().find(|s| s.0 == pair[1].output_frame && s.2) {
                assert!((s.1 - to).abs() <= 2, "{what}: ends at {to}, {} published", s.1);
            }
            // After a record-off playback goes on, outside the pass.
            let after = pass.heard(pair[1].output_frame);
            let on = matches!(pair[1].what, What::End { why: EndedBy::Closed, .. }) && matches!(after, Heard::Played { part: None, .. });
            assert!(on || after == Heard::Stopped, "{what}: {after:?} after {pair:?}");
            let Heard::Played { part: Some(part), .. } = pass.heard(pair[0].output_frame) else { panic!("{what}: {pair:?}") };
            assert_eq!(part, pair[0].part);
            let Heard::Played { part: Some(part), q } = pass.heard(pair[1].output_frame - 1) else { panic!("{what}: {pair:?}") };
            assert!(part == pair[0].part && (q * 1000.0 - to as f64).abs() < 3.0, "{what}: the last frame at {q}, the end at {to}");
        }
        assert!(matches!(records[4].what, What::Begin { position } if position < 2_000), "{what}: a Start is from the top");
        assert!(pass.history_agrees(&records) > 100, "{what}");
        assert!(pass.run.measured().iter().all(|h| h.allocs == 0 && h.frees == 0), "{what}: the callback allocates");
    }
}

/// The master slows from 150 to 60 BPM at once: transit holds its blocks at the Clocks it has. The history
/// has the rates played, not those proposed, so it stays on the published playhead.
#[test]
fn a_block_the_follow_step_held_is_in_the_history_as_it_was_played() {
    for (rate, callback) in [(48_000, 256), (44_100, 128), (96_000, 256)] {
        let mut script: Vec<_> = master(150.0, 2_000, &[(500, Ev::Start)]);
        script.extend((0..80).map(|k| (BASE + 2_000 * MS + k * 41_666_667, Ev::Clock)));
        script.push((BASE + 5_000 * MS, Ev::Stop));
        script.sort_by_key(|(t, _)| *t);
        let mut pass = Recorded::new(script, rate, callback, true);
        pass.until(5_200);
        assert!(pass.run.audio.follow.held > 3, "{} blocks held", pass.run.audio.follow.held);
        let ticket = pass.ticket;
        let records = pass.records(ticket);
        assert_eq!(ends(&records), [(0, "begin"), (0, "stop")]);
        assert!(pass.history_agrees(&records) > 300);
    }
}

/// With the records installed and without them: the same output, bit for bit, the same playhead, the same
/// answers of the pass.
#[test]
fn the_records_change_nothing_that_is_played() {
    for (rate, callback) in [(48_000, 256), (44_100, 97)] {
        let events = [(500, Ev::Start), (1_200, Ev::Stop), (1_500, Ev::Continue), (2_100, Ev::Start)];
        let [with, without] = [true, false].map(|installed| {
            let mut pass = Recorded::new(master(150.0, 3_000, &events), rate, callback, installed);
            pass.until(1_000);
            let latched = (pass.run.audio.transport.follow_pass, pass.run.audio.transport.pass.map(start::Ticket::sequence));
            pass.until(3_000);
            assert_eq!(pass.run.audio.transport.boundaries.is_some(), installed);
            let bits: Vec<u32> = pass.run.left.iter().map(|x| x.to_bits()).collect();
            (bits, pass.seen, latched)
        });
        assert!(with.0.iter().any(|x| f32::from_bits(*x) != 0.0) && with.2.0.is_some());
        assert!(with == without);
    }
}

/// 256 parts with nobody reading all have their records. The start that would make one more closes them, so
/// they are complete and each part can be placed. Playback goes on, and the next pass counts from 0.
#[test]
fn as_many_parts_as_a_pass_may_have_fit_without_a_reader() {
    let restarts = u64::from(PARTS) - 1;
    let every = 60;
    let last = 500 + restarts * every;
    let events: Vec<(u64, Ev)> = (0..=restarts + 1).map(|k| (500 + k * every, Ev::Start)).collect();
    let mut pass = Recorded::new(master(300.0, last + 800, &events), 48_000, 256, true);
    pass.until(last + 50);
    let sequence = pass.ticket.sequence();
    pass.until(last + 300);
    assert!(pass.run.audio.transport.playing);
    let next = pass.next();
    pass.send(Command::Record { ticket: next, from: None, end: None, looped: None, count_in: None });
    pass.until(last + 400);
    for reader in pass.readers.get_mut(&sequence).unwrap() {
        let mut records = Vec::new();
        let known = reader.read(|r| records.push(r));
        assert!(known.closed && !known.incomplete, "all of 256 parts have records: {known:?}");
        assert_eq!(records.len(), 2 * usize::from(PARTS) + 1);
        for (k, r) in records.iter().enumerate().take(2 * usize::from(PARTS)) {
            assert_eq!((usize::from(r.part), matches!(r.what, What::Begin { .. })), (k / 2, k % 2 == 0), "record {k}");
        }
        let (end, close) = (records[records.len() - 2], records[records.len() - 1]);
        assert_eq!(close.what, What::Close { why: ClosedBy::TooManyParts });
        assert!(close.output_frame > end.output_frame, "at the start that is one too many");
    }
    let begun = pass.records(next);
    assert_eq!(ends(&begun), [(0, "begin")]);
    assert_eq!(begun[0].part, 0, "a pass counts its own parts");
}

/// Another Record while a pass plays ends and closes it, at the frame the new one begins; transit's Stop
/// closes that one. A pass that did not begin at a followed position has no records.
#[test]
fn a_pass_closes_where_the_next_one_begins_and_an_unfollowed_one_has_no_parts() {
    let mut pass = Recorded::new(master(150.0, 3_000, &[(500, Ev::Start)]), 44_100, 256, true);
    pass.until(1_000);
    let next = pass.next();
    pass.send(Command::Record { ticket: next, from: None, end: None, looped: None, count_in: None });
    pass.until(1_500);
    let ticket = pass.ticket;
    let first = pass.records(ticket);
    assert_eq!(ends(&first), [(0, "begin"), (0, "closed"), (0, "close")]);
    pass.run.control.stop().unwrap();
    pass.until(1_600);
    let second = pass.records(next);
    assert_eq!(ends(&second), [(0, "begin"), (0, "closed"), (0, "close")]);
    assert_eq!(second[2].what, What::Close { why: ClosedBy::Stop });
    let (What::End { position: ended, .. }, What::Begin { position: began }) = (first[1].what, second[0].what) else { panic!() };
    assert_eq!(first[1].output_frame, second[0].output_frame);
    assert_eq!(ended, began, "one frame has one position");
    assert_eq!(pass.heard(second[1].output_frame), Heard::Stopped);
    // The source goes; a Record then is transit's own.
    pass.run.audio.set_follow(None);
    let own = pass.next();
    pass.send(Command::Record { ticket: own, from: Some(0), end: None, looped: None, count_in: None });
    pass.until(1_700);
    assert!(pass.run.audio.transport.recording);
    assert_eq!(pass.records(own), []);
    assert!(pass.known.closed, "a pass with no parts");
}

/// A source that goes away ends the part; the host following none closes the pass. Following on with the source
/// missing, the pass waits.
#[test]
fn a_pass_closes_when_its_source_is_withdrawn_not_while_it_is_missing() {
    for owned in [true, false] {
        let mut pass = Recorded::new(master(150.0, 1_000, &[(500, Ev::Start)]), 48_000, 256, true);
        pass.run.audio.shared.follow_cycle.set_owned(owned);
        // The last Clock is in, so the follower publishes no more.
        pass.until(1_010);
        pass.run.source.withdraw();
        pass.until(1_100);
        let ticket = pass.ticket;
        let records = pass.records(ticket);
        let want: &[_] = if owned { &[(0, "begin"), (0, "gone")] } else { &[(0, "begin"), (0, "gone"), (0, "close")] };
        assert_eq!(ends(&records), want);
    }
}

/// A part whose start was still being led in to when it was cut short is empty, at the place it began.
#[test]
fn a_part_cut_short_before_its_first_frame_is_empty_where_it_began() {
    let (mut boundaries, [mut reader, _other]) = pair(None);
    let at = |output_frame| Moment { output_frame, host_ns: None };
    let place = |q: f64| (q * 1000.0) as Samples;
    boundaries.history.block(Block { first: 0, frames: 100, q: 1.0, v: 0.5 });
    boundaries.begin(Pass { ticket: 1, part: 0, from: 1_000, open: true }, at(0), &place);
    boundaries.stop(at(50), &place, EndedBy::MasterStop);
    boundaries.history.block(Block { first: 64, frames: 100, q: 7.0, v: 0.5 });
    boundaries.begin(Pass { ticket: 1, part: 1, from: 7_000, open: true }, at(64), &place);
    boundaries.stop(at(60), &place, EndedBy::MasterStop);
    let got: Vec<_> = given(&mut boundaries, &mut reader).0.iter().map(|r| (r.output_frame, r.what)).collect();
    assert_eq!(
        got,
        [
            (0, What::Begin { position: 1_000 }),
            (50, What::End { position: 26_000, why: EndedBy::MasterStop }),
            (64, What::Begin { position: 7_000 }),
            (60, What::End { position: 7_000, why: EndedBy::MasterStop }),
        ]
    );
    assert_eq!((boundaries.history.at(49), boundaries.history.at(64)), (Heard::Played { part: Some(0), q: 25.5 }, Heard::Stopped));
}

/// A ring with no room marks its pass, for both readers, as the fill is over. The rest goes on, and what the mark is
/// raised for counts against no other pass.
#[test]
fn a_record_that_finds_no_room_marks_its_pass() {
    let (mut callback, mut staging) = boundaries();
    let at = Moment { output_frame: 0, host_ns: None };
    let place = |_: f64| 0;
    let ([mut read, mut late], _) = staging.stage(1, None).unwrap();
    assert!(callback.install(1));
    for _ in 0..RECORDS / 2 {
        callback.begin(Pass { ticket: 1, part: 0, from: 0, open: true }, at, &place);
        callback.end(at, &place, EndedBy::MasterStop);
        assert!(!given(&mut callback, &mut read).1.incomplete);
    }
    callback.begin(Pass { ticket: 1, part: 0, from: 0, open: true }, at, &place);
    callback.close(at, &place, ClosedBy::Stop);
    let known = [&mut read, &mut late].map(|reader| given(&mut callback, reader).1);
    assert!(known.iter().all(|k| k.incomplete && k.closed), "{known:?}");
    let ([mut next, _], _) = staging.stage(2, None).unwrap();
    assert!(callback.install(2));
    callback.begin(Pass { ticket: 2, part: 0, from: 0, open: true }, at, &place);
    let (records, known) = given(&mut callback, &mut next);
    assert_eq!((records.len(), known.incomplete, known.closed), (1, false, false));
}

/// At any pair of rates and any cut into blocks, every output frame belongs to one block and reads it where the
/// published playhead does.
#[test]
fn every_output_frame_is_presented_by_one_block() {
    for (render, device) in
        [(48_000u64, 48_000u64), (48_000, 44_100), (48_000, 96_000), (44_100, 48_000), (96_000, 44_100), (48_000, 192_000), (48_000, 8_000)]
    {
        let rate = Rate::new(render, device).unwrap();
        let (num, den) = (i128::from(rate.numerator()), i128::from(rate.denominator()));
        for next_output in [0i128, 1, 77] {
            // What the timeline says at output frame `next_output` of playback that began at sample 1,000.
            let parts = next_output * num;
            let at = Position {
                sample: 1_000 + i64::try_from(parts.div_euclid(den)).unwrap(),
                fraction: parts.rem_euclid(den) as u64,
                denominator: den as u64,
            };
            let (mut offset, mut expected) = (0i64, None);
            for n in [1, 32, 7, 0, 64, 255, 1, 1, 128, 3] {
                let over = presented_over((offset, offset + n), (at, 1_000), rate);
                let first = next_output + over.first;
                assert_eq!(first, expected.unwrap_or(first), "{render}/{device}: no gap and no overlap");
                for frame in first..first + over.frames {
                    let read = frame * num;
                    assert!(
                        read >= i128::from(offset) * den && read < i128::from(offset + n) * den,
                        "{render}/{device}: frame {frame} in {offset}+{n}"
                    );
                    let into = over.into + (frame - first) as f64 * num as f64 / den as f64;
                    assert!((into - (read as f64 / den as f64 - offset as f64)).abs() < 1e-6);
                }
                expected = Some(first + over.frames);
                offset += n;
            }
        }
    }
}

/// A part begins at the frame that presents it, the first one after the converter's lead, and at the start's own
/// sample: the first part as every later one. Callbacks of one frame find that frame without the records.
#[test]
fn every_part_begins_at_the_frame_that_presents_its_start() {
    for rate in [48_000, 44_100, 96_000] {
        let events = [(500, Ev::Start), (800, Ev::Stop), (900, Ev::Continue), (1_200, Ev::Start)];
        let mut pass = Recorded::new(master(150.0, 1_500, &events), rate, 256, true);
        for (ms, frames) in [(480, 256), (540, 1), (880, 256), (940, 1), (1_180, 256), (1_240, 1)] {
            pass.run.callback = frames;
            pass.until(ms);
        }
        let ticket = pass.ticket;
        let records = pass.records(ticket);
        assert_eq!(ends(&records), [(0, "begin"), (0, "stop"), (1, "begin"), (1, "restart"), (2, "begin")]);
        // The first frame that presents each start, and the sample shown until then.
        let presented: Vec<_> = pass.seen.windows(2).filter(|w| w[1].2 && !w[0].2).map(|w| (w[1].0, w[0].1, w[1].1)).collect();
        assert_eq!(presented.len(), 3, "{rate} Hz");
        for (begin, (frame, held, shown)) in records.iter().step_by(2).zip(presented) {
            let What::Begin { position } = begin.what else { panic!("{begin:?}") };
            assert!(!matches!(pass.heard(begin.output_frame - 1), Heard::Played { .. }), "{rate} Hz");
            if rate == 48_000 {
                // Nothing leads in: the start is presented by the first frame after it was applied, which the
                // callback of one frame has consumed when it is seen.
                assert_eq!(begin.output_frame + 1, frame, "{rate} Hz");
            } else {
                assert_eq!(begin.output_frame, frame, "{rate} Hz, the first frame that is no longer lead");
                assert!((position - held).abs() <= 1 && (position - shown).abs() <= 1, "{rate} Hz: {position}, {held} held, {shown} shown");
            }
        }
    }
}

/// A note early in a pass, taken back by its compensation, reaches into the pass before: into a part of the same
/// number. It is in none of this one's. So is what lies at or after a close, at once and with no block awaited.
#[test]
fn a_frame_of_the_pass_before_is_in_no_part_of_this_one() {
    let (mut boundaries, _readers) = pair(None);
    let at = |output_frame| Moment { output_frame, host_ns: None };
    let place = |q: f64| (q * 1000.0).round() as Samples;
    let pass = |ticket, part| Pass { ticket, part, from: 0, open: true };
    let part = |part, position| Presented::Part { part, position };
    let block = |first| Block { first, frames: 100, q: first as f64 / 100.0, v: 0.01 };
    assert_eq!(boundaries.look_up(0, &place), Presented::Outside, "no pass");
    boundaries.history.block(block(100));
    boundaries.begin(pass(1, 0), at(150), &place);
    boundaries.history.block(block(200));
    assert_eq!([149, 150, 299, 300].map(|f| boundaries.look_up(f, &place)), [Presented::Outside, part(0, 1_500), part(0, 2_990), Presented::NotYet]);
    boundaries.close(at(250), &place, ClosedBy::RecordOff);
    // Closed, and no other installed: its own events still have their places, and none waits.
    assert_eq!(
        [249, 250, 300, 9_999].map(|f| boundaries.look_up(f, &place)),
        [part(0, 2_490), Presented::Outside, Presented::Outside, Presented::Outside]
    );
    boundaries.begin(pass(2, 0), at(280), &place);
    assert_eq!(boundaries.history.at(200), Heard::Played { part: Some(0), q: 2.0 }, "the history has a part 0 there");
    assert_eq!(
        [200, 249, 279, 280].map(|f| boundaries.look_up(f, &place)),
        [Presented::Outside, Presented::Outside, Presented::Outside, part(0, 2_800)]
    );
    // A later part leaves the bound at the first.
    boundaries.stop(at(290), &place, EndedBy::MasterStop);
    boundaries.history.block(block(400));
    boundaries.begin(pass(2, 1), at(400), &place);
    assert_eq!([285, 295, 400].map(|f| boundaries.look_up(f, &place)), [part(0, 2_850), Presented::Outside, part(1, 4_000)]);
}

/// When a pass closes nothing it asks for is still to come, wherever the close falls: in the block being
/// presented, in one rendered ahead, at the end of the last one or in a pause. And a pass that began at no followed
/// position leaves nothing of the one before it.
#[test]
fn nothing_waits_from_one_pass_into_the_next() {
    let at = |output_frame| Moment { output_frame, host_ns: None };
    let place = |q: f64| (q * 1000.0).round() as Samples;
    for (closed, stopped) in [(120, false), (190, false), (200, false), (260, false), (300, false), (260, true)] {
        let (mut boundaries, _readers) = pair(None);
        for first in [100, 200] {
            boundaries.history.block(Block { first, frames: 100, q: first as f64 / 100.0, v: 0.01 });
        }
        boundaries.begin(Pass { ticket: 1, part: 0, from: 0, open: true }, at(100), &place);
        assert_eq!(boundaries.look_up(300, &place), Presented::NotYet, "it waits while the pass is open");
        if stopped {
            boundaries.stop(at(230), &place, EndedBy::MasterStop);
        }
        boundaries.close(at(closed), &place, ClosedBy::AnotherRecord);
        let waits = (90..1_000).filter(|f| boundaries.look_up(*f, &place) == Presented::NotYet).count();
        assert_eq!(waits, 0, "closed at {closed}");
        assert!(boundaries.before_part((1, 0), 110, &place, (48_000, 48_000)).is_some(), "its notes have their place until then");
        boundaries.settled();
        assert_eq!(boundaries.before_part((1, 0), 110, &place, (48_000, 48_000)), None);
        assert!((90..1_000).all(|f| boundaries.look_up(f, &place) == Presented::Outside));
    }
}

/// A note whose sound lies before the part it belongs to. Playback starts at frame 1,000 and is recorded from
/// 2,000 on, at 150 BPM over 120. After the start it was played to playback, five samples for four frames; before it
/// to nothing, a sample a frame: 100 frames before the start is 100 samples before its position, not 150 after it.
#[test]
fn a_note_from_before_a_part_lies_by_playback_and_before_that_by_time() {
    let (mut boundaries, _readers) = pair(None);
    let place = |q: f64| (q * 1000.0).round() as Samples;
    let at = |output_frame| Moment { output_frame, host_ns: None };
    assert_eq!(boundaries.before_part((1, 0), 900, &place, (48_000, 48_000)), None, "nothing was ever started");
    // An earlier playback, somewhere else, up to frame 950.
    boundaries.history.block(Block { first: 0, frames: 1_000, q: 700.0, v: 0.001_25 });
    boundaries.stop(at(950), &place, EndedBy::MasterStop);
    let start = 10_000;
    boundaries.start = Some((1_000, start));
    boundaries.history.block(Block { first: 1_000, frames: 1_500, q: 10.0, v: 0.001_25 });
    boundaries.begin(Pass { ticket: 1, part: 0, from: 0, open: true }, at(2_000), &place);
    assert_eq!(boundaries.look_up(2_000, &place), Presented::Part { part: 0, position: start + 1_250 });
    let back = |frame, rates| boundaries.before_part((1, 0), frame, &place, rates).unwrap() - start;
    assert_eq!([900, 999, 1_000, 1_400, 1_996].map(|f| back(f, (48_000, 48_000))), [-100, -1, 0, 500, 1_245]);
    // Device frames are not session samples.
    assert_eq!([back(559, (48_000, 44_100)), back(808, (48_000, 96_000)), back(1_400, (48_000, 44_100))], [-480, -96, 500]);
}

/// The callback keeps where the present playback started, not where the pass began: a punch a second into it.
#[test]
fn a_punch_is_reached_back_from_the_start_of_the_playback_it_is_in() {
    for rate in [48_000u32, 44_100, 96_000] {
        let mut pass = Recorded::new(master(150.0, 3_000, &[(500, Ev::Start), (1_000, Ev::Stop), (1_200, Ev::Start)]), rate, 256, true);
        pass.until(2_000);
        let first = pass.ticket;
        let records = pass.records(first);
        let (What::Begin { position }, frame) = (records[2].what, records[2].output_frame) else { panic!("{records:?}") };
        let next = pass.next();
        pass.send(Command::Record { ticket: next, from: None, end: None, looped: None, count_in: None });
        pass.until(2_100);
        let begun = pass.records(next)[0].output_frame;
        assert!(begun > frame + u64::from(rate) / 2);
        let boundaries = pass.run.audio.transport.boundaries.as_ref().unwrap();
        let place = |q: f64| (q * 1000.0).round() as Samples;
        let back = |frame| boundaries.before_part((next.sequence(), 0), frame, &place, (48_000, rate)).unwrap();
        let ten_ms = u64::from(rate) / 100;
        assert_eq!(back(frame - ten_ms), position - 480, "{rate} Hz, 10 ms before the start");
        let half = back(frame + u64::from(rate) / 2) - position;
        assert!((half - 30_000).abs() < 300, "{rate} Hz, half a second after it: {half}");
    }
}

/// The master stops and starts again, twice, 60 ms each time. A note is placed by the start of the part it arrived
/// in, also when that part has ended, playback stands or another one plays; two parts back it has no place. A stop
/// leaves no present playback, so no later part takes an old start.
#[test]
fn each_part_is_reached_back_from_the_start_it_began_under() {
    for rate in [48_000u32, 44_100, 96_000] {
        let events = [(500, Ev::Start), (1_000, Ev::Stop), (1_060, Ev::Continue), (1_120, Ev::Stop), (1_180, Ev::Start), (1_240, Ev::Stop)];
        let mut pass = Recorded::new(master(150.0, 1_500, &events), rate, 256, true);
        let ticket = pass.ticket;
        let mut begins: Vec<(u64, Samples)> = Vec::new();
        // In each part and in the pause after it.
        for (ms, parts, plays) in [(800, 1, true), (1_040, 1, false), (1_100, 2, true), (1_160, 2, false), (1_220, 3, true), (1_300, 3, false)] {
            pass.until(ms);
            begins.extend(pass.records(ticket).iter().filter_map(|r| match r.what {
                What::Begin { position } => Some((r.output_frame, position)),
                _ => None,
            }));
            assert_eq!(begins.len(), parts, "{rate} Hz, {ms} ms");
            let boundaries = pass.run.audio.transport.boundaries.as_ref().unwrap();
            assert_eq!(boundaries.start.map(|s| s.0), plays.then(|| begins[parts - 1].0), "{rate} Hz, {ms} ms");
            let place = |q: f64| (q * 1000.0).round() as Samples;
            for (part, &(frame, position)) in (0u16..).zip(&begins) {
                let back = |frame| boundaries.before_part((ticket.sequence(), part), frame, &place, (48_000, rate));
                let kept = usize::from(part) + 2 >= parts;
                let at = back(frame - u64::from(rate) / 100);
                assert_eq!(at.is_some(), kept, "{rate} Hz, {ms} ms, part {part}");
                assert!(at.is_none_or(|at| (at - (position - 480)).abs() <= 1), "{rate} Hz, {ms} ms, part {part}: {at:?} for {position}");
            }
        }
        // Of the pass, not of its number alone.
        let boundaries = pass.run.audio.transport.boundaries.as_ref().unwrap();
        assert_eq!(boundaries.before_part((ticket.sequence() + 1, 2), begins[2].0, &|_| 0, (48_000, rate)), None);
    }
}

/// The records are installed into a playback that already runs, and a punch follows. Where that playback started is
/// not known, and it is not where they were installed: it was heard before. What the history has is placed, and
/// what lies before it is not. The next start is known again.
#[test]
fn a_playback_that_ran_before_the_records_has_no_known_start() {
    for rate in [48_000u32, 44_100] {
        let mut pass = Recorded::new(master(150.0, 3_000, &[(500, Ev::Start), (1_500, Ev::Stop), (1_700, Ev::Start)]), rate, 256, false);
        pass.until(900);
        let installed = pass.run.next_frame();
        let (callback, staging) = boundaries();
        pass.run.audio.set_pass_boundaries(callback);
        pass.staging = Some(staging);
        pass.until(1_000);
        let place = |q: f64| (q * 1000.0).round() as Samples;
        let punched = |pass: &mut Recorded, until| {
            let ticket = pass.next();
            pass.send(Command::Record { ticket, from: None, end: None, looped: None, count_in: None });
            pass.until(until);
            assert_eq!(ends(&pass.records(ticket)), [(0, "begin")]);
            ticket.sequence()
        };
        let ticket = punched(&mut pass, 1_100);
        let boundaries = pass.run.audio.transport.boundaries.as_ref().unwrap();
        assert_eq!(boundaries.start, None);
        let back = |frame| boundaries.before_part((ticket, 0), frame, &place, (48_000, rate));
        assert_eq!(back(installed - 1), None, "{rate} Hz");
        // Some blocks later, where the published playhead says playback was.
        let &(frame, shown, ..) = pass.seen.iter().find(|s| s.0 > installed + 1_000).unwrap();
        assert!((back(frame).unwrap() - shown).abs() <= 2, "{rate} Hz: {:?}, {shown} published", back(frame));
        pass.until(1_900);
        let start = pass.run.audio.transport.boundaries.as_ref().unwrap().start.unwrap();
        let ticket = punched(&mut pass, 2_000);
        let boundaries = pass.run.audio.transport.boundaries.as_ref().unwrap();
        assert!(start.0 > frame && start.1 < 6_000);
        let ten_ms = u64::from(rate) / 100;
        assert_eq!(boundaries.before_part((ticket, 0), start.0 - ten_ms, &place, (48_000, rate)), Some(start.1 - 480), "{rate} Hz");
    }
}

/// The input's history is cut in the middle of a pass: what it had received by then stays received.
#[test]
fn the_last_count_of_received_input_stands_when_the_input_is_cut() {
    let mut pass = Recorded::new(master(150.0, 1_500, &[(500, Ev::Start), (1_000, Ev::Stop)]), 48_000, 256, true);
    pass.until(800);
    let received = pass.seen.last().unwrap().3;
    pass.input.cut();
    pass.until(1_200);
    assert_eq!(pass.input.committed(), None);
    let ticket = pass.ticket;
    let records = pass.records(ticket);
    assert_eq!((ends(&records), records[1].input_seen), (vec![(0, "begin"), (0, "stop")], Some(received)));
}

/// A Record with a count-in parks the transport, and a fault ends it: either closes a pass that plays, at the
/// frame it is applied at. (A count-in comes to an open pass only in the callback that sees the source go.)
#[test]
fn a_count_in_and_a_fault_close_the_pass_that_plays() {
    for fault in [false, true] {
        let mut pass = Recorded::new(master(150.0, 1_500, &[(500, Ev::Start)]), 48_000, 256, true);
        pass.until(1_000);
        let at = pass.run.next_frame();
        if fault {
            pass.run.audio.fail_next_fill = true;
            // The second callback finds the fault there and plays silence.
            for fails in [true, false] {
                let mut out = [0.0f32; 512];
                let filled = pass.run.audio.fill(&mut out, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope());
                assert_eq!(filled.is_err(), fails);
            }
        } else {
            let own = pass.next();
            pass.run.audio.set_follow(None);
            let count_in = Some(CountIn { frames: 48_000, beat: 24_000, per_bar: 4 });
            pass.send(Command::Record { ticket: own, from: Some(0), end: None, looped: None, count_in });
            pass.until(1_100);
            assert!(pass.run.audio.transport.count_in.is_some());
        }
        let ticket = pass.ticket;
        let records = pass.records(ticket);
        assert_eq!(ends(&records), [(0, "begin"), (0, "closed"), (0, "close")]);
        let why = if fault { ClosedBy::Fault } else { ClosedBy::AnotherRecord };
        assert_eq!(records[2].what, What::Close { why });
        // A fault ends it at the first frame of the fill that failed, all of which is silence.
        let within = if fault { at..=at } else { at..=at + 256 };
        assert!(within.contains(&records[2].output_frame), "at {}, not about {at}", records[2].output_frame);
        assert_eq!(pass.heard(records[2].output_frame), Heard::Stopped);
    }
}

/// Playback follows at another speed for a while, on a device whose converter renders ahead: blocks part and
/// overlap where the speed changes, no more than the converter's reach, and everywhere else the history stays on the
/// published playhead.
#[test]
fn a_change_of_speed_parts_two_blocks_by_no_more_than_the_converters_reach() {
    let mut pass = Recorded::new(master(150.0, 3_000, &[(500, Ev::Start)]), 44_100, 256, true);
    pass.until(1_000);
    let slowed = pass.run.next_frame();
    pass.run.audio.shared.speed.store(500, Ordering::Relaxed);
    pass.until(1_300);
    let faster = pass.run.next_frame();
    pass.run.audio.shared.speed.store(1_000, Ordering::Relaxed);
    pass.until(1_600);
    let end = pass.run.next_frame();
    let unknown: Vec<u64> = (slowed - 1_000..end).filter(|f| pass.heard(*f) == Heard::Gone).collect();
    eprintln!("slowed at {slowed}, faster at {faster}, unknown {unknown:?}");
    assert!(!unknown.is_empty() && unknown.len() <= 40, "{unknown:?}");
    assert!(unknown.iter().all(|f| (slowed..slowed + 600).contains(f)), "only where it slowed: {unknown:?}");
}

/// Two output frames follow one another by one frame's worth of music, across every edge of a block: a block's
/// first output frame reads it where the frame falls, up to one render frame in.
#[test]
fn the_position_runs_on_evenly_from_block_to_block() {
    for (rate, callback) in [(44_100, 256), (96_000, 256), (44_100, 97), (88_200, 128)] {
        let mut pass = Recorded::new(master(150.0, 3_000, &[(500, Ev::Start)]), rate, callback, true);
        pass.until(2_500);
        let ticket = pass.ticket;
        let begin = pass.records(ticket)[0].output_frame;
        let samples = |frame| match pass.heard(frame) {
            Heard::Played { q, .. } => q * 1000.0,
            other => panic!("frame {frame}: {other:?}"),
        };
        // Session samples in one output frame; the follower corrects its rate by 1 percent at most.
        let step = 1.25 * 48_000.0 / f64::from(rate);
        for frame in begin..begin + u64::from(rate) {
            let went = samples(frame + 1) - samples(frame);
            assert!((went - step).abs() < 0.011 * step, "{rate} Hz, {callback} frames, frame {frame}: {went} samples, not {step}");
        }
    }
}

/// The master stops and goes on, or starts again, a millisecond later: often before a block sees the Stop. The part
/// ends and the next one begins all the same, at the same places whichever happened.
#[test]
fn a_stop_and_a_start_within_one_callback_part_the_pass() {
    let mut unseen = 0;
    for (rate, callback) in [(48_000, 256), (44_100, 256), (96_000, 512), (44_100, 97), (48_000, 1024)] {
        for phase in [0, 1, 3, 5, 7] {
            let what = format!("{rate} Hz, {callback} frames, {phase} ms");
            let events =
                [(500, Ev::Start), (1_200 + phase, Ev::Stop), (1_201 + phase, Ev::Continue), (2_000 + phase, Ev::Stop), (2_001 + phase, Ev::Start)];
            let mut pass = Recorded::new(master(150.0, 3_000, &events), rate, callback, true);
            pass.until(2_600);
            pass.send(Command::Recording(false));
            pass.until(2_700);
            let ticket = pass.ticket;
            let records = pass.records(ticket);
            let shape: Vec<_> =
                records.iter().map(|r| (r.part, matches!(r.what, What::Begin { .. }), matches!(r.what, What::Close { .. }))).collect();
            let want =
                [(0, true, false), (0, false, false), (1, true, false), (1, false, false), (2, true, false), (2, false, false), (2, false, true)];
            assert_eq!(shape, want, "{what}: {records:?}");
            unseen += records.iter().filter(|r| matches!(r.what, What::End { why: EndedBy::Restart, .. })).count();
            let position = |r: &Boundary| match r.what {
                What::Begin { position } | What::End { position, .. } => position,
                What::Close { .. } => panic!("{r:?}"),
            };
            for pair in records.chunks(2).take(3) {
                let time = (pair[1].output_frame - pair[0].output_frame) as f64 * 48_000.0 / f64::from(rate);
                let played = (position(&pair[1]) - position(&pair[0])) as f64;
                assert!((played - time * 1.25).abs() < 0.011 * time, "{what}: {played} samples in {time}");
            }
            // A Continue goes on within half a beat of where it stopped, a Start from the top: within the blocks and
            // the Clock (at 150 BPM 16.7 ms) that go by before it is applied.
            assert!((position(&records[2]) - position(&records[1])).abs() <= 12_000, "{what}: {records:?}");
            assert!((0..6_000).contains(&position(&records[4])), "{what}: {records:?}");
            assert!(pass.history_agrees(&records) > 50, "{what}");
        }
    }
    assert!(unseen > 5, "no block saw the Stop in {unseen} of 50");
}

#[path = "pass_boundary_fill_tests.rs"]
mod fills;

/// The master stops at 1,000 ms. A pass goes on if the master has started again when two seconds of output have been
/// rendered since, whatever the callback's size, and closes at the first callback past them if not. Record counts
/// as engaged through the wait.
#[test]
fn a_pass_waits_two_seconds_for_its_master_and_then_closes() {
    for (rate, callback) in [(48_000, 256), (44_100, 97), (96_000, 1024)] {
        for (again, goes_on) in [(None, false), (Some(2_900), true), (Some(3_100), false)] {
            let what = format!("{rate} Hz, {callback} frames, a start at {again:?}");
            let mut events = vec![(500, Ev::Start), (1_000, Ev::Stop)];
            events.extend(again.map(|ms| (ms, Ev::Start)));
            let mut pass = Recorded::new(master(120.0, 4_000, &events), rate, callback, true);
            pass.until(2_000);
            let ticket = pass.ticket;
            let mut records = pass.records(ticket);
            assert_eq!(ends(&records), [(0, "begin"), (0, "stop")], "{what}");
            assert!(pass.known.engaged(), "{what}: Record is engaged while the pass waits");
            let end = records[1].output_frame;
            pass.until(3_600);
            records.extend(pass.records(ticket));
            assert_eq!(pass.known.engaged(), goes_on, "{what}");
            if goes_on {
                assert_eq!(ends(&records)[2..], [(1, "begin")], "{what}");
            } else {
                assert_eq!(ends(&records)[2..], [(0, "close")], "{what}");
                assert_eq!(records[2].what, What::Close { why: ClosedBy::NotContinued }, "{what}");
                let waited = records[2].output_frame - end;
                let limit = RESTART_SECONDS * u64::from(rate);
                assert!((limit..limit + callback as u64).contains(&waited), "{what}: closed after {waited} frames");
                // 375 callbacks to the frame.
                assert!(rate != 48_000 || waited == limit, "{what}: closed after {waited} frames, not in the callback the wait ends at");
            }
        }
    }
}

/// The block that reaches the deadline applies the master's start first: a start in it goes on, one a block later
/// comes too late. Found by running the start later and later, a block at a time.
#[test]
fn a_start_in_the_block_that_reaches_the_deadline_still_records() {
    let mut last = None;
    for ms in 2_980..3_030 {
        let mut pass = Recorded::new(master(120.0, 4_000, &[(500, Ev::Start), (1_000, Ev::Stop), (ms, Ev::Start)]), 48_000, 256, true);
        pass.until(3_300);
        let ticket = pass.ticket;
        let records = pass.records(ticket);
        let end = records[1].output_frame;
        let (part, what) = ends(&records)[2];
        let after = records[2].output_frame - end;
        match what {
            "begin" => {
                assert_eq!(part, 1);
                assert!(last != Some("close"), "a later start than one that came too late goes on");
            }
            _ => assert_eq!(after, 96_000, "a callback begins at the very end of the wait"),
        }
        last = Some(what);
    }
    assert_eq!(last, Some("close"));
}

/// Stop during the wait closes the pass there, with Stop's own reason and nothing after it.
#[test]
fn a_stop_during_the_wait_closes_the_pass_once() {
    let mut pass = Recorded::new(master(120.0, 5_000, &[(500, Ev::Start), (1_000, Ev::Stop)]), 48_000, 256, true);
    pass.until(1_500);
    pass.run.control.stop().unwrap();
    pass.until(4_000);
    let ticket = pass.ticket;
    let records = pass.records(ticket);
    assert_eq!(ends(&records), [(0, "begin"), (0, "stop"), (0, "close")]);
    assert_eq!(records[2].what, What::Close { why: ClosedBy::Stop });
}

/// The arrangement wraps to the start of the cycle under the pass. Playback did not start there: a note from
/// before the pass is still counted back from where the master started.
#[test]
fn a_cycles_wrap_leaves_the_start_of_the_playback_alone() {
    let mut pass = Recorded::new(master(120.0, 5_000, &[(500, Ev::Start)]), 48_000, 256, true);
    pass.run.audio.shared.follow_cycle.set(Some(transit_time::Range { start: 0, end: 48_000 }));
    pass.until(700);
    let start = pass.run.audio.transport.boundaries.as_ref().unwrap().start;
    assert!(start.is_some());
    let before = pass.run.audio.transport.epoch;
    pass.until(3_000);
    assert!(pass.run.audio.transport.epoch >= before + 2, "it wrapped");
    let wrapped = pass.seen.windows(2).filter(|w| w[0].2 && w[1].2 && w[1].1 < w[0].1).count();
    assert_eq!(wrapped, 2);
    assert_eq!(pass.run.audio.transport.boundaries.as_ref().unwrap().start, start);
}
