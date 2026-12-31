//! Option (b), the maintainer's ruling of 2026-12-15: "Preserve captured audio as an unplaced take
//! when recording-start placement is refused. Never invent a placement or unnecessarily discard
//! recoverable audio." A refused start keeps what it captured in a file per take beside the take
//! ([`transit_model::refused_start_file`]), never in the take itself, and says why.
use super::*;
use crate::record::start::mapping::{Mapping, refusal_text};

/// One armed pass on a mono input: its take files, its writer start and the latch's publisher.
struct Pass {
    shared: Arc<Shared>,
    takes: Vec<TakeWriter>,
    paths: Vec<PathBuf>,
    gate: Option<WriterStart>,
    mapping: Mapping,
    publisher: start::Publisher,
    reader: start::Reader,
    _control: start::Control,
    now: u64,
    key: crate::device_clock::ClockKey,
}

impl Pass {
    /// A pass of one take per name in `tracks` (all on input channel 0), capture armed.
    fn new(tag: &str, tracks: &[u64]) -> Pass {
        let (key, _map, now) = recording_map();
        let paths: Vec<PathBuf> = tracks
            .iter()
            .map(|t| {
                let path = transit_test_support::TestDir::file(&format!("{tag}-{t}"), "wav").to_path_buf();
                let _ = std::fs::remove_file(&path);
                let _ = std::fs::remove_file(transit_model::refused_start_file(&path));
                path
            })
            .collect();
        let takes = tracks.iter().zip(&paths).map(|(t, p)| TakeWriter::create(TrackId(*t), vec![0], p.clone(), 48_000).unwrap()).collect();
        let shared = Arc::new(Shared::new(CaptureRing::new(64)));
        shared.start_capture();
        let (mut control, publisher) = start::pair(transit_mix::EngineEpoch(5));
        let reader = control.prepare().unwrap();
        let (mapping, input_start) = start::mapping::pair(reader.clone(), key);
        let gate = Some(WriterStart::new(reader.clone(), start::History::new(1, 48), input_start));
        Pass { shared, takes, paths, gate, mapping, publisher, reader, _control: control, now, key }
    }

    /// The capture delivers `data` at input frame `first` and the writer writes it.
    fn deliver(&mut self, first: u64, data: &[f32]) {
        if let Some(_lease) = self.shared.begin_capture() {
            self.shared.capture_at(first, data, 1);
        }
        let mut block = Vec::new();
        self.shared.ring.pop_all(&mut block);
        write_block(&self.shared, &mut self.gate, &mut self.takes, &block, 1);
    }

    /// The latch applies the start.
    fn start(&mut self) {
        let point = start::Point {
            host_ns: self.now,
            output_frame: 900,
            position: crate::timeline_map::Position { sample: 500, fraction: 0, denominator: 1 },
        };
        assert!(self.publisher.start(self.reader.ticket(), point));
    }

    fn close(self) -> (Written, Vec<PathBuf>) {
        (close_pass(self.takes, self.gate), self.paths)
    }
}

fn ramp(from: usize, n: usize) -> Vec<f32> {
    (from..from + n).map(|i| i as f32 / 100.0).collect()
}

/// Refused while recording: a refused start does not end the recording. The retained history
/// (count-in audio included), the block in hand and everything the capture delivers until Stop are
/// kept, sample for sample, in one unplaced file per take. The take files, which held nothing, go. The
/// refusal is reported once as a clock trouble, never as a disk trouble.
#[test]
fn a_start_refused_while_recording_keeps_its_captured_audio_as_an_unplaced_file() {
    let mut pass = Pass::new("refused-keeps", &[1, 2]);
    let ticket = pass.reader.ticket();
    assert!(pass.publisher.counting_in(ticket));
    // Count-in audio: captured while the start was not applied yet, held in the history.
    pass.deliver(100, &ramp(0, 8));
    pass.start();
    pass.deliver(108, &ramp(8, 8));
    assert!(pass.shared.armed(), "a pending start keeps recording");
    // The clock worker observed no input audio for the start, no ordinal, the bounded wait over:
    // refused with its reason.
    let empty = start::observed::History::new(pass.key, 48_000);
    assert!(!pass.mapping.service(Some(&empty), Some(pass.now)));
    assert!(pass.mapping.service(Some(&empty), Some(pass.now + start::mapping::WAIT_NS)));
    pass.deliver(116, &ramp(16, 8));
    assert!(pass.shared.armed(), "a refused start does not end the recording");
    // Delivered by the capture after the refusal: kept too.
    write_block(&pass.shared, &mut pass.gate, &mut pass.takes, &ramp(24, 4), 1);
    let mut r = recorder(&pass.shared);
    let reason = start::INPUT_SILENT;
    assert_eq!(r.trouble(), Some(Trouble::Clock(reason.into())), "a clock trouble with the reason's own text");
    assert_eq!(r.trouble(), None, "reported once");
    let (((takes, problem), unplaced), paths) = pass.close();
    assert!(takes.is_empty(), "nothing is placed");
    assert_eq!(problem, None, "no disk problem: the take files were never written");
    let unplaced = unplaced.expect("a refused start says what became of its audio");
    assert_eq!(unplaced.reason, reason);
    assert!(!unplaced.at_stop && unplaced.lost.is_empty(), "{unplaced:?}");
    let kept: Vec<PathBuf> = paths.iter().map(|p| transit_model::refused_start_file(p)).collect();
    assert_eq!(unplaced.kept, vec![(TrackId(1), kept[0].clone()), (TrackId(2), kept[1].clone())]);
    for (path, kept) in paths.iter().zip(&kept) {
        assert!(!path.exists(), "the take's own file held no frame and is removed");
        assert_eq!(decode(kept), vec![ramp(0, 28)], "history (count-in included), the block in hand and the rest, sample for sample");
        std::fs::remove_file(kept).unwrap();
    }
}

/// Refused with nothing captured: no file, no entry, and still told.
#[test]
fn a_start_refused_before_any_audio_keeps_no_file_and_still_says_so() {
    let mut pass = Pass::new("refused-empty", &[1]);
    pass.start();
    pass.mapping.refuse_for_test(3);
    pass.deliver(100, &[]);
    assert!(pass.shared.armed(), "a refused start does not end the recording");
    let (((takes, problem), unplaced), paths) = pass.close();
    assert!(takes.is_empty() && problem.is_none());
    let unplaced = unplaced.expect("told even when nothing was captured");
    assert_eq!(unplaced.reason, crate::record::start::INPUT_SILENT);
    assert!(unplaced.kept.is_empty() && unplaced.lost.is_empty(), "{unplaced:?}");
    assert!(!transit_model::refused_start_file(&paths[0]).exists(), "a zero-frame result creates no file");
    assert!(!paths[0].exists());
}

/// The kept file cannot be written (its name is taken by a folder, as a failing disk refuses a
/// create): said, with the system's words, and nothing is claimed kept. What remains of that take's
/// audio: nothing (the writer's history goes with the writer); the take's own file held nothing.
#[test]
fn a_kept_file_the_disk_refuses_is_reported_and_not_claimed_kept() {
    let mut pass = Pass::new("refused-disk", &[1]);
    let blocked = transit_model::refused_start_file(&pass.paths[0]);
    std::fs::create_dir_all(&blocked).unwrap();
    pass.deliver(100, &ramp(0, 8));
    pass.start();
    pass.mapping.refuse_for_test(0);
    pass.deliver(108, &ramp(8, 8));
    let (((takes, problem), unplaced), paths) = pass.close();
    assert!(takes.is_empty() && problem.is_none());
    let unplaced = unplaced.unwrap();
    assert!(unplaced.kept.is_empty(), "nothing is claimed kept: {unplaced:?}");
    assert_eq!(unplaced.lost.len(), 1);
    assert!(unplaced.lost[0].1.contains(&*blocked.to_string_lossy()), "{unplaced:?}");
    assert!(blocked.is_dir() && !paths[0].exists());
    std::fs::remove_dir(&blocked).unwrap();
}

/// Every refusal reason reaches the pass's result as its own text (the evicted and dropped
/// capacity cases share one), never main's single text and never a disk trouble.
#[test]
fn every_refusal_reason_reaches_the_result_and_the_trouble_with_its_own_text() {
    let mut texts = Vec::new();
    for index in 0..8u8 {
        let mut pass = Pass::new(&format!("refused-reason-{index}"), &[1]);
        pass.deliver(100, &ramp(0, 4));
        pass.start();
        pass.mapping.refuse_for_test(index);
        pass.deliver(104, &ramp(4, 4));
        let expected = refusal_text(start::mapping::REFUSED + index).unwrap();
        assert_eq!(recorder(&pass.shared).trouble(), Some(Trouble::Clock(expected.into())), "reason {index}");
        let (((_, problem), unplaced), paths) = pass.close();
        assert_eq!(problem, None);
        let unplaced = unplaced.unwrap();
        assert_eq!(unplaced.reason, expected, "reason {index}");
        let kept = transit_model::refused_start_file(&paths[0]);
        assert_eq!(decode(&kept), vec![ramp(0, 8)], "reason {index}");
        std::fs::remove_file(kept).unwrap();
        texts.push(expected);
    }
    texts.dedup();
    assert_eq!(texts.len(), 7, "seven texts: the capacity evicted and dropped cases share one");
}

/// Stop collects the refusal once: `finish` keeps it for the host, and a refusal the host had not
/// polled is not reported as a trouble after the pass.
#[test]
fn finish_hands_the_refusal_to_the_host_once() {
    let mut r = Recorder::detached("Mic In");
    let pass = Pass::new("refused-finish", &[1]);
    *pass.shared.refused.lock().unwrap() = Some("stale".into());
    r.shared = Arc::clone(&pass.shared);
    r.unplaced = Some(Unplaced { reason: "kept".into(), ..Unplaced::default() });
    let _ = r.finish();
    assert_eq!(r.trouble(), None, "the pass's report says it, never a trouble after it");
    assert_eq!(r.take_unplaced(), None, "finish replaces it with the writer's result: none here");
    let _ = pass.close();
}

/// The review of the recording-start merge, finding 3: a kept file that received the history and
/// then failed a later write (the writer's own failure, through a file double) is ONE file: listed
/// once as kept, never also as audio that could not be kept.
#[test]
fn a_kept_file_whose_last_part_could_not_be_written_is_listed_once_as_kept() {
    let take = transit_test_support::TestDir::file("refused-partial", "wav");
    let unplaced = crate::record::partially_kept_for_test(&take, TrackId(1), start::INPUT_SILENT, 32);
    let kept = transit_model::refused_start_file(&take);
    assert_eq!(unplaced.kept, vec![(TrackId(1), kept.clone())], "kept, once: {unplaced:?}");
    assert!(unplaced.lost.is_empty(), "not also said as audio that could not be kept: {unplaced:?}");
    assert_eq!(unplaced.incomplete, vec![kept.clone()], "known to be incomplete: {unplaced:?}");
    assert_eq!(decode(&kept), vec![vec![0.25; 32]], "what reached the disk before it failed");
    std::fs::remove_file(kept).unwrap();
}
