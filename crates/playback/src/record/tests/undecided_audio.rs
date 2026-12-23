//! #846: captured audio whose recording start is not decided yet. It waits in the writer's bounded
//! buffer and, past that, in each take's kept file; a late start takes it from there, a refusal
//! leaves it there, and a disk that fails costs only what it did not take. The gate is stepped here
//! block by block: nothing waits on time.
use super::*;
use crate::record::late_latch::{RATE, clean_history, frames, host_of, input_key, late_clocked_start, point};
use crate::record::unplaced::{Apart, Part};
use transit_audio_io::take_origin::flags;

mod kept_lead;

/// The first frame captured after arm. The starts below lie on whole microseconds of host time, so
/// each maps to its exact input frame.
const ARM: u64 = 10_240;
const BLOCK: u64 = 256;
/// The pre-start buffer of these gates, in frames: four blocks.
const HELD: usize = 1_024;

/// A mono pass whose start is applied when the test says so.
struct Pass {
    shared: Shared,
    takes: Vec<TakeWriter>,
    path: PathBuf,
    gate: Option<WriterStart>,
    mapping: start::mapping::Mapping,
    publisher: start::Publisher,
    reader: start::Reader,
    control: start::Control,
    key: crate::device_clock::ClockKey,
    next: u64,
}

impl Pass {
    fn new(tag: &str) -> Pass {
        let path = transit_test_support::TestDir::file(tag, "wav").to_path_buf();
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(transit_model::refused_start_file(&path));
        let takes = vec![TakeWriter::create(TrackId(1), vec![0], path.clone(), RATE as u32).unwrap()];
        let shared = Shared::new(CaptureRing::new(8));
        shared.start_capture();
        shared.first_frame.store(ARM, Ordering::Release);
        let key = input_key();
        let (mut control, publisher) = start::pair(transit_mix::EngineEpoch(846));
        let reader = control.prepare().unwrap();
        let (mapping, input_start) = start::mapping::pair(reader.clone(), key);
        let gate = Some(WriterStart::new(reader.clone(), start::History::new(1, HELD), input_start));
        Pass { shared, takes, path, gate, mapping, publisher, reader, control, key, next: ARM }
    }

    fn kept(&self) -> PathBuf {
        transit_model::refused_start_file(&self.path)
    }

    /// The writer receives the next `n` frames, a block at a time.
    fn deliver(&mut self, n: u64) {
        let end = self.next + n;
        while self.next < end {
            let to = end.min(self.next + BLOCK);
            write_block(&self.shared, &mut self.gate, &mut self.takes, &frames(self.next..to), 1);
            self.next = to;
        }
    }

    /// The start is applied, captured at input frame `at`; the clock worker has not placed it.
    fn start(&mut self, at: u64) {
        assert!(self.publisher.start(self.reader.ticket(), start::Point { host_ns: host_of(at), ..point(0) }));
    }

    /// The clock worker places the start applied at input frame `at`.
    fn place(&mut self, at: u64) {
        let (observed, now) = clean_history(self.key, at + RATE / 2);
        assert!(self.mapping.service(Some(&observed), Some(now)));
    }

    /// Ends the pass; the take's frames and the kept file's, each file removed.
    fn close(self) -> (Written, Option<Vec<f32>>, Option<Vec<f32>>) {
        let kept = self.kept();
        let written = close_pass(self.takes, self.gate);
        let read = |path: &std::path::Path| {
            let audio = path.is_file().then(|| decode(path).remove(0));
            let _ = std::fs::remove_file(path);
            audio
        };
        (written, read(&self.path), read(&kept))
    }
}

/// A start decided long after its first frames left the buffer: the take holds every frame from its
/// start, once, though more waits on disk than the writer moves in one pass and the input runs on
/// meanwhile. The kept file goes.
#[test]
fn a_start_placed_late_moves_its_beginning_from_disk_while_the_input_runs_on() {
    let mut pass = Pass::new("undecided-late");
    pass.start(ARM + 104);
    pass.deliver(300_000);
    assert_eq!(pass.takes[0].frames, 0, "nothing is written before the start is decided");
    assert!(pass.kept().is_file(), "what the buffer let go of is on disk");
    pass.place(ARM + 104);
    pass.deliver(BLOCK);
    assert!(pass.takes[0].frames < 300_000 - 104, "a bounded part moves in one pass");
    pass.deliver(10 * BLOCK);
    let end = pass.next;
    assert_eq!(pass.takes[0].frames, end - ARM - 104, "the take has caught up with the input");
    assert!(!pass.kept().exists(), "the kept file is no longer needed");
    let (((_, problem), unplaced), take, kept) = pass.close();
    assert_eq!((problem, unplaced, kept), (None, None, None));
    assert!(take.unwrap() == frames(ARM + 104..end), "every frame from the start, once, in order");
}

/// The same, stopped before the beginning has moved: closing the pass moves the rest.
#[test]
fn a_late_start_stopped_while_its_beginning_moves_is_whole() {
    let mut pass = Pass::new("undecided-late-stop");
    pass.start(ARM + 104);
    pass.deliver(300_000);
    pass.place(ARM + 104);
    pass.deliver(BLOCK);
    let end = pass.next;
    let (((_, problem), unplaced), take, kept) = pass.close();
    assert_eq!((problem, unplaced, kept), (None, None, None));
    assert!(take.unwrap() == frames(ARM + 104..end));
}

/// A start decided in time leaves nothing of what lies before it: the take begins at its start.
#[test]
fn a_start_inside_the_buffer_drops_the_kept_file_before_it() {
    let mut pass = Pass::new("undecided-in-time");
    pass.deliver(4 * HELD as u64);
    let at = pass.next - 302;
    pass.start(at);
    pass.place(at);
    pass.deliver(BLOCK);
    assert!(!pass.kept().exists());
    let end = pass.next;
    let (((_, problem), unplaced), take, _) = pass.close();
    assert_eq!((problem, unplaced), (None, None));
    assert!(take.unwrap() == frames(at..end));
}

/// A refusal after the buffer let go of the beginning keeps every frame from the first captured.
#[test]
fn a_late_refusal_keeps_every_frame_from_the_first_captured() {
    let mut pass = Pass::new("undecided-refused");
    pass.start(ARM + 104);
    pass.deliver(8 * HELD as u64);
    pass.mapping.refuse_for_test(3);
    pass.deliver(BLOCK);
    let end = pass.next;
    let (((takes, problem), unplaced), take, kept) = pass.close();
    assert!(takes.is_empty() && problem.is_none() && take.is_none());
    assert_eq!(unplaced.unwrap().reason, start::INPUT_SILENT);
    assert!(kept.unwrap() == frames(ARM..end));
}

/// Stop while the start still waits for the device clock (the output may even have gone quiet, so
/// that no output frame ever ends the wait): the audio is kept, not placed, and says why.
#[test]
fn stop_while_the_start_waits_keeps_the_audio() {
    let mut pass = Pass::new("undecided-waiting");
    assert!(pass.publisher.waiting(pass.reader.ticket()));
    pass.deliver(2 * BLOCK);
    pass.reader.cancel();
    write_block(&pass.shared, &mut pass.gate, &mut pass.takes, &[], 1);
    let end = pass.next;
    let (((takes, problem), unplaced), _, kept) = pass.close();
    assert!(takes.is_empty() && problem.is_none());
    let unplaced = unplaced.unwrap();
    assert_eq!((unplaced.reason.as_str(), unplaced.at_stop), (start::STOPPED_WAITING, true));
    assert!(kept.unwrap() == frames(ARM..end));
}

/// A start that fails (no output clock, or no map of an external clock) does not end the recording:
/// what is played after it is kept too, not placed, with the failure's reason.
#[test]
fn a_failed_start_keeps_the_audio_until_stop() {
    let mut pass = Pass::new("undecided-failed");
    let ticket = pass.reader.ticket();
    assert!(pass.publisher.waiting(ticket));
    pass.deliver(8 * HELD as u64);
    assert!(pass.publisher.fail(ticket, Some(start::StartFailure::Clock)));
    pass.deliver(8 * BLOCK);
    assert!(pass.shared.armed(), "the capture goes on");
    let end = pass.next;
    let (((takes, problem), unplaced), _, kept) = pass.close();
    assert!(takes.is_empty() && problem.is_none());
    let unplaced = unplaced.unwrap();
    assert_eq!(unplaced.reason, start::StartFailure::Clock.reason());
    assert!(unplaced.files.len() == 1 && unplaced.files[0].capture.is_complete(), "not placed, and complete: {unplaced:?}");
    assert!(kept.unwrap() == frames(ARM..end));
}

/// Stop while the start was never taken up (the output does not call back, the separate input does),
/// before the buffer let go of anything: Record was accepted, so the audio is kept, not placed.
#[test]
fn stop_before_the_output_takes_the_start_up_keeps_the_audio() {
    let mut pass = Pass::new("undecided-pending");
    pass.deliver(2 * BLOCK);
    assert_eq!(pass.reader.status(), start::Status::Pending);
    assert!(!pass.kept().exists(), "nothing has left the buffer");
    pass.reader.cancel();
    write_block(&pass.shared, &mut pass.gate, &mut pass.takes, &[], 1);
    let end = pass.next;
    let (((takes, problem), unplaced), _, kept) = pass.close();
    assert!(takes.is_empty() && problem.is_none());
    let unplaced = unplaced.expect("kept, and said");
    assert_eq!((unplaced.reason.as_str(), unplaced.at_stop), (start::STOPPED_WAITING, true));
    assert!(kept.unwrap() == frames(ARM..end));
}

/// The writer is starved: the start waits for the device clock and is cancelled between two of its
/// passes, so it never sees the wait. What it keeps does not depend on what it saw.
#[test]
fn a_wait_the_writer_never_saw_keeps_the_audio() {
    let mut pass = Pass::new("undecided-unseen");
    pass.deliver(BLOCK);
    assert!(pass.publisher.waiting(pass.reader.ticket()));
    pass.reader.cancel();
    pass.deliver(BLOCK);
    let end = pass.next;
    let (((takes, _), unplaced), _, kept) = pass.close();
    assert!(takes.is_empty() && unplaced.is_some());
    assert!(kept.unwrap() == frames(ARM..end));
}

/// What discards a count-in's audio is the musician's own cancel of it, carried by the ticket, never
/// that a count-in was planned or clicking: ended by anything else (the host's stop for a dead
/// output or a device fault, a followed clock that is lost, a replaced session, all of which end
/// the ticket through Main's or the audio thread's plain cancel) its audio is kept. A count-in that
/// is over (the start waits for the clock after it) is one no longer: a cancel keeps the audio.
#[test]
fn only_the_musicians_own_cancel_of_a_count_in_discards_its_audio() {
    type Stage = fn(&mut Pass);
    let planned: Stage = |pass| pass.control.plan_count_in(pass.reader.ticket());
    let running: Stage = |pass| assert!(pass.publisher.counting_in(pass.reader.ticket()));
    let ended: Stage = |pass| {
        let ticket = pass.reader.ticket();
        assert!(pass.publisher.counting_in(ticket) && pass.publisher.waiting(ticket));
    };
    // The host's order at Stop: the musician's cancel, then the plain one every stop makes.
    let user: Stage = |pass| {
        pass.control.cancel_count_in_by_user();
        pass.reader.cancel();
    };
    let main: Stage = |pass| pass.reader.cancel();
    let audio: Stage = |pass| pass.publisher.cancel(pass.reader.ticket());
    let refused: Stage = |pass| assert!(pass.publisher.fail(pass.reader.ticket(), None));
    for (stage, reach) in [("planned", planned), ("running", running), ("ended", ended)] {
        for (by, cancel) in [("user", user), ("main", main), ("audio", audio), ("refused", refused)] {
            let keeps = by != "user" || stage == "ended";
            let mut pass = Pass::new(&format!("undecided-count-in-{stage}-{by}"));
            pass.deliver(BLOCK);
            reach(&mut pass);
            cancel(&mut pass);
            assert_eq!(pass.reader.status(), start::Status::Cancelled);
            pass.deliver(BLOCK);
            let end = pass.next;
            let (((takes, problem), unplaced), _, kept) = pass.close();
            assert!(takes.is_empty() && problem.is_none(), "{stage} by {by}");
            assert_eq!((unplaced.is_some(), kept.is_some()), (keeps, keeps), "{stage} by {by}");
            assert!(kept.is_none_or(|audio| audio == frames(ARM..end)), "{stage} by {by}: every frame since the press");
        }
    }
}

/// The start fails during a count-in, for each reason it can: everything since the press is kept,
/// also what a long count-in's buffer let go of, though the musician presses Stop afterwards in
/// what is still that count-in. The failure came first.
#[test]
fn a_start_that_fails_in_its_count_in_keeps_everything_and_a_later_stop_changes_nothing() {
    use start::StartFailure::{Clock, Position, Speed, Timeline};
    for failure in [Clock, Timeline, Position, Speed] {
        let mut pass = Pass::new(&format!("undecided-count-in-failed-{failure:?}"));
        let ticket = pass.reader.ticket();
        pass.control.plan_count_in(ticket);
        assert!(pass.publisher.counting_in(ticket));
        pass.deliver(8 * HELD as u64);
        assert!(pass.publisher.fail(ticket, Some(failure)));
        assert!(!pass.control.cancel_count_in_by_user(), "there is no count-in left to cancel");
        pass.reader.cancel();
        pass.deliver(BLOCK);
        let end = pass.next;
        let (((takes, problem), unplaced), _, kept) = pass.close();
        assert!(takes.is_empty() && problem.is_none());
        assert_eq!(unplaced.expect("said").reason, failure.reason());
        assert!(kept.expect("kept") == frames(ARM..end), "{failure:?}: every frame since the press");
    }
}

/// The input ends in a count-in that nothing ever decides (the output and its clock are dead): the
/// writer's own deadline ends the wait, and the audio is kept.
#[test]
fn a_count_in_the_writer_gives_up_on_keeps_the_audio() {
    let mut pass = Pass::new("undecided-count-in-deadline");
    assert!(pass.publisher.counting_in(pass.reader.ticket()));
    pass.deliver(8 * HELD as u64);
    let end = pass.next;
    pass.shared.stop_capture();
    let kept = pass.kept();
    let ((takes, problem), unplaced) = write_pass(&pass.shared, std::mem::take(&mut pass.takes), 1, pass.gate.take());
    assert!(takes.is_empty() && problem.is_none(), "{problem:?}");
    assert_eq!(unplaced.expect("said").reason, start::UNANSWERED);
    assert!(decode(&kept).remove(0) == frames(ARM..end));
    std::fs::remove_file(&kept).unwrap();
}

/// The one case that keeps nothing: the musician cancels during the count-in, however long it was,
/// and nothing had failed. No file is left.
#[test]
fn the_musicians_cancel_of_a_count_in_keeps_nothing() {
    let mut pass = Pass::new("undecided-count-in");
    assert!(pass.publisher.counting_in(pass.reader.ticket()));
    pass.deliver(8 * HELD as u64);
    assert!(pass.kept().is_file(), "until then what the buffer let go of waits on disk");
    assert!(pass.control.cancel_count_in_by_user());
    write_block(&pass.shared, &mut pass.gate, &mut pass.takes, &[], 1);
    assert!(!pass.shared.armed());
    let (((takes, problem), unplaced), take, kept) = pass.close();
    assert!(takes.is_empty() && problem.is_none());
    assert_eq!((unplaced, take, kept), (None, None, None));
}

/// A count-in that ends in a recording leaves none of what waited on disk during it: the take
/// begins at its start.
#[test]
fn a_count_in_that_ends_in_a_recording_leaves_no_kept_file() {
    let mut pass = Pass::new("undecided-count-in-starts");
    assert!(pass.publisher.counting_in(pass.reader.ticket()));
    pass.deliver(8 * HELD as u64);
    let at = pass.next - 302;
    pass.start(at);
    pass.place(at);
    pass.deliver(BLOCK);
    assert!(!pass.kept().exists());
    let end = pass.next;
    let (((_, problem), unplaced), take, _) = pass.close();
    assert_eq!((problem, unplaced), (None, None));
    assert!(take.unwrap() == frames(at..end));
}

/// Stop behind a clock worker that never decides the start: the writer gives up after a bounded
/// number of its own passes, and the audio is kept, not placed.
#[test]
fn stop_gives_up_on_a_start_nobody_decides_and_keeps_the_audio() {
    let mut pass = Pass::new("undecided-stop");
    pass.start(ARM + 104);
    pass.deliver(8 * HELD as u64);
    let end = pass.next;
    pass.shared.stop_capture();
    let kept = pass.kept();
    let ((takes, problem), unplaced) = write_pass(&pass.shared, std::mem::take(&mut pass.takes), 1, pass.gate.take());
    assert!(takes.is_empty() && problem.is_none(), "{problem:?}");
    let unplaced = unplaced.unwrap();
    assert_eq!((unplaced.reason.as_str(), unplaced.at_stop), (start::UNANSWERED, true));
    assert!(decode(&kept).remove(0) == frames(ARM..end));
    std::fs::remove_file(&kept).unwrap();
}

/// The kept file is readable at every header rewrite, while the start is undecided and after its
/// refusal: a crash later finds the audio written until then.
#[test]
fn the_kept_file_covers_its_audio_at_every_header_rewrite() {
    let mut pass = Pass::new("undecided-header");
    pass.start(ARM + 104);
    pass.deliver(4 * HELD as u64);
    pass.gate.as_mut().unwrap().write_headers();
    let let_go = pass.next - HELD as u64;
    assert!(decode(&pass.kept()).remove(0) == frames(ARM..let_go), "undecided: what the buffer let go of");
    pass.mapping.refuse_for_test(3);
    pass.deliver(BLOCK);
    pass.gate.as_mut().unwrap().write_headers();
    assert!(decode(&pass.kept()).remove(0) == frames(ARM..pass.next), "refused: everything");
    let _ = pass.close();
}

/// The disk refuses the kept file while the start is undecided (its name is taken by a folder, as a
/// full disk refuses a create): the failure is known at once, nothing stops or panics, the take
/// begins in what the buffer still holds, and the reason names what is missing.
#[test]
fn a_disk_that_refuses_the_kept_file_is_said_at_once_and_costs_only_what_it_refused() {
    let mut pass = Pass::new("undecided-disk");
    let blocked = pass.kept();
    std::fs::create_dir_all(&blocked).unwrap();
    pass.start(ARM + 104);
    pass.deliver(HELD as u64);
    assert_eq!(pass.gate.as_ref().unwrap().error(), None);
    pass.deliver(BLOCK);
    let error = pass.gate.as_ref().unwrap().error().expect("said with the first frame refused");
    assert!(error.contains(&*blocked.to_string_lossy()), "{error}");
    pass.deliver(BLOCK);
    let from = pass.next - HELD as u64;
    pass.place(ARM + 104);
    pass.deliver(BLOCK);
    let end = pass.next;
    let reason = pass.shared.unplaced.lock().unwrap().clone();
    let (((_, problem), unplaced), take, _) = pass.close();
    assert_eq!(problem, None, "the take itself was written");
    assert!(take.unwrap() == frames(from..end), "everything still held, not placed");
    assert_eq!(reason.unwrap(), format!("{}; its first {} frames (11 ms) are missing", start::OUTSIDE_HISTORY, from - ARM));
    assert!(unplaced.is_none(), "no file beside the take holds any of it: {unplaced:?}");
    std::fs::remove_dir(&blocked).unwrap();
}

/// The disk takes a part of what the buffer lets go of, then fails: the take, which cannot be placed
/// on what is left, does not say that its beginning is gone. It is not in its file, a part of it is
/// in the kept one, and each is counted.
#[test]
fn a_beginning_the_disk_took_only_in_part_is_said_as_apart_and_counted() {
    let mut pass = Pass::new("undecided-part");
    pass.start(ARM + 104);
    pass.deliver(HELD as u64 + 2 * BLOCK);
    pass.gate.as_mut().unwrap().fail_kept_file_for_test(0);
    pass.deliver(2 * BLOCK);
    pass.place(ARM + 104);
    pass.deliver(BLOCK);
    let (end, path) = (pass.next, pass.kept());
    let reason = pass.shared.unplaced.lock().unwrap().clone().unwrap();
    let (((_, problem), unplaced), take, kept) = pass.close();
    assert_eq!(problem, None);
    assert!(take.unwrap() == frames(ARM + 4 * BLOCK..end));
    assert!(kept.unwrap() == frames(ARM..ARM + 2 * BLOCK));
    assert_eq!(reason, format!("{}; its first 1024 frames (21 ms) are not in its file", start::OUTSIDE_HISTORY));
    let apart = Apart { track: TrackId(1), part: Part::Beginning, frames: 1_024, held: 512, file: Some(path), rate: RATE as u32, known: true };
    let unplaced = unplaced.unwrap();
    assert_eq!((unplaced.apart, unplaced.kept, unplaced.lost), (vec![apart], Vec::new(), Vec::new()));
}

/// The same for a punch that is placed: its take begins where the buffer does, and what of its
/// press lead is in the kept file, and what is lost, is counted from the press.
#[test]
fn a_placed_punch_counts_what_of_its_beginning_is_apart() {
    let mut punch = Punch::new("undecided-punch-part", ARM);
    let held = 4 * RATE;
    punch.deliver(held + 2 * BLOCK);
    punch.gate.as_mut().unwrap().fail_kept_file_for_test(0);
    punch.deliver(2 * BLOCK);
    assert!(punch.mapping.service(Some(&punch.observed), Some(punch.now)));
    punch.deliver(BLOCK);
    let (end, path) = (punch.next, transit_model::refused_start_file(&punch.path));
    assert_eq!(punch.recorder.unplaced(), None, "the punch is placed");
    let ((takes, problem), unplaced) = close_pass(punch.takes, punch.gate);
    assert_eq!((takes.len(), problem), (1, None));
    assert!(decode(&punch.path).remove(0) == frames(ARM + 1_024..end));
    assert!(decode(&path).remove(0) == frames(0..ARM + 512), "the frames before the arm, then what the disk took");
    let _ = (std::fs::remove_file(&punch.path), std::fs::remove_file(&path));
    // Pressed 500 frames before the arm; the take begins 1,024 after it.
    let apart = Apart { track: TrackId(1), part: Part::Beginning, frames: 1_524, held: 1_012, file: Some(path), rate: RATE as u32, known: true };
    let unplaced = unplaced.unwrap();
    assert_eq!((unplaced.apart, unplaced.kept), (vec![apart], Vec::new()));
}

/// Two takes, and the disk fails one of them while their beginnings move: the other goes on and is
/// whole. The one that failed holds what it got, its kept file everything, and only its rest is
/// said to be apart, by its track.
#[test]
fn one_take_that_fails_while_the_beginnings_move_costs_the_other_nothing() {
    let mut pass = Pass::new("undecided-one-fails");
    let other = pass.path.with_file_name("undecided-one-fails-other.wav");
    let other_kept = transit_model::refused_start_file(&other);
    let _ = (std::fs::remove_file(&other), std::fs::remove_file(&other_kept));
    pass.takes.push(TakeWriter::create(TrackId(2), vec![0], other.clone(), RATE as u32).unwrap());
    pass.start(ARM + 104);
    pass.deliver(300_000);
    pass.place(ARM + 104);
    pass.deliver(BLOCK);
    let got = pass.takes[1].frames;
    assert!(got > 0 && got < 300_000 - 104, "a part has moved");
    pass.takes[1].fail("the disk is full (test)");
    pass.deliver(10 * BLOCK);
    let end = pass.next;
    let (((takes, problem), unplaced), take, kept) = pass.close();
    assert_eq!(takes.len(), 2);
    assert!(problem.unwrap().contains("the disk is full"));
    assert!(take.unwrap() == frames(ARM + 104..end), "the healthy take is whole");
    assert_eq!(kept, None, "and needs no kept file");
    assert!(decode(&other).remove(0) == frames(ARM + 104..ARM + 104 + got));
    assert!(decode(&other_kept).remove(0) == frames(ARM..end), "every frame captured");
    let _ = (std::fs::remove_file(&other), std::fs::remove_file(&other_kept));
    let rest = end - ARM - 104 - got;
    let apart = Apart { track: TrackId(2), part: Part::Rest, frames: rest, held: rest, file: Some(other_kept), rate: RATE as u32, known: true };
    let unplaced = unplaced.unwrap();
    assert_eq!((unplaced.apart, unplaced.kept, unplaced.lost), (vec![apart], Vec::new(), Vec::new()));
}

/// The take cannot be written while its beginning moves into it: the kept file, which holds
/// everything, stays, and what follows joins it. The take got no frame, so it is not a placed one
/// with a part apart: its audio is kept, not placed.
#[test]
fn a_take_that_fails_while_its_beginning_moves_leaves_the_kept_file_whole() {
    let mut pass = Pass::new("undecided-take-fails");
    pass.start(ARM + 104);
    pass.deliver(4 * HELD as u64);
    pass.takes[0].fail("the disk is full (test)");
    pass.place(ARM + 104);
    pass.deliver(4 * BLOCK);
    let end = pass.next;
    let (((_, problem), unplaced), _, kept) = pass.close();
    assert!(problem.unwrap().contains("the disk is full"));
    let unplaced = unplaced.unwrap();
    assert_eq!((unplaced.reason.as_str(), unplaced.kept.len(), unplaced.apart.len()), (start::TAKE_FAILED, 1, 0));
    assert!(unplaced.files[0].capture.is_complete());
    assert!(kept.unwrap() == frames(ARM..end), "every frame captured");
}

/// Every take's file failed before the start was decided, and the pass ends while all of it is still
/// in memory: the kept file takes it, also when the musician then cancels the count-in it was in, or
/// stops: the failure came first and is the reason said, whether the writer sees the stop at its end
/// or in a pass before that.
#[test]
fn takes_that_all_failed_before_the_start_was_decided_keep_what_is_in_memory() {
    for (counting, stopped, seen) in [(false, false, false), (true, false, false), (true, false, true), (false, true, false), (false, true, true)] {
        let mut pass = Pass::new("undecided-all-failed");
        if counting {
            assert!(pass.publisher.counting_in(pass.reader.ticket()));
        } else if stopped {
            assert!(pass.publisher.waiting(pass.reader.ticket()));
        } else {
            pass.start(ARM + 104);
        }
        pass.deliver(2 * BLOCK);
        pass.takes[0].fail("the disk is full (test)");
        if counting {
            assert!(pass.control.cancel_count_in_by_user());
        }
        if stopped {
            pass.reader.cancel();
        }
        if seen {
            write_block(&pass.shared, &mut pass.gate, &mut pass.takes, &[], 1);
        }
        let end = pass.next;
        let (((takes, problem), unplaced), _, kept) = pass.close();
        assert!(takes.is_empty() && problem.unwrap().contains("the disk is full"));
        let unplaced = unplaced.expect("said");
        let what = format!("counting {counting}, stopped {stopped}, seen {seen}");
        assert_eq!((unplaced.reason.as_str(), unplaced.cause), (start::TAKE_FAILED, Some(transit_model::KeptFor::DiskError)), "{what}");
        assert!(kept.expect("kept") == frames(ARM..end), "{what}");
    }
}

/// A punch whose latch lies before everything still held (the disk refused the rest) is kept, not
/// placed, and its own descriptor says so before its first audio byte: a crash before the host
/// marks the plan never finds a file that claims to begin at its latch.
#[test]
fn a_punch_that_cannot_be_placed_says_so_in_its_own_file() {
    let latch = ARM + 200;
    let (reader, input_start, mut mapping, observed, now) = late_clocked_start(latch, ARM - 500, 0);
    let path = transit_test_support::TestDir::file("undecided-punch", "wav");
    let _ = std::fs::remove_file(&path);
    let origin = press::PassOrigin { pass: transit_model::PassId::from_bits(0x846), session_rate: RATE as u32 };
    let mut takes = vec![TakeWriter::create_origin(TrackId(1), vec![0], path.to_path_buf(), RATE as u32, Some((0, origin))).unwrap()];
    let shared = Shared::new(CaptureRing::new(8));
    shared.first_frame.store(ARM, Ordering::Release);
    let mut gate = WriterStart::new(reader, start::History::new(1, HELD), input_start);
    gate.refuse_spill_for_test();
    for k in 0..8 {
        gate.write(&shared, &mut takes, &frames(ARM + k * BLOCK..ARM + (k + 1) * BLOCK), 1).unwrap();
    }
    assert!(mapping.service(Some(&observed), Some(now)));
    gate.write(&shared, &mut takes, &frames(ARM + 8 * BLOCK..ARM + 9 * BLOCK), 1).unwrap();
    takes[0].write_header();
    drop(takes);
    assert!(shared.unplaced.lock().unwrap().is_some(), "kept, not placed");
    let bytes = std::fs::read(&path).unwrap();
    let transit_audio_io::take_origin::Origin::Verified(o) = transit_audio_io::take_origin::scan(&bytes, bytes.len() as u64).unwrap().origin else {
        panic!("the descriptor verifies")
    };
    assert_eq!((o.flags & flags::NOT_PLACED != 0, o.lead_frames), (true, 0));
    assert!(decode(&path).remove(0) == frames(ARM + 4 * BLOCK..ARM + 9 * BLOCK), "from the oldest frame held");
}

/// A punch pressed 500 frames before its take was armed, on a real recorder whose input ran before:
/// the writer's gate and its mono take. `held`: the frames of input the history held at the arm.
struct Punch {
    recorder: Recorder,
    _fake: transit_audio_backend::fake::FakeBackend,
    gate: Option<WriterStart>,
    takes: Vec<TakeWriter>,
    mapping: start::mapping::Mapping,
    observed: start::observed::History,
    now: u64,
    path: PathBuf,
    next: u64,
}

impl Punch {
    fn new(tag: &str, held: u64) -> Punch {
        use crate::record::late_latch::{BLOCK, gate, pumped};
        let (_fake, recorder) = pumped(held / BLOCK, 4);
        let (reader, input_start, mapping, observed, now) = late_clocked_start(held + 2_000, held - 500, 0);
        let path = transit_test_support::TestDir::file(tag, "wav").to_path_buf();
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(transit_model::refused_start_file(&path));
        let takes = vec![TakeWriter::create(TrackId(1), vec![0], path.clone(), RATE as u32).unwrap()];
        Punch { gate: Some(gate(&reader, input_start)), recorder, _fake, takes, mapping, observed, now, path, next: held }
    }

    /// The writer receives the next `n` frames (from the arm on), a block at a time.
    fn deliver(&mut self, n: u64) {
        let end = self.next + n;
        while self.next < end {
            let block = frames(self.next..self.next + BLOCK);
            self.recorder.shared.history.write(self.next, &block);
            write_block(&self.recorder.shared, &mut self.gate, &mut self.takes, &block, 1);
            self.next += BLOCK;
        }
    }

    /// `n` frames, then the refusal, then one more block; the end of the input and what the pass
    /// left.
    fn refused_after(mut self, n: u64) -> (u64, Option<Unplaced>, Option<Vec<f32>>) {
        self.deliver(n);
        self.mapping.refuse_for_test(3);
        self.deliver(BLOCK);
        let end = self.next;
        let kept = transit_model::refused_start_file(&self.path);
        let (_, unplaced) = close_pass(self.takes, self.gate);
        let audio = kept.is_file().then(|| decode(&kept).remove(0));
        let _ = std::fs::remove_file(&kept);
        (end, unplaced, audio)
    }
}

/// The clock side and the writer's gate of a start applied at input frame `at` for `press`.
fn pressed(press: start::Press, at: u64) -> (start::mapping::Mapping, Option<WriterStart>) {
    let (mut control, mut publisher) = start::pair(transit_mix::EngineEpoch(847));
    let reader = control.prepare_pressed(press).unwrap();
    assert!(publisher.start(reader.ticket(), start::Point { host_ns: host_of(at), ..point(0) }));
    let (mapping, input_start) = start::mapping::pair(reader.clone(), input_key());
    (mapping, Some(crate::record::late_latch::gate(&reader, input_start)))
}

/// A refused punch keeps what was played from its press, though the press lies before the first
/// frame its capture delivered: where in the input's history the press lies is not known without a
/// placed start, so everything the history held is kept, bit for bit, once. Refused at once, and
/// after the writer's buffer let go of its first frames. The host names the newest frame the input
/// had delivered at the press, and that is held: nothing after the press is missing. (Without that
/// frame it is not known: `a_refused_punch_whose_press_has_no_input_frame_is_not_known_to_be_complete`.)
#[test]
fn a_refused_punch_keeps_its_press_lead() {
    for (tag, n) in [("soon", 4 * BLOCK), ("late", 800 * BLOCK)] {
        let mut punch = Punch::new(&format!("undecided-punch-lead-{tag}"), ARM);
        let generation = punch.recorder.input_history().generation();
        let fallback = Some(start::PressFallback { generation, frame: ARM - 500 });
        (punch.mapping, punch.gate) = pressed(start::Press { host_ns: host_of(ARM - 500), fallback }, ARM + 2_000);
        let (end, unplaced, kept) = punch.refused_after(n);
        let kept = kept.expect("kept");
        assert_eq!(kept.len() as u64, end, "{tag}: the {ARM} frames before the arm, then every one since");
        assert!(kept == frames(0..end), "{tag}: bit for bit, in order");
        let unplaced = unplaced.unwrap();
        assert!(unplaced.files[0].capture.is_complete(), "{tag}: {unplaced:?}");
    }
}

/// The press lies further back than the input's history reaches: what is missing between the press
/// and the first frame kept is said, never "complete".
#[test]
fn a_refused_punch_whose_lead_is_partly_gone_says_how_much_is_missing() {
    // Longer than the history: at the writer's first pass the input is four blocks past the arm.
    let arm = 800 * BLOCK;
    let mut punch = Punch::new("undecided-punch-lost", arm);
    let history = punch.recorder.input_history();
    let (generation, oldest) = (history.generation(), arm + 4 * BLOCK - history.capacity());
    let press = start::Press { host_ns: host_of(oldest - 700), fallback: Some(start::PressFallback { generation, frame: oldest - 700 }) };
    (punch.mapping, punch.gate) = pressed(press, arm + 2_000);
    let (end, unplaced, kept) = punch.refused_after(4 * BLOCK);
    assert!(kept.unwrap() == frames(oldest..end), "from the oldest frame the history held");
    let held = unplaced.unwrap().files[0].capture;
    assert_eq!((held.known, held.beginning, held.gaps, held.end), (true, 700, 0, 0));
}

/// The press has no frame of this input to count from (the input had delivered nothing the host
/// could name, or was opened again since): how much of the lead is missing cannot be told, so the
/// kept file says that, never that it is complete.
#[test]
fn a_refused_punch_whose_press_has_no_input_frame_is_not_known_to_be_complete() {
    use transit_model::Completeness::NotKnown;
    for (tag, reopened) in [("none", false), ("reopened", true)] {
        let mut punch = Punch::new(&format!("undecided-punch-unknown-{tag}"), ARM);
        let generation = punch.recorder.input_history().generation() + 1_000;
        let fallback = reopened.then_some(start::PressFallback { generation, frame: ARM - 500 });
        (punch.mapping, punch.gate) = pressed(start::Press { host_ns: host_of(ARM - 500), fallback }, ARM + 2_000);
        let (end, unplaced, kept) = punch.refused_after(4 * BLOCK);
        assert!(kept.unwrap() == frames(0..end), "{tag}: everything is kept all the same");
        let held = unplaced.unwrap().files[0].capture;
        assert_eq!((held.completeness(), held.beginning), (NotKnown, 0), "{tag}: {held}");
    }
}

/// Record is refused when it is submitted, a block already captured since the take was armed: that
/// block and what follows until the pass is cleaned up are kept, with that reason and kind. With a
/// count-in asked for too: refused is not cancelled by the musician. Nothing captured: nothing said.
#[test]
fn a_record_refused_at_submission_keeps_what_was_captured() {
    for (count_in, blocks) in [(false, 1), (true, 1), (false, 0)] {
        let mut pass = Pass::new(&format!("undecided-refused-submission-{count_in}-{blocks}"));
        if count_in {
            pass.control.plan_count_in(pass.reader.ticket());
        }
        pass.deliver(blocks * BLOCK);
        assert!(pass.control.refuse());
        assert!(!pass.control.refuse() && !pass.control.cancel_count_in_by_user(), "the refusal came first");
        assert_eq!((pass.reader.status(), pass.reader.start_refused()), (start::Status::Cancelled, true));
        let end = pass.next;
        let (((takes, problem), unplaced), _, kept) = pass.close();
        assert!(takes.is_empty() && problem.is_none());
        if blocks == 0 {
            assert!(unplaced.is_none() && kept.is_none(), "{unplaced:?}");
            continue;
        }
        let unplaced = unplaced.expect("kept");
        assert_eq!((unplaced.reason.as_str(), unplaced.cause), (start::START_REFUSED, Some(transit_model::KeptFor::StartRefused)));
        assert!(unplaced.files[0].capture.is_complete());
        assert!(kept.expect("a file") == frames(ARM..end));
    }
}

/// Where the press of a refused punch lies among the frames from before the arm is not known, so all
/// of them are kept, and how many they are, with the block the press may lie in, is in the file's record. A start without a press has none.
#[test]
fn a_refused_punch_says_how_much_of_its_file_may_be_from_before_the_press() {
    for (tag, n) in [("soon", 4 * BLOCK), ("late", 800 * BLOCK)] {
        let (_, unplaced, _) = Punch::new(&format!("undecided-punch-before-{tag}"), ARM).refused_after(n);
        let file = unplaced.unwrap().files.remove(0);
        assert_eq!(file.capture.before_press, ARM + BLOCK, "{tag}");
        assert_eq!(file.from_latch, None, "{tag}: the start was not placed");
    }
    let mut pass = Pass::new("undecided-no-press");
    pass.start(ARM + 104);
    pass.deliver(8 * HELD as u64);
    pass.mapping.refuse_for_test(3);
    pass.deliver(BLOCK);
    let ((_, unplaced), ..) = pass.close();
    let capture = unplaced.unwrap().files[0].capture;
    assert_eq!((capture.before_press, capture.is_complete()), (0, true));
}

/// The start lies a little before the first frame captured after arm, so the take begins there: what
/// it lacks before it is counted.
#[test]
fn a_take_moved_to_the_first_captured_frame_counts_what_it_lacks() {
    let mut pass = Pass::new("undecided-moved");
    pass.shared.block_frames.store(BLOCK, Ordering::Relaxed);
    let (mapping, input_start) = start::mapping::pair(pass.reader.clone(), pass.key);
    let history = start::History::new(1, HELD).with_early_cap(RATE / 10);
    (pass.mapping, pass.gate) = (mapping, Some(WriterStart::new(pass.reader.clone(), history, input_start)));
    pass.start(ARM - 40);
    pass.place(ARM - 40);
    pass.deliver(4 * BLOCK);
    let mut files = Vec::new();
    let _ = close_into(pass.takes, pass.gate, &mut files);
    let _ = std::fs::remove_file(&pass.path);
    let [own] = files.as_slice() else { panic!("one file: {files:?}") };
    assert_eq!((own.capture.known, own.capture.beginning, own.capture.end), (true, 40, 0));
    assert_eq!(own.from_latch, Some(40), "and it begins that much after its start");
}

/// What a take kept not placed lacks of its beginning is a count in its record, not only words.
#[test]
fn a_take_that_cannot_be_placed_counts_what_precedes_it() {
    let mut pass = Pass::new("undecided-outside-count");
    pass.gate.as_mut().unwrap().refuse_spill_for_test();
    pass.start(ARM + 104);
    pass.deliver(HELD as u64 + 2 * BLOCK);
    pass.place(ARM + 104);
    pass.deliver(BLOCK);
    let (path, end) = (pass.path.clone(), pass.next);
    let mut files = Vec::new();
    let _ = close_into(pass.takes, pass.gate, &mut files);
    let _ = std::fs::remove_file(&path);
    let own = files.iter().find(|file| file.path == path).expect("the take's own file");
    assert_eq!(own.frames + own.capture.beginning, end - ARM);
    assert!(own.capture.known && own.capture.beginning > 0, "{:?}", own.capture);
    assert_eq!(own.from_latch, None, "where it lies is not known");
}

/// The disk fails a take that is placed: it stays on the timeline up to there, and how much follows
/// that is lost is counted, for its record and as a part that is not in it.
#[test]
fn a_placed_take_the_disk_cut_short_counts_what_it_lost() {
    let mut pass = Pass::new("undecided-cut-short");
    pass.start(ARM + 104);
    pass.place(ARM + 104);
    pass.deliver(4 * BLOCK);
    let got = pass.takes[0].frames;
    pass.takes[0].fail("the disk is full (test)");
    pass.deliver(3 * BLOCK);
    let path = pass.path.clone();
    let mut files = Vec::new();
    let (_, unplaced) = close_into(pass.takes, pass.gate, &mut files);
    let _ = std::fs::remove_file(&path);
    let [own] = files.as_slice() else { panic!("one file: {files:?}") };
    assert_eq!((own.frames, own.capture.known, own.capture.beginning, own.capture.end), (got, true, 0, 3 * BLOCK));
    let apart = Apart { track: TrackId(1), part: Part::Rest, frames: 3 * BLOCK, held: 0, file: None, rate: RATE as u32, known: true };
    assert_eq!(unplaced.expect("said").apart, vec![apart]);
}

/// What the input lost is added when it is closed. An input that went away, asked for a reset or fell
/// silent stopped counting, so nothing is known to be complete then, whatever its counters say.
#[test]
fn an_input_that_stopped_counting_leaves_nothing_known_to_be_complete() {
    use std::time::{Duration, Instant};
    let file = |known| crate::record::RecordedFile {
        path: PathBuf::from("Vox unplaced.wav"),
        track: TrackId(1),
        frames: 10,
        channels: 1,
        rate: RATE as u32,
        from_latch: None,
        capture: transit_model::Capture { rate: RATE as u32, known, ..Default::default() },
    };
    for (stopped, known) in [("nothing", true), ("gone", false), ("reset", false), ("silent", false)] {
        let mut r = Recorder::detached("in");
        let unplaced = Unplaced { files: vec![file(true)], ..Unplaced::default() };
        r.writer = Some((std::thread::spawn(move || ((Vec::new(), None), Some(unplaced))), Vec::new()));
        *r.shared.files.lock().unwrap() = vec![file(true)];
        r.shared.dropped.store(480 * r.channels.max(1), Ordering::Relaxed);
        match stopped {
            "gone" => r.shared.fault.store(crate::record::GONE, Ordering::Relaxed),
            "reset" => r.shared.fault.store(crate::record::RESET, Ordering::Relaxed),
            "silent" => {
                r.shared.start_capture();
                let _ = r.trouble_at(Instant::now());
                assert!(r.trouble_at(Instant::now() + Duration::from_secs(3_600)).is_some());
            }
            _ => {}
        }
        r.finish();
        assert_eq!((r.files()[0].capture.known, r.files()[0].capture.gaps), (known, 480), "{stopped}");
        assert_eq!(r.take_unplaced().unwrap().files, r.files(), "{stopped}: the refused start's record says the same");
    }
}
