//! Following takes the playback away from under a recording (#940): the callback says where the pass
//! ended, once, whatever it does next. The slice 1 harness with a Record held for the master's Start.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, Run};
use super::start::{EndCause, PassEnd, Reader};
use super::*;
use transit_mix::EngineEpoch;
use transit_model::Session;

/// When, after [`BASE`], the event under test arrives, in ns.
pub(super) const EVENT: u64 = 2_000_000_000;

/// A master at `bpm`: its Start at half a second, Clocks for 5 s or up to `silent_from`, and `events` (ns
/// after `BASE`).
pub(super) fn master(bpm: f64, silent_from: u64, events: &[(u64, Ev)]) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * bpm);
    let clocks = || (0..).map(|n| f64::from(n) * period).take_while(|t| *t < 5e9);
    let start = clocks().find(|t| *t >= 0.5e9).unwrap() as u64 - 1_000_000;
    let mut out: Vec<(u64, Ev)> = clocks().map(|t| t as u64 + 300_000).filter(|t| *t < silent_from).map(|t| (t, Ev::Clock)).collect();
    out.push((start, Ev::Start));
    out.extend_from_slice(events);
    out.sort_by_key(|(at, _)| *at);
    out.into_iter().map(|(at, ev)| (BASE + at, ev)).collect()
}

/// What the pass of `reader` is written into when it is kept over its master's restarts.
fn install_records(run: &mut Run, reader: &Reader) -> super::pass_publication::Reader {
    let (callback, mut staging) = super::pass_boundary::boundaries();
    run.audio.set_pass_boundaries(callback);
    let ([records, _], _) = staging.stage(reader.ticket().sequence(), None).unwrap();
    records
}

/// A run that records from the master's Start on, played until just before [`EVENT`].
pub(super) struct Recorded {
    pub(super) run: Run,
    pub(super) reader: Reader,
    /// Where the parts are read, when it is kept over its master's restarts.
    records: Option<super::pass_publication::Reader>,
    pub(super) script: Vec<(u64, Ev)>,
}

impl Recorded {
    pub(super) fn new(clock: Presentation, device_rate: u32, script: Vec<(u64, Ev)>) -> Self {
        Self::with_records(clock, device_rate, script, false)
    }

    /// The same, with (`records`) what a recording kept over its master's restarts is written into.
    fn with_records(clock: Presentation, device_rate: u32, script: Vec<(u64, Ev)>, records: bool) -> Self {
        let mut run = Run::with_device(clock, Session::default(), device_rate);
        let (mut control, publisher) = start::pair(EngineEpoch(1));
        run.audio.transport.record_start = publisher;
        let reader = control.prepare().unwrap();
        let records = records.then(|| install_records(&mut run, &reader));
        let mut it = Self { run, reader, records, script };
        it.until(200_000_000);
        let record = Command::Record { ticket: it.reader.ticket(), from: Some(0), end: None, looped: None, count_in: None };
        it.run.control.send_action(record, true).unwrap();
        it.until(EVENT - 20_000_000);
        assert!(it.run.audio.transport.recording && it.reader.ended().is_none(), "recording, not ended");
        it
    }

    fn until(&mut self, after: u64) {
        while self.run.presented_at(self.run.next_frame()) < BASE + after {
            self.run.block(&self.script, false);
        }
    }

    /// Blocks until the pass has ended: the end the callback told, and the output frame and the shown
    /// position as they were before the block that ended it. That block uses no heap.
    fn ends(&mut self) -> (PassEnd, u64, Samples) {
        // Where it latched, for a pass on the followed clock: only that says how far it has come.
        let latch = self.run.audio.transport.follow_pass.map(|(_, latch, _)| latch);
        for _ in 0..400 {
            let before = (self.run.next_frame(), self.run.audio.shared.read_position().unwrap().0);
            self.run.block(&self.script, true);
            let reached = self.reader.reached(latch.unwrap_or(0));
            if self.reader.ended().is_none() {
                assert_eq!(reached, latch.map(|_| before), "where the block began");
            }
            if let Some(end) = self.reader.ended() {
                assert!(
                    reached.is_none_or(|(frame, sample)| frame < end.output_frame && sample <= end.sample),
                    "never past the end: {reached:?}, {end:?}"
                );
                assert_eq!(self.run.measured().last().map(|h| (h.allocs, h.frees)), Some((0, 0)), "the callback that ends it allocates nothing");
                return (end, before.0, before.1);
            }
        }
        panic!("the pass never ended");
    }
}

/// Every way following stops playback ends the pass where the playhead stood, at the frame the stopping
/// block began with, on both presentations, at the device's own rate, faster and slower than the session.
#[test]
fn a_followed_recording_ends_where_playback_was_taken_from_it() {
    let ms = 1_000_000;
    let gone = u64::MAX;
    let cases: [(&str, u64, Vec<(u64, Ev)>, EndCause); 5] = [
        ("stop", gone, vec![(EVENT, Ev::Stop)], EndCause::Stopped),
        ("start without a stop", gone, vec![(EVENT, Ev::Start)], EndCause::Restarted),
        ("stop and start in one block", gone, vec![(EVENT, Ev::Stop), (EVENT + 1, Ev::Start)], EndCause::Restarted),
        ("stop and continue in one block", gone, vec![(EVENT, Ev::Stop), (EVENT + 1, Ev::Continue)], EndCause::Restarted),
        ("no clock", EVENT, vec![], EndCause::ClockLost),
    ];
    for clock in [Presentation::Map, Presentation::Entry] {
        for device_rate in [48_000, 44_100] {
            for bpm in [90.0, 120.0, 150.0] {
                for (what, silent, events, cause) in &cases {
                    let label = format!("{what}, {bpm} BPM, {clock:?}, {device_rate} Hz");
                    let mut it = Recorded::new(clock, device_rate, master(bpm, *silent, events));
                    let latch = it.run.audio.transport.follow_pass.unwrap();
                    let (end, frame, shown) = it.ends();
                    assert_eq!((end.output_frame, end.sample, end.cause), (frame, shown, *cause), "{label}");
                    // Independent of the playhead: the master's tempo over the time recorded, or up to its
                    // last Clock, where a followed playhead waits.
                    let to = if *cause == EndCause::ClockLost { BASE + EVENT } else { it.run.presented_at(end.output_frame) };
                    let seconds = (to - it.run.presented_at(latch.1)) as f64 / 1e9;
                    let expected = latch.2 as f64 + seconds * 48_000.0 * bpm / 120.0;
                    let within = if *cause == EndCause::ClockLost { 2_000.0 } else { 480.0 };
                    assert!((end.sample as f64 - expected).abs() < within, "{label}: {} against {expected}", end.sample);
                    let playing = it.run.audio.transport.playing;
                    it.until(EVENT + 1_000 * ms);
                    assert!(!it.run.audio.transport.recording, "{label}: nothing records again");
                    assert_eq!(it.run.audio.transport.playing, *cause == EndCause::Restarted, "{label}: playing was {playing}");
                    assert_eq!(it.reader.ended(), Some(end), "{label}: playback running again changes nothing");
                }
            }
        }
    }
}

/// The source withdrawn by the worker, and following given up by the host, under a recording: neither
/// leaves following a place of its own to read.
#[test]
fn a_recording_whose_source_goes_away_ends_where_playback_was() {
    for by_host in [false, true] {
        let mut it = Recorded::new(Presentation::Map, 48_000, master(120.0, u64::MAX, &[]));
        if by_host {
            it.run.audio.shared.follow_cycle.set_released(true);
        } else {
            it.run.source.withdraw();
        }
        let (end, frame, shown) = it.ends();
        assert_eq!((end.output_frame, end.sample, end.cause), (frame, shown, EndCause::SourceGone), "by the host: {by_host}");
    }
}

/// Two boundaries: the first stands. And a pass the host has settled is not ended afterwards.
#[test]
fn the_first_boundary_of_a_recording_stands() {
    let script = master(120.0, u64::MAX, &[(EVENT, Ev::Start), (EVENT + 300_000_000, Ev::Stop), (EVENT + 400_000_000, Ev::Start)]);
    let mut it = Recorded::new(Presentation::Map, 48_000, script.clone());
    let (end, ..) = it.ends();
    it.until(EVENT + 900_000_000);
    assert_eq!((it.reader.ended(), it.reader.settle_end()), (Some(end), Some(end)));

    let mut it = Recorded::new(Presentation::Map, 48_000, script);
    assert_eq!(it.reader.settle_end(), None);
    it.until(EVENT + 900_000_000);
    assert_eq!(it.reader.ended(), None);
}

/// Transit's own Stop, and a record-off, end a pass themselves: following says nothing of it after.
#[test]
fn a_pass_the_musician_ended_is_not_ended_again_by_the_master() {
    for off in [false, true] {
        let mut it = Recorded::new(Presentation::Map, 48_000, master(120.0, u64::MAX, &[(EVENT, Ev::Start)]));
        if off {
            it.run.control.send_action(Command::Recording(false), true).map(|_| ()).unwrap()
        } else {
            it.run.control.stop().map(|_| ()).unwrap()
        }
        it.until(EVENT + 500_000_000);
        assert_eq!(it.reader.ended(), None, "record-off: {off}");
    }
}

/// Song Position and Continue while the master runs move nothing, and end nothing.
#[test]
fn a_song_position_or_continue_while_running_ends_nothing() {
    for ev in [Ev::SongPosition(32), Ev::Continue] {
        let mut it = Recorded::new(Presentation::Map, 48_000, master(120.0, u64::MAX, &[(EVENT, ev)]));
        it.until(EVENT + 500_000_000);
        assert!(it.run.audio.transport.recording && it.reader.ended().is_none());
    }
}

/// A recording kept over its master's restarts has one owner, its records: whatever the master does, they say
/// what became of it, and nothing here ends it as well. Without them each of these ends it.
#[test]
fn a_recording_kept_over_its_masters_restarts_is_not_ended_by_them_too() {
    use super::pass_boundary::What;
    let cases: [(&str, Vec<(u64, Ev)>, usize, bool); 4] = [
        ("stop", vec![(EVENT, Ev::Stop)], 1, false),
        ("start without a stop", vec![(EVENT, Ev::Start)], 2, false),
        ("stop and start", vec![(EVENT, Ev::Stop), (EVENT + 200_000_000, Ev::Start)], 2, false),
        // The records closed when the wait for the master was over.
        ("stop, and a start 2.3 seconds later", vec![(EVENT, Ev::Stop), (EVENT + 2_300_000_000, Ev::Start)], 1, true),
    ];
    for (what, events, parts, closed) in cases {
        let script = master(120.0, u64::MAX, &events);
        let mut it = Recorded::with_records(Presentation::Map, 48_000, script.clone(), true);
        it.until(EVENT + if closed { 2_800_000_000 } else { 1_500_000_000 });
        assert_eq!(it.reader.ended(), None, "{what}");
        let mut begun = 0;
        let known = it.records.as_mut().unwrap().read(|record| begun += usize::from(matches!(record.what, What::Begin { .. })));
        assert_eq!((begun, known.closed), (parts, closed), "{what}");
        let mut alone = Recorded::new(Presentation::Map, 48_000, script);
        alone.ends();
    }
}

/// Following begins under a recording transit started itself: the master's Start takes the playback
/// away all the same, so the pass ends there. It has no parts, so with the records installed too.
#[test]
fn a_recording_of_transits_own_ends_at_the_first_followed_start() {
    [false, true].into_iter().for_each(ends_at_the_first_followed_start);
}

fn ends_at_the_first_followed_start(records: bool) {
    let mut run = Run::with_device(Presentation::Map, Session::default(), 48_000);
    let (mut control, publisher) = start::pair(EngineEpoch(1));
    run.audio.transport.record_start = publisher;
    let reader = control.prepare().unwrap();
    let records = records.then(|| install_records(&mut run, &reader));
    run.audio.set_follow(None);
    let record = Command::Record { ticket: reader.ticket(), from: Some(96_000), end: None, looped: None, count_in: None };
    run.block(&[], false);
    run.control.send_action(record, true).unwrap();
    for _ in 0..40 {
        run.block(&[], false);
    }
    assert!(run.audio.transport.recording);
    run.audio.set_follow(Some(Arc::clone(&run.slot)));
    let script = master(120.0, u64::MAX, &[]);
    let mut it = Recorded { run, reader, records, script };
    let (end, frame, _) = it.ends();
    let start::Status::Started(latch) = it.reader.status() else { panic!("latched") };
    assert_eq!((end.output_frame, end.cause), (frame, EndCause::Restarted));
    assert_eq!(end.sample - latch.position.sample, (end.output_frame - latch.output_frame) as i64);
    assert!(!it.run.audio.transport.recording && it.run.audio.transport.playing);
}
