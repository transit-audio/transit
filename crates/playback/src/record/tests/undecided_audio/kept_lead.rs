//! #846: a punch whose press cannot be located on the input, or whose start cannot be placed on what
//! was captured, still keeps the frames held from before its take: at the head of its own file when
//! it is not placed, in a file beside it when it is. Where the take lies is not changed by them.
use super::*;
use crate::record::RecordedFile;
use transit_model::{Capture, Completeness, KeptFor, TakePart, earlier_audio_file, refused_start_file};

/// A start more than the input's one block before the arm: nothing may move it there.
const OUTSIDE: u64 = ARM - 1_000;
/// A start on what was captured after the arm.
const INSIDE: u64 = ARM + 104;

/// A punch of [`Punch::new`] whose start was applied at input frame `latch`, not placed yet, and
/// whose press is at input frame `press` by the input's clock; None: read from another opening of
/// the input, so that no frame of this one is known for it.
struct Case {
    punch: Punch,
    degraded: bool,
}

impl Case {
    fn new(tag: &str, latch: u64, press: Option<u64>) -> Case {
        let mut punch = Punch::new(tag, ARM);
        let _ = std::fs::remove_file(earlier_audio_file(&punch.path));
        let _ = std::fs::remove_dir(refused_start_file(&punch.path));
        let (reader, input_start) = match press {
            Some(press) => {
                let (reader, input_start, mapping, observed, now) = late_clocked_start(latch, press, 0);
                (punch.mapping, punch.observed, punch.now) = (mapping, observed, now);
                (reader, input_start)
            }
            None => {
                let key = input_key();
                let generation = punch.recorder.input_history().generation() + 1_000;
                let fallback = Some(start::PressFallback { generation, frame: latch - 500 });
                let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(848));
                let reader = control.prepare_pressed(start::Press { host_ns: 1, fallback }).unwrap();
                let (mapping, input_start) = start::mapping::pair(reader.clone(), key);
                let origin = latch / BLOCK * BLOCK;
                control.input_progress().publish(origin + BLOCK, BLOCK);
                assert!(publisher.start_placed(reader.ticket(), point(0), Some(latch), true));
                (punch.mapping, punch.observed) = (mapping, clean_history(key, origin + 2 * BLOCK).0);
                (reader, input_start)
            }
        };
        punch.gate = Some(crate::record::late_latch::gate(&reader, input_start));
        Case { punch, degraded: press.is_none() }
    }

    fn deliver(&mut self, n: u64) {
        self.punch.deliver(n);
    }

    fn place(&mut self) {
        let now = (!self.degraded).then_some(self.punch.now);
        assert!(self.punch.mapping.service(Some(&self.punch.observed), now), "placed");
    }

    fn close(self) -> Left {
        let Punch { recorder, gate, takes, path, next, .. } = self.punch;
        let reason = recorder.shared.unplaced.lock().unwrap().clone();
        let (own, kept, before) = (path.clone(), refused_start_file(&path), earlier_audio_file(&path));
        let mut files = Vec::new();
        let ((_, problem), unplaced) = close_into(takes, gate, &mut files);
        assert_eq!(problem, None);
        let read = |path: &std::path::Path| {
            let audio = path.is_file().then(|| decode(path).remove(0));
            let _ = std::fs::remove_file(path);
            audio
        };
        let audio = [read(&own), read(&kept), read(&before)];
        Left { end: next, reason, files, unplaced, own, before, audio }
    }
}

/// What a pass left: its files' records, and the audio of the take's own file, of its kept file and
/// of the file of what came before it.
struct Left {
    end: u64,
    reason: Option<String>,
    files: Vec<RecordedFile>,
    unplaced: Option<Unplaced>,
    own: PathBuf,
    before: PathBuf,
    audio: [Option<Vec<f32>>; 3],
}

impl Left {
    fn capture(&self, path: &std::path::Path) -> Capture {
        self.files.iter().find(|file| file.path == path).unwrap_or_else(|| panic!("no record of {}: {:?}", path.display(), self.files)).capture
    }
}

/// The two ways a press cannot be located, each with how many frames at the head of a file that
/// begins with the lead may be from before it. The host takes the press on before it arms the take,
/// so all of the lead may be, and one block more: what sounded at the press comes with the next one
/// (this input reports a latency of zero). A press is taken on before its own start is applied, too: a clock that
/// puts it after the latch has one of the two wrong, so it does not locate it. That clock may still
/// be right about the press, so what it puts before it counts where that is more than the lead.
fn presses(latch: u64) -> [(&'static str, Option<u64>, u64); 2] {
    let after = latch + 96;
    [("none", None, ARM + BLOCK), ("after", Some(after), after.max(ARM + BLOCK))]
}

/// The start was decided, and lies before everything captured by more than a take may be moved: the
/// take is not placed and holds the frames from before the arm too, at its head, with how many of
/// them may be from before the press. Decided at once, and after a part of it went to disk.
#[test]
fn a_punch_whose_start_is_outside_what_is_held_keeps_its_lead_in_its_own_file() {
    for (tag, press, before_press) in presses(OUTSIDE) {
        for (disk, waits) in [("memory", BLOCK), ("spill", 800 * BLOCK)] {
            let tag = format!("kept-lead-outside-{tag}-{disk}");
            let mut case = Case::new(&tag, OUTSIDE, press);
            case.deliver(waits);
            case.place();
            case.deliver(4 * BLOCK);
            let left = case.close();
            assert!(left.reason.as_ref().unwrap().starts_with(start::OUTSIDE_HISTORY), "{tag}: {:?}", left.reason);
            let [own, kept, before] = &left.audio;
            assert!(own.as_ref().unwrap() == &frames(0..left.end), "{tag}: from the first frame held before the arm, each once");
            assert_eq!((kept, before), (&None, &None), "{tag}: nothing is beside it");
            let capture = left.capture(&left.own);
            assert_eq!(
                (capture.before_press, capture.beginning, capture.known),
                (before_press, 0, false),
                "{tag}: where the press lies is not known"
            );
        }
    }
}

/// The same with a disk that refused what the buffer let go of: the frames from before the arm are
/// still in memory, and get a file of their own, as a part of the take.
#[test]
fn a_punch_whose_start_is_outside_keeps_its_lead_beside_it_after_a_refused_spill() {
    for (tag, press, before_press) in presses(OUTSIDE) {
        let tag = format!("kept-lead-refused-{tag}");
        let mut case = Case::new(&tag, OUTSIDE, press);
        let blocked = refused_start_file(&case.punch.path);
        std::fs::create_dir_all(&blocked).unwrap();
        case.deliver(800 * BLOCK);
        case.place();
        case.deliver(4 * BLOCK);
        let left = case.close();
        std::fs::remove_dir(&blocked).unwrap();
        let oldest = ARM + 800 * BLOCK - 4 * RATE;
        let [own, _, before] = &left.audio;
        assert!(own.as_ref().unwrap() == &frames(oldest..left.end), "{tag}: what the buffer held");
        assert!(before.as_ref().expect("kept beside the take") == &frames(0..ARM), "{tag}: the frames before the arm");
        let capture = left.capture(&left.before);
        assert_eq!((capture.part, capture.before_press), (Some(TakePart::Beginning), before_press.min(ARM)), "{tag}");
        assert_eq!(capture.end, oldest - ARM, "{tag}: what the disk refused after them");
        assert!(left.reason.unwrap().contains(&format!("its first {oldest} frames")), "{tag}: one figure for all that precedes the take");
    }
}

/// The start is placed and the press is not: the take begins at its latch as before, and what the
/// input delivered before that is in a file beside it, whole, whether it was in memory or on disk,
/// and wherever the buffer had come to when the start was placed.
#[test]
fn a_placed_punch_without_a_located_press_keeps_the_earlier_audio_beside_it() {
    for (when, latch, waits) in [("memory", INSIDE, BLOCK), ("late", INSIDE, 800 * BLOCK), ("in-time", ARM + 200_024, 800 * BLOCK)] {
        for (tag, press, before_press) in presses(latch) {
            let tag = format!("kept-lead-placed-{tag}-{when}");
            let mut case = Case::new(&tag, latch, press);
            case.deliver(waits);
            case.place();
            case.deliver(4 * BLOCK);
            let left = case.close();
            assert_eq!(left.reason, None, "{tag}: placed");
            let [own, kept, before] = &left.audio;
            assert!(own.as_ref().unwrap() == &frames(latch..left.end), "{tag}: the take begins at its latch");
            assert_eq!(kept, &None, "{tag}: no file that says the take is not placed");
            assert!(before.as_ref().expect("kept beside the take") == &frames(0..latch), "{tag}: every frame before it, once");
            let capture = left.capture(&left.before);
            assert_eq!((capture.part, capture.before_press), (Some(TakePart::Before), before_press.min(latch)), "{tag}");
            assert_eq!(capture.completeness(), Completeness::NotKnown, "{tag}: how far back the press lies is not known");
            let apart = Apart {
                track: TrackId(1),
                part: Part::Before,
                frames: latch,
                held: latch,
                file: Some(left.before.clone()),
                rate: RATE as u32,
                known: false,
            };
            assert_eq!(left.unplaced.expect("said").apart, vec![apart], "{tag}");
        }
    }
}

/// Negative control: a press that is located gives the take its own lead, and nothing stays beside
/// it, whether its start was placed at once or late.
#[test]
fn a_placed_punch_with_a_located_press_has_nothing_beside_it() {
    let press = ARM - 496;
    for (when, waits) in [("memory", BLOCK), ("late", 800 * BLOCK)] {
        let mut case = Case::new(&format!("kept-lead-located-{when}"), INSIDE, Some(press));
        case.deliver(waits);
        case.place();
        case.deliver(4 * BLOCK);
        let left = case.close();
        let [own, kept, before] = &left.audio;
        assert!(own.as_ref().unwrap() == &frames(press..left.end), "{when}: from the press");
        assert_eq!((kept, before, &left.unplaced), (&None, &None, &None), "{when}");
        assert!(left.capture(&left.own).is_complete(), "{when}");
    }
}

/// Stop before the placed start was reached: the take has no frame, and what came before it is all
/// there is, kept as the audio of a recording that was stopped before it began, not of a disk error.
#[test]
fn stop_before_a_placed_start_keeps_the_earlier_audio() {
    for (tag, press, before_press) in presses(ARM + 2_024) {
        let mut case = Case::new(&format!("kept-lead-stopped-{tag}"), ARM + 2_024, press);
        case.deliver(2 * BLOCK);
        case.place();
        case.deliver(BLOCK);
        let left = case.close();
        assert!(left.audio[2].as_ref().expect("kept") == &frames(0..ARM + 3 * BLOCK), "{tag}");
        let capture = left.capture(&left.before);
        assert_eq!((capture.part, capture.before_press), (None, before_press.min(left.end)), "{tag}");
        let unplaced = left.unplaced.expect("said");
        assert_eq!((unplaced.reason.as_str(), unplaced.cause), (start::STOPPED_WAITING, Some(KeptFor::StoppedWaiting)), "{tag}");
        assert_eq!((unplaced.kept, unplaced.apart), (vec![(TrackId(1), left.before.clone())], Vec::new()), "{tag}");
    }
}

/// Two takes, the disk fails one kept file, and the start is placed: the other's kept file holds the
/// whole beginning of its take. It says that of the beginning, never that the recording is complete.
#[test]
fn a_whole_part_beside_a_take_is_not_said_to_be_a_complete_recording() {
    let press = ARM - 496;
    let mut case = Case::new("kept-lead-two", ARM + 2_024, Some(press));
    let other = case.punch.path.with_file_name("kept-lead-two-other.wav");
    let _ = (std::fs::remove_file(&other), std::fs::remove_file(refused_start_file(&other)));
    case.punch.takes.push(TakeWriter::create(TrackId(2), vec![0], other.clone(), RATE as u32).unwrap());
    case.deliver(4 * RATE + 2 * BLOCK);
    case.punch.gate.as_mut().unwrap().fail_kept_file_for_test(1);
    case.deliver(2 * BLOCK);
    case.place();
    case.deliver(BLOCK);
    let kept = refused_start_file(&case.punch.path);
    let left = case.close();
    let _ = (std::fs::remove_file(&other), std::fs::remove_file(refused_start_file(&other)));
    assert_eq!(left.reason, None, "placed");
    assert!(left.audio[0].as_ref().unwrap() == &frames(ARM + 4 * BLOCK..left.end));
    assert!(left.audio[1].as_ref().unwrap() == &frames(0..ARM + 4 * BLOCK), "the whole beginning");
    let capture = left.capture(&kept);
    let healthy = left.unplaced.unwrap().apart.into_iter().find(|apart| apart.track == TrackId(1)).unwrap();
    assert_eq!((healthy.part, healthy.held), (Part::Beginning, healthy.frames), "nothing of that part is missing");
    assert_eq!((capture.part, capture.completeness()), (Some(TakePart::Beginning), Completeness::PartWhole));
    assert!(!capture.is_complete() && !capture.to_string().contains("recording is complete"), "{capture}");
}

/// A punch kept not placed after a refused disk, its press located: how much is missing is one
/// figure, counted from the press, in the reason and in the file's record, and the reason says so.
#[test]
fn what_a_kept_punch_lacks_is_one_figure_counted_from_the_press() {
    let mut punch = Punch::new("kept-lead-figure", ARM);
    // Exactly as `a_punch_that_cannot_be_placed_says_so_in_its_own_file`, with its record read.
    let (reader, input_start, mut mapping, observed, now) = late_clocked_start(ARM + 200, ARM - 500, 0);
    let mut gate = WriterStart::new(reader, start::History::new(1, HELD), input_start);
    gate.refuse_spill_for_test();
    punch.gate = Some(gate);
    punch.deliver(8 * BLOCK);
    assert!(mapping.service(Some(&observed), Some(now)));
    punch.deliver(BLOCK);
    let reason = punch.recorder.shared.unplaced.lock().unwrap().clone().unwrap();
    let mut files = Vec::new();
    let _ = close_into(punch.takes, punch.gate, &mut files);
    let _ = std::fs::remove_file(&punch.path);
    let missing = 500 + 4 * BLOCK;
    let own = files.iter().find(|file| file.path == punch.path).unwrap().capture;
    assert_eq!((own.known, own.beginning), (true, missing));
    assert!(reason.contains(&format!("its first {missing} frames (32 ms)")) && reason.ends_with("counted from the Record press"), "{reason}");
}

/// An input that stopped calling back just before Stop, with nobody having asked in between, is not
/// known to have delivered everything up to Stop. One that called back within its own schedule is,
/// and so is one whose newest callback the writer has not seen yet.
#[test]
fn an_input_silent_since_just_before_stop_leaves_nothing_known_to_be_complete() {
    use std::time::Duration;
    for (tag, block, silent_ms, unseen, known) in [
        ("running", BLOCK, 50, false, true),
        ("stopped", BLOCK, 101, false, false),
        ("long blocks", 8_192, 300, false, true),
        ("long blocks stopped", 8_192, 700, false, false),
        ("called back since", BLOCK, 5_000, true, true),
    ] {
        let mut r = Recorder::detached("in");
        let file = RecordedFile {
            path: PathBuf::from("Vox unplaced.wav"),
            track: TrackId(1),
            frames: 10,
            channels: 1,
            rate: RATE as u32,
            from_latch: None,
            capture: Capture { rate: RATE as u32, known: true, ..Capture::default() },
        };
        r.writer = Some((std::thread::spawn(Written::default), Vec::new()));
        *r.shared.files.lock().unwrap() = vec![file];
        r.shared.block_frames.store(block, Ordering::Relaxed);
        r.shared.start_capture();
        r.shared.beats.fetch_add(1, Ordering::Relaxed);
        let heard = std::time::Instant::now();
        r.shared.hear(heard);
        if unseen {
            r.shared.beats.fetch_add(1, Ordering::Relaxed);
        }
        r.finish_at(heard + Duration::from_millis(silent_ms));
        assert_eq!(r.files()[0].capture.known, known, "{tag}");
    }
}

/// The input had delivered nothing before the arm, and the press, located, lies after the first frame
/// captured (it fell in that block): the frames before it at the head of the kept file are said,
/// though none of them is from before the arm.
#[test]
fn frames_captured_before_a_press_after_the_arm_are_said_too() {
    let path = transit_test_support::TestDir::file("kept-lead-none", "wav").to_path_buf();
    let _ = (std::fs::remove_file(&path), std::fs::remove_file(refused_start_file(&path)));
    let shared = Shared::new(CaptureRing::new(8));
    shared.first_frame.store(ARM, Ordering::Release);
    let (reader, input_start, mut mapping, observed, now) = late_clocked_start(ARM + 248, ARM + 104, 0);
    let mut takes = vec![TakeWriter::create(TrackId(1), vec![0], path.clone(), RATE as u32).unwrap()];
    let mut gate = Some(WriterStart::new(reader, start::History::new(1, HELD), input_start));
    let mut next = ARM;
    let mut deliver = |gate: &mut Option<WriterStart>, takes: &mut Vec<TakeWriter>, blocks: u64| {
        for _ in 0..blocks {
            write_block(&shared, gate, takes, &frames(next..next + BLOCK), 1);
            next += BLOCK;
        }
    };
    deliver(&mut gate, &mut takes, HELD as u64 / BLOCK + 2);
    gate.as_mut().unwrap().fail_kept_file_for_test(0);
    deliver(&mut gate, &mut takes, 2);
    assert!(mapping.service(Some(&observed), Some(now)));
    deliver(&mut gate, &mut takes, 1);
    let mut files = Vec::new();
    let _ = close_into(takes, gate, &mut files);
    let kept = refused_start_file(&path);
    let capture = files.iter().find(|file| file.path == kept).unwrap_or_else(|| panic!("the kept file: {files:?}")).capture;
    let _ = (std::fs::remove_file(&path), std::fs::remove_file(&kept));
    assert_eq!((capture.part, capture.before_press), (Some(TakePart::Beginning), 104));
}

/// What came before the press is never understated: the press may lie in audio the input had not
/// delivered yet, by its longest block and the latency it reports. Both are added wherever the press
/// is not located, and a file whose history held nothing says them too; never more than the file
/// holds, and nothing is added to a press that is located.
#[test]
fn what_may_be_from_before_the_press_counts_the_block_and_the_latency_it_may_lie_in() {
    // Shorter than [`OUTSIDE`] is far: a start one block early is moved, not refused.
    let (longest, latency) = (900, 500);
    let late = |punch: &Punch| {
        punch.recorder.shared.block_frames.store(longest, Ordering::Relaxed);
        punch.recorder.shared.latency_frames.store(latency, Ordering::Relaxed);
    };
    // Refused before it was placed: from memory, and from what had gone to disk.
    for (tag, n) in [("soon", 40 * BLOCK), ("late", 800 * BLOCK)] {
        let punch = Punch::new(&format!("kept-lead-slack-{tag}"), ARM);
        late(&punch);
        let (_, unplaced, _) = punch.refused_after(n);
        assert_eq!(unplaced.unwrap().files[0].capture.before_press, ARM + longest + latency, "{tag}");
    }
    // The history held nothing before the arm: a gap in the input ends right there.
    let mut punch = Punch::new("kept-lead-slack-empty", ARM);
    late(&punch);
    punch.next = ARM + 8 * BLOCK;
    punch.recorder.shared.first_frame.store(punch.next, Ordering::Release);
    let (_, unplaced, _) = punch.refused_after(40 * BLOCK);
    assert_eq!(unplaced.unwrap().files[0].capture.before_press, longest + latency, "nothing held");
    punch = Punch::new("kept-lead-slack-short", ARM);
    punch.recorder.shared.latency_frames.store(10 * RATE, Ordering::Relaxed);
    let (end, unplaced, _) = punch.refused_after(BLOCK);
    assert_eq!(unplaced.unwrap().files[0].capture.before_press, end, "never more than the file");
    // Placed, and the press is not: beside the take, and in its own file when it is outside.
    for (tag, latch) in [("beside", ARM + 4_096), ("outside", OUTSIDE)] {
        let mut case = Case::new(&format!("kept-lead-slack-{tag}"), latch, None);
        late(&case.punch);
        case.deliver(20 * BLOCK);
        case.place();
        case.deliver(4 * BLOCK);
        let left = case.close();
        let path = if latch == OUTSIDE { &left.own } else { &left.before };
        assert_eq!(left.capture(path).before_press, ARM + longest + latency, "{tag}");
    }
}

/// An input that reports no latency has one all the same: a second is allowed for it, as recovery does,
/// and the file's record says that it was not reported. Never for a press that is located, nor for a
/// latency that is reported as zero.
#[test]
fn an_input_that_reports_no_latency_is_allowed_a_second_and_the_record_says_so() {
    let unreported = |punch: &Punch| punch.recorder.shared.latency_frames.store(crate::record::NO_LATENCY, Ordering::Relaxed);
    for (tag, n) in [("soon", 200 * BLOCK), ("late", 800 * BLOCK)] {
        let punch = Punch::new(&format!("kept-lead-unreported-{tag}"), ARM);
        unreported(&punch);
        let (_, unplaced, _) = punch.refused_after(n);
        let capture = unplaced.unwrap().files[0].capture;
        assert_eq!((capture.before_press, capture.latency_unreported), (ARM + BLOCK + RATE, true), "{tag}");
        assert!(capture.to_string().ends_with("(the input reported no latency; one second is allowed for it)"), "{capture}");
        let (_, unplaced, _) = Punch::new(&format!("kept-lead-reported-{tag}"), ARM).refused_after(n);
        assert!(!unplaced.unwrap().files[0].capture.latency_unreported, "{tag}: zero is a report");
    }
    for (tag, latch, press) in [("beside", ARM + 200 * BLOCK, None), ("outside", OUTSIDE, None), ("located", OUTSIDE, Some(OUTSIDE - 500))] {
        let mut case = Case::new(&format!("kept-lead-unreported-{tag}"), latch, press);
        unreported(&case.punch);
        case.deliver(300 * BLOCK);
        case.place();
        case.deliver(4 * BLOCK);
        let left = case.close();
        let capture = left.capture(if latch == OUTSIDE { &left.own } else { &left.before });
        // A located press is where the file begins.
        let expected = if press.is_some() { (0, false) } else { (ARM + BLOCK + RATE, true) };
        assert_eq!((capture.before_press, capture.latency_unreported), expected, "{tag}");
    }
}

/// The record says that a second was allowed only where that second is in the figure: not where a clock
/// that put the press after its latch says more, and not where the file is shorter than the rest of it.
#[test]
fn the_allowed_second_is_said_only_where_it_is_in_the_figure() {
    for (tag, latch, figure, said) in [("less", OUTSIDE, ARM + BLOCK + RATE, true), ("more", ARM + 300 * BLOCK, ARM + 300 * BLOCK, false)] {
        let mut case = Case::new(&format!("kept-lead-allowed-{tag}"), latch, Some(latch + 96));
        case.punch.recorder.shared.latency_frames.store(crate::record::NO_LATENCY, Ordering::Relaxed);
        case.deliver(400 * BLOCK);
        case.place();
        case.deliver(4 * BLOCK);
        let left = case.close();
        let capture = left.capture(if latch == OUTSIDE { &left.own } else { &left.before });
        assert_eq!((capture.before_press, capture.latency_unreported), (figure, said), "{tag}");
    }
    let mut case = Case::new("kept-lead-allowed-short", INSIDE, None);
    case.punch.recorder.shared.latency_frames.store(crate::record::NO_LATENCY, Ordering::Relaxed);
    case.deliver(BLOCK);
    case.place();
    case.deliver(4 * BLOCK);
    let left = case.close();
    let capture = left.capture(&left.before);
    assert_eq!((capture.before_press, capture.latency_unreported), (INSIDE, false), "the file ends before it");
}

/// The latency an input reports when it is opened, in its frames, never rounded down.
#[test]
fn an_opened_input_knows_the_latency_it_reports_in_frames() {
    use std::time::Duration;
    use transit_audio_backend as ab;
    for (reported, frames) in
        [(None, crate::record::NO_LATENCY), (Some(Duration::ZERO), 0), (Some(Duration::from_millis(5)), 240), (Some(Duration::from_nanos(1)), 1)]
    {
        let mut fake =
            ab::fake::FakeBackend::new(ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32)).named("ASIO", "duplex").with_capture(1, false);
        if let Some(reported) = reported {
            fake = fake.with_latency(reported);
        }
        let recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).unwrap();
        assert_eq!(recorder.shared.latency_frames.load(Ordering::Relaxed), frames, "{reported:?}");
    }
}

/// The silence rule on a take as it is recorded: the capture callback counts its blocks, the take
/// writer hears them, and Stop is read at a given time after the last one heard. Up to 100 ms later the
/// take is known to be complete, and past that it is not.
#[test]
fn a_recorded_take_is_known_to_be_complete_only_when_the_input_was_heard_right_before_stop() {
    use std::time::Duration;
    use transit_audio_backend as ab;
    for (silent_ms, known) in [(0, true), (100, true), (101, false), (1_900, false)] {
        let format = ab::Format::new(RATE as u32, 1, ab::SampleFormat::F32);
        let fake = ab::fake::FakeBackend::new(format).named("ASIO", "duplex").with_capture(1, false);
        let mut recorder = Recorder::open_through(&crate::AudioConfig::default(), &fake).unwrap();
        let path = transit_test_support::TestDir::file(&format!("heard-before-stop-{silent_ms}"), "wav").to_path_buf();
        recorder.arm_with(vec![(TrackId(1), vec![0], path.clone())], None, None).unwrap();
        for k in 0..4 {
            let data = frames(k * BLOCK..(k + 1) * BLOCK);
            assert!(fake.pump_capture(BLOCK as usize, ab::Stamp::INVALID, format, &mut ab::fake::SliceSource { data: &data, channels: 1 }));
        }
        transit_mix::unmark_audio_thread();
        // Until the writer heard the last block: only then does the time it was heard count.
        let blocks = recorder.shared.beats.load(Ordering::Relaxed);
        let mut heard = None;
        transit_rt::testing::stall::until("the take writer heard the last block", || {
            heard = recorder.shared.heard.lock().unwrap().filter(|(seen, _)| *seen == blocks).map(|(_, at)| at);
            heard.is_some()
        });
        recorder.finish_at(heard.unwrap() + Duration::from_millis(silent_ms));
        let _ = std::fs::remove_file(&path);
        let [file] = recorder.files() else { panic!("one take: {:?}", recorder.files()) };
        assert_eq!((file.frames, file.capture.known), (4 * BLOCK, known), "{silent_ms} ms");
    }
}
