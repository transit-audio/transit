//! The writer of a recording kept over its master's restarts, round by round: the callback's records and the
//! input's audio are given by hand, the take, its gate and the file of lines are the real ones.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::super::start;
use super::*;
use crate::device_clock::{ClockKey, Direction};
use crate::player::restarts::{ClosedBy, EndedBy, Publisher};
use crate::record::CaptureRing;
use crate::record::history::InputHistory;
use crate::record::start::edges::{self, EdgeTimer};
use crate::record::start::observed::History;
use std::sync::Arc;
use transit_model::parts_file::{Timing, read};
use transit_test_support::TestDir;

const KEY: ClockKey = ClockKey { generation: 8, domain: 940, direction: Direction::Input };
const RATE: u32 = 48_000;
const SECOND: u64 = 1_000_000_000;
/// The pass latches at this output frame, and what was heard then is this input frame.
const LATCH: u64 = 9_000;
const HEARD: u64 = 4_800;

struct Rig {
    shared: Arc<Shared>,
    takes: Vec<TakeWriter>,
    gate: WriterStart,
    callback: Publisher,
    pass: PassWriter,
    timer: Option<EdgeTimer>,
    timing: History,
    captured: u64,
    path: PathBuf,
}

fn sample(frame: u64) -> f32 {
    (frame % 1_000) as f32 / 1_000.0
}

impl Rig {
    fn new(name: &str, separate: bool) -> Rig {
        let path = TestDir::file(name, "wav").to_path_buf();
        let takes = vec![TakeWriter::create(transit_model::TrackId(1), vec![0], path.clone(), RATE).unwrap()];
        let shared = Arc::new(Shared::with_history(CaptureRing::new(4 * RATE as usize), InputHistory::new(RATE, 1)));
        shared.start_capture();
        let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(5));
        let reader = control.prepare().unwrap();
        let (mut mapping, input_start) = start::mapping::pair(reader.clone(), KEY);
        // Input frame `f` was heard `f` frames after one second; 20 seconds of it are known.
        let timing = History::clean_for_test(KEY, RATE, 192, SECOND, 960_000);
        let position = crate::timeline_map::Position { sample: 0, fraction: 0, denominator: 1 };
        assert!(publisher.start(reader.ticket(), start::Point { host_ns: SECOND + SECOND / 10, output_frame: LATCH, position }));
        assert!(mapping.service(Some(&timing), Some(21 * SECOND)));
        let gate = WriterStart::new(reader, start::History::for_input(RATE, 1), input_start);
        let (callback, records) = Publisher::new(1);
        let (timer, asker) = edges::pair(KEY, EDGES, Arc::default());
        let edges = separate.then_some(asker);
        let pass = FollowedPass { reader: records, pass: None, output_rate: RATE, session_rate: RATE, edges };
        let pass = PassWriter::new(pass, RATE, &path);
        Rig { shared, takes, gate, callback, pass, timer: separate.then_some(timer), timing, captured: 0, path }
    }

    /// The input delivers up to input frame `to`.
    fn input(&mut self, to: u64) {
        let data: Vec<f32> = (self.captured..to).map(sample).collect();
        self.shared.history.write(self.captured, &data);
        let _lease = self.shared.begin_capture();
        self.shared.capture_at(self.captured, &data, 1);
        self.captured = to;
    }

    /// One round of the writer; true: the recording is over.
    fn round(&mut self) -> bool {
        self.pass.look();
        let mut block = Vec::new();
        self.shared.drain_capture(&mut block);
        self.gate.write(&self.shared, &mut self.takes, &block, 1).unwrap();
        let over = self.pass.round(&self.shared, &self.gate, &self.takes);
        if let Some(timer) = &mut self.timer {
            timer.take_asked(Some(21 * SECOND));
            timer.service(Some(&self.timing), Some(21 * SECOND));
        }
        over
    }

    /// The take's audio, and what was written about it.
    fn finish(mut self) -> (Vec<f32>, Followed) {
        let followed = self.pass.finish(&self.gate, &self.takes).unwrap();
        self.takes[0].write_header();
        assert_eq!(self.takes[0].error, None);
        drop(self.takes);
        (transit_audio_io::decode(&std::fs::read(&self.path).unwrap(), None).unwrap().1.channels.remove(0), followed)
    }
}

fn record(part: u16, output_frame: u64, seen: u64, what: What) -> Boundary {
    // The output presents its frame `f` when the input hears `f - LATCH + HEARD`.
    let host_ns = Some(SECOND + (output_frame - LATCH + HEARD) * SECOND / u64::from(RATE));
    Boundary { ticket: 1, part, output_frame, host_ns, input_seen: Some(seen), what }
}

fn begin(part: u16, frame: u64, seen: u64) -> Boundary {
    record(part, frame, seen, What::Begin { position: 0 })
}

fn end(part: u16, frame: u64, seen: u64) -> Boundary {
    record(part, frame, seen, What::End { position: 48_000, why: EndedBy::MasterStop })
}

fn close(part: u16, frame: u64, seen: u64) -> Boundary {
    record(part, frame, seen, What::Close { why: ClosedBy::NotContinued })
}

/// The file beside the take, read as a crash recovery reads it.
fn in_file(followed: &Followed) -> PassHeard {
    read(std::io::BufReader::new(std::fs::File::open(followed.file.as_ref().unwrap()).unwrap())).unwrap()
}

fn edges_of(heard: &PassHeard) -> Vec<(Timing, Option<Timing>)> {
    heard.parts.iter().map(|p| (p.begin.input, p.end.map(|end| end.input))).collect()
}

/// A second, a pause of a second, half a second; then the callback says that the recording takes no more. The
/// writer ends by that alone, once what was still heard before the last end is in the file. File and memory tell
/// the same, on one device (a count) and on two (the input's own timing).
#[test]
fn a_restart_is_written_down_and_the_close_ends_the_writing() {
    for separate in [false, true] {
        let mut rig = Rig::new("restart", separate);
        rig.input(5_000);
        rig.callback.fill(&[begin(0, LATCH, 4_300)], 4_300);
        assert!(!rig.round());
        rig.input(60_000);
        rig.callback.fill(&[end(0, LATCH + 48_000, 52_000)], 52_000);
        assert!(!rig.round());
        rig.input(105_000);
        rig.callback.fill(&[begin(1, LATCH + 96_000, 100_300)], 104_000);
        assert!(!rig.round());
        rig.input(124_700);
        rig.callback.fill(&[end(1, LATCH + 120_000, 124_300), close(1, LATCH + 120_000, 124_300)], 124_300);
        assert!(!rig.round(), "a hundred frames of the last part are not received yet");
        rig.input(124_900);
        assert!(rig.round());
        let (audio, followed) = rig.finish();
        let at = |frame: u64| Timing::At(HEARD + frame);
        assert_eq!(edges_of(&followed.heard), [(at(0), Some(at(48_000))), (at(96_000), Some(at(120_000)))], "separate: {separate}");
        assert_eq!((audio.len(), followed.heard.safe, followed.heard.closed), (120_100, Some(120_100), true));
        assert!(audio.iter().zip(HEARD..).all(|(x, frame)| (x - sample(frame)).abs() < 1e-3), "from the latch on, unbroken");
        assert_eq!(followed.heard.file_frames_before(HEARD + 96_000), Some(96_000));
        assert_eq!(in_file(&followed), followed.heard);
        assert_eq!(followed.file_error, None);
        std::fs::remove_file(followed.file.unwrap()).unwrap();
    }
}

/// The disk is full for the file of lines: the take has every frame, memory has every line, and the reason is
/// told. The file keeps what it had and is not written further, so no line of it is false.
#[test]
fn a_full_disk_costs_the_file_of_lines_and_nothing_else() {
    let mut rig = Rig::new("full-disk", false);
    rig.input(60_000);
    rig.callback.fill(&[begin(0, LATCH, 4_300)], 52_000);
    assert!(!rig.round());
    rig.shared.fail_parts.store(true, Ordering::Release);
    rig.callback.fill(&[end(0, LATCH + 48_000, 52_000)], 52_000);
    assert!(!rig.round(), "the recording goes on");
    rig.shared.fail_parts.store(false, Ordering::Release);
    rig.input(125_000);
    rig.callback.fill(&[begin(1, LATCH + 96_000, 100_300), end(1, LATCH + 120_000, 124_300), close(1, LATCH + 120_000, 124_300)], 124_300);
    assert!(rig.round());
    let (audio, followed) = rig.finish();
    assert_eq!(audio.len(), 120_200);
    assert_eq!((followed.heard.parts.len(), followed.heard.safe, followed.heard.closed), (2, Some(120_200), true));
    assert!(followed.file_error.as_ref().is_some_and(|why| !why.is_empty()));
    let file = in_file(&followed);
    assert_eq!((file.parts.len(), file.parts[0].end, file.closed), (1, None, false), "nothing after the write that failed");
    std::fs::remove_file(followed.file.unwrap()).unwrap();
}

/// The file cannot even be made: the same, and there is none to remove.
#[test]
fn a_file_of_lines_that_cannot_be_made_is_said() {
    let mut rig = Rig::new("no-file", false);
    let in_the_way = parts_file::parts_file(&rig.path);
    std::fs::create_dir(&in_the_way).unwrap();
    rig.input(60_000);
    rig.callback.fill(&[begin(0, LATCH, 4_300), end(0, LATCH + 48_000, 52_000), close(0, LATCH + 48_000, 52_000)], 52_000);
    assert!(rig.round());
    let (audio, followed) = rig.finish();
    assert_eq!((audio.len(), followed.heard.parts.len(), followed.file), (55_200, 1, None));
    assert!(followed.file_error.is_some());
    std::fs::remove_dir(in_the_way).unwrap();
}

/// Stop: the writer waits for the callback's word and for the audio heard until then, both within bounds it counts
/// itself, so an output or an input that ceased cannot hold it.
#[test]
fn stop_waits_for_the_last_part_and_no_longer_than_it_may() {
    let mut rig = Rig::new("stop", false);
    rig.input(60_000);
    rig.callback.fill(&[begin(0, LATCH, 4_300)], 52_000);
    assert!(!rig.round() && !rig.pass.stopped(&rig.gate), "the callback has not said yet that it stopped");
    rig.callback.fill(&[end(0, LATCH + 60_000, 60_000), close(0, LATCH + 60_000, 60_000)], 60_000);
    assert!(!rig.round() && !rig.pass.stopped(&rig.gate), "what is heard until then is not received yet");
    rig.input(64_800);
    assert!(rig.round() && rig.pass.stopped(&rig.gate));
    let (audio, followed) = rig.finish();
    assert_eq!((audio.len(), followed.heard.safe), (60_000, Some(60_000)));
    std::fs::remove_file(followed.file.unwrap()).unwrap();

    // The output says nothing any more.
    let mut rig = Rig::new("stop-silent", false);
    rig.input(60_000);
    rig.callback.fill(&[begin(0, LATCH, 4_300)], 52_000);
    let waited = (1..).take_while(|_| !rig.round() && !rig.pass.stopped(&rig.gate)).count();
    assert_eq!(waited, CLOSE_ROUNDS as usize);
    let (_, followed) = rig.finish();
    let known = 52_000 - HEARD;
    assert_eq!((followed.heard.closed, followed.heard.safe, followed.heard.parts[0].end), (false, Some(known), None), "up to what was surely heard");
    std::fs::remove_file(followed.file.unwrap()).unwrap();
}

/// A pass that latched where no clock is followed closes without a record: it is written as any take, and nothing
/// is left beside it.
#[test]
fn a_pass_without_parts_leaves_nothing_beside_the_take() {
    let mut rig = Rig::new("ordinary", false);
    rig.input(60_000);
    rig.callback.publish_closed(52_000);
    assert!(!rig.round(), "it goes on until Stop");
    assert!(rig.pass.stopped(&rig.gate), "for which there is nothing to wait");
    assert_eq!(rig.pass.finish(&rig.gate, &rig.takes), None);
    assert!(!parts_file::parts_file(&rig.path).exists());
}

/// A boundary the input's timing never settles is given up at the end, and the lines say so.
#[test]
fn a_boundary_without_an_answer_is_refused_at_the_end() {
    let mut rig = Rig::new("no-answer", true);
    drop(rig.timer.take());
    rig.input(60_000);
    rig.callback.fill(&[begin(0, LATCH, 4_300), end(0, LATCH + 48_000, 52_000), close(0, LATCH + 48_000, 52_000)], 52_000);
    assert!(!rig.round());
    assert!(rig.round(), "a worker that is gone says nothing more, so nothing is waited for");
    let (_, followed) = rig.finish();
    assert_eq!(edges_of(&followed.heard), [(Timing::At(HEARD), Some(Timing::Refused))]);
    std::fs::remove_file(followed.file.unwrap()).unwrap();
}
