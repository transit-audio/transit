//! ADR 0073 amendment 2026-12-13, part 2 and tests 8.1 and 8.8: the take writer's file contract.
//! An ordinary take keeps today's bytes exactly; a punch take under the press protocol carries the
//! `tlpl` chunk, reserved pending at creation and finalized before its first audio byte, and its
//! audio is the same bytes either way.
use super::*;

const RATE: u32 = 48_000;

/// A frame's sample on device channel `c`: distinct, signs mixed, exact in `f32`.
fn sample(frame: u64, c: usize) -> f32 {
    let v = (frame * 8 + c as u64) as f32 / 65_536.0;
    if (frame + c as u64).is_multiple_of(3) { -v } else { v }
}

/// `frames` interleaved device frames `width` channels wide, from device frame `from`.
fn block(from: u64, frames: u64, width: usize) -> Vec<f32> {
    (from..from + frames).flat_map(|f| (0..width).map(move |c| sample(f, c))).collect()
}

/// An ordinary take (no press) is byte for byte what the writer wrote before the chunk existed: the
/// plain float header for its frame count, then its channels' samples, at every header rewrite.
/// The expected bytes are built the previous writer's way (its header function and the samples in
/// order), not read from a stored file.
#[test]
fn an_ordinary_take_is_byte_identical_to_the_previous_writer() {
    for channels in [1usize, 2, 8] {
        for frames in [1u64, 147, 1_000, 1_919, 4_410] {
            let width = channels + 1;
            let inputs: Vec<usize> = (1..=channels).rev().collect();
            let path = transit_test_support::TestDir::file(&format!("plain-{channels}-{frames}"), "wav");
            let _ = std::fs::remove_file(&path);
            let mut take = TakeWriter::create(TrackId(3), inputs.clone(), path.to_path_buf(), RATE).unwrap();
            let mut at = 0;
            for (k, step) in [7u64, 1, 333, 64].into_iter().cycle().enumerate() {
                if at == frames {
                    break;
                }
                let n = step.min(frames - at);
                take.write(&block(at, n, width), width);
                at += n;
                if k % 3 == 2 {
                    take.write_header();
                }
            }
            take.write_header();
            assert!(take.error.is_none(), "{:?}", take.error);
            drop(take);
            let mut expected = transit_audio_io::wav_float_header(channels, RATE, frames).unwrap();
            for f in 0..frames {
                for &i in &inputs {
                    expected.extend_from_slice(&sample(f, i).to_le_bytes());
                }
            }
            assert!(std::fs::read(&path).unwrap() == expected, "{channels} channels, {frames} frames: the file differs from the previous writer's");
        }
    }
}

use std::io::{Seek, Write};
use transit_audio_io::take_origin::{self, CHUNK_LEN, Origin, PAYLOAD_LEN, TakeOrigin, flags};

/// Every write a take file received, in order: its offset and its bytes.
type Writes = Arc<Mutex<Vec<(u64, Vec<u8>)>>>;

/// The write-boundary seam's test double: a real file that records every write call's offset and
/// bytes, and refuses (as a full or failing disk would) any later write touching `refuse`.
struct Recorded {
    file: File,
    at: u64,
    writes: Writes,
    refuse: Option<std::ops::Range<u64>>,
}

impl Write for Recorded {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let end = self.at + buf.len() as u64;
        // The creation header is never refused: the double fails what comes after it.
        let created = !self.writes.lock().unwrap().is_empty();
        if created && self.refuse.as_ref().is_some_and(|r| self.at < r.end && r.start < end) {
            return Err(std::io::Error::other("the disk refused the write (test)"));
        }
        let n = self.file.write(buf)?;
        self.writes.lock().unwrap().push((self.at, buf[..n].to_vec()));
        self.at += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Seek for Recorded {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.at = self.file.seek(pos)?;
        Ok(self.at)
    }
}

fn origin() -> press::PassOrigin {
    press::PassOrigin { pass: transit_model::PassId::from_bits(0x0123_4567_89ab_cdef_0011_2233_4455_6677), session_rate: 44_100 }
}

/// A take on track 5 over the recording double; a punch take (member `member`) when given one.
fn recorded(
    name: &str,
    inputs: Vec<usize>,
    member: Option<u32>,
    refuse: Option<std::ops::Range<u64>>,
) -> (transit_test_support::TestDir, Writes, TakeWriter) {
    let path = transit_test_support::TestDir::file(name, "wav");
    let _ = std::fs::remove_file(&path);
    let writes = Writes::default();
    let file = Recorded { file: File::create_new(&path).unwrap(), at: 0, writes: Arc::clone(&writes), refuse };
    let take = TakeWriter::create_in(TrackId(5), inputs, path.to_path_buf(), RATE, Box::new(file), member.map(|m| (m, origin()))).unwrap();
    (path, writes, take)
}

/// Where a punch take's descriptor payload lies: just before `data`'s chunk header.
fn payload_at(data_start: u64) -> u64 {
    data_start - 8 - PAYLOAD_LEN as u64
}

fn scan(bytes: &[u8]) -> take_origin::Scan {
    take_origin::scan(bytes, bytes.len() as u64).unwrap()
}

/// Part 2.6 in the captured write boundaries: the header written whole at creation with the
/// descriptor pending; then exactly one write at the descriptor's place, the finalized payload
/// `last`, alone, before any write reaching the audio; no later write touches the descriptor.
fn assert_publication_order(writes: &Writes, data_start: u64, last: &[u8; PAYLOAD_LEN]) {
    let writes = writes.lock().unwrap();
    let at = payload_at(data_start);
    let span = at..at + PAYLOAD_LEN as u64;
    let (first_at, first) = &writes[0];
    assert_eq!((*first_at, first.len() as u64), (0, data_start), "the header is written whole at creation");
    assert_eq!(first[at as usize..][..PAYLOAD_LEN], take_origin::pending(), "the descriptor is reserved pending");
    let touching: Vec<usize> =
        writes.iter().enumerate().skip(1).filter(|(_, (o, b))| *o < span.end && span.start < o + b.len() as u64).map(|(i, _)| i).collect();
    assert_eq!(touching.len(), 1, "after creation the descriptor is written exactly once: writes {touching:?}");
    assert_eq!(writes[touching[0]], (at, last.to_vec()), "the finalized descriptor, alone at its place");
    let audio = writes.iter().position(|(o, b)| o + b.len() as u64 > data_start).expect("audio was written");
    assert!(touching[0] < audio, "the descriptor (write {}) precedes the first audio byte (write {audio})", touching[0]);
}

/// A punch through the real writer gate (frame-index input, mono): `answer` is Main's answer to
/// the held lead after four blocks. Checks the publication order, the descriptor `expect` gives
/// from the reader, the audio from `from`, and that a take without the chunk in the same pass holds
/// the same audio bytes.
fn punch(
    name: &str,
    reader: &start::Reader,
    input_start: start::mapping::InputStart,
    recorder: &Recorder,
    answer: fn(&Recorder) -> bool,
    expect: TakeOrigin,
    from: u64,
) {
    use super::press_writer::{BLOCK, frames, gate};
    let arm = 40 * BLOCK;
    let (path, writes, take) = recorded(name, vec![0], Some(2), None);
    let (plain_path, _, plain) = recorded(&format!("{name}-plain"), vec![0], None, None);
    let mut takes = vec![take, plain];
    let mut gate = gate(reader, input_start);
    let fifo = frames(arm..arm + 12 * BLOCK);
    for (k, chunk) in fifo.chunks(BLOCK as usize).enumerate() {
        gate.write(&recorder.shared, &mut takes, chunk, 1).unwrap();
        if k == 4 {
            assert!(answer(recorder), "the lead was held for Main's answer");
        }
        if k % 3 == 0 {
            takes.iter_mut().for_each(TakeWriter::write_header);
        }
    }
    takes.iter_mut().for_each(TakeWriter::write_header);
    assert!(takes.iter().all(|t| t.error.is_none()), "{:?}", takes.iter().map(|t| &t.error).collect::<Vec<_>>());
    drop(takes);
    let (bytes, plain) = (std::fs::read(&path).unwrap(), std::fs::read(&plain_path).unwrap());
    let (s, p) = (scan(&bytes), scan(&plain));
    assert_eq!(s.origin, Origin::Verified(expect));
    assert_eq!(p.origin, Origin::Absent);
    assert_publication_order(&writes, s.data_start, &expect.encode());
    assert_eq!(s.data_start, p.data_start + CHUNK_LEN as u64);
    assert!(bytes[s.data_start as usize..] == plain[p.data_start as usize..], "the same audio bytes with and without the chunk");
    assert_eq!(decode(&path)[0], frames(from..arm + 12 * BLOCK));
}

fn descriptor(reader: &start::Reader, flags: u16, lead_frames: u64) -> TakeOrigin {
    TakeOrigin {
        flags,
        pass: origin().pass.bits().to_le_bytes(),
        member: 2,
        session_rate: 44_100,
        latch: 0,
        lead_frames,
        transport: reader.ticket().sequence(),
        latch_output_frame: 9_000,
        track: 5,
        file_rate: RATE,
    }
}

/// Part 2.6: a punch take's descriptor, reserved pending at creation, is finalized with the
/// retained lead once, before the first audio byte, and never touched by a header rewrite.
#[test]
fn a_punch_takes_descriptor_is_written_once_before_its_first_audio_byte() {
    let (_fake, recorder) = super::press_writer::pumped(40, 12);
    let (arm, latch) = (40 * 256, 40 * 256 + 300);
    let press = arm - 500;
    let (reader, input_start) = super::press_writer::clocked_start(latch, press);
    let expect = descriptor(&reader, flags::FINALIZED, latch - press);
    punch("origin-confirmed", &reader, input_start, &recorder, Recorder::confirm_press_lead, expect, press);
}

/// A lead dropped while held (Main refused it) leaves a descriptor saying the press was lost, with
/// a zero lead, written before the take's first audio byte (its latch).
#[test]
fn a_dropped_lead_finalizes_a_press_lost_descriptor_before_the_audio() {
    let (_fake, recorder) = super::press_writer::pumped(40, 12);
    let (arm, latch) = (40 * 256, 40 * 256 + 300);
    let (reader, input_start) = super::press_writer::clocked_start(latch, arm - 500);
    let expect = descriptor(&reader, flags::FINALIZED | flags::PRESS_LOST, 0);
    punch("origin-refused", &reader, input_start, &recorder, Recorder::refuse_press_lead, expect, latch);
}

/// A degraded input clock (the press placed by its committed fallback frame) is said in the
/// descriptor; the lead is kept.
#[test]
fn a_degraded_clock_is_said_in_the_descriptor() {
    let (_fake, recorder) = super::press_writer::pumped(40, 12);
    let (arm, latch) = (40 * 256, 40 * 256 + 300);
    let press = arm - 500;
    let generation = recorder.input_history().generation();
    let (reader, input_start) = super::press_writer::degraded_start(latch, Some(start::PressFallback { generation, frame: press }));
    let expect = descriptor(&reader, flags::FINALIZED | flags::DEGRADED_CLOCK, latch - press);
    punch("origin-degraded", &reader, input_start, &recorder, Recorder::confirm_press_lead, expect, press);
}

fn decision(lead_frames: u64) -> press::PressDecision {
    let flags = flags::FINALIZED | if lead_frames == 0 { flags::ZERO_LEAD } else { 0 };
    press::PressDecision { flags, lead_frames, latch: 96_000, transport: 7, latch_output_frame: 9_000 }
}

/// Test 8.8 (the maintainer: "Audio samples must remain unchanged"): the same input recorded with
/// the chunk and without it gives `data` payloads byte-identical and decoded samples bit-identical,
/// at every tested length and channel count, and after RF64 promotion (forced by the frame count
/// the header is written for), which moves no audio and keeps the descriptor.
#[test]
fn a_punch_takes_audio_is_the_same_bytes_with_and_without_the_chunk_riff_and_rf64() {
    for channels in [1usize, 2, 8] {
        for frames in [1u64, 147, 1_000, 1_919, 4_410] {
            let width = channels + 1;
            let inputs: Vec<usize> = (1..=channels).rev().collect();
            let (punch_path, _, mut punch) = recorded(&format!("same-{channels}-{frames}"), inputs.clone(), Some(0), None);
            let (plain_path, _, mut plain) = recorded(&format!("same-plain-{channels}-{frames}"), inputs, None, None);
            assert!(punch.publish(&decision(frames / 2)));
            let mut at = 0;
            for (k, step) in [7u64, 1, 333, 64].into_iter().cycle().enumerate() {
                if at == frames {
                    break;
                }
                let n = step.min(frames - at);
                for take in [&mut punch, &mut plain] {
                    take.write(&block(at, n, width), width);
                    if k % 3 == 2 {
                        take.write_header();
                    }
                }
                at += n;
            }
            punch.write_header();
            plain.write_header();
            let read = |p: &std::path::Path| std::fs::read(p).unwrap();
            let (a, b) = (read(&punch_path), read(&plain_path));
            let (sa, sb) = (scan(&a).data_start as usize, scan(&b).data_start as usize);
            assert_eq!(sa, sb + CHUNK_LEN, "{channels} channels, {frames} frames");
            assert!(a[sa..] == b[sb..], "{channels} channels, {frames} frames: data differs");
            let bits = |p: &std::path::Path| decode(p).into_iter().map(|c| c.into_iter().map(f32::to_bits).collect::<Vec<_>>()).collect::<Vec<_>>();
            assert_eq!(bits(&punch_path), bits(&plain_path));
            let at = payload_at(sa as u64) as usize;
            let descriptor = a[at..at + PAYLOAD_LEN].to_vec();
            for take in [&mut punch, &mut plain] {
                take.frames += 1 << 31;
                take.write_header();
                assert!(take.error.is_none(), "{:?}", take.error);
            }
            let (a2, b2) = (read(&punch_path), read(&plain_path));
            assert_eq!((&a2[0..4], &b2[0..4]), (b"RF64".as_slice(), b"RF64".as_slice()), "promoted");
            assert!(a2[sa..] == a[sa..] && b2[sb..] == b[sb..], "{channels} channels, {frames} frames: promotion moved audio");
            assert_eq!(a2[at..at + PAYLOAD_LEN], descriptor[..], "promotion keeps the descriptor");
            assert_eq!(scan(&a2).data_start as usize, sa);
        }
    }
}

/// The writer's finalized decision is published once, after its descriptors are written, for the
/// host to read (audio only: the MIDI journal never waits for it, the N7 judgment's ruling 2); none
/// while the lead is held, none after the next arm's reset.
#[test]
fn the_writers_finalized_decision_is_published_once_decided() {
    use super::press_writer::{BLOCK, clocked_start, frames, gate, pumped};
    let (_fake, recorder) = pumped(40, 12);
    let (arm, latch) = (40 * BLOCK, 40 * BLOCK + 300);
    let press = arm - 500;
    let (reader, input_start) = clocked_start(latch, press);
    let (_path, _writes, take) = recorded("decision", vec![0], Some(0), None);
    let mut takes = vec![take];
    let mut gate = gate(&reader, input_start);
    let fifo = frames(arm..arm + 12 * BLOCK);
    let held = BLOCK as usize * 4;
    gate.write(&recorder.shared, &mut takes, &fifo[..held], 1).unwrap();
    assert_eq!(recorder.press_decision(), None, "held: not decided yet");
    assert!(recorder.confirm_press_lead());
    gate.write(&recorder.shared, &mut takes, &fifo[held..], 1).unwrap();
    let decided = press::PressDecision {
        flags: flags::FINALIZED,
        lead_frames: latch - press,
        latch: 0,
        transport: reader.ticket().sequence(),
        latch_output_frame: 9_000,
    };
    assert_eq!(recorder.press_decision(), Some(decided));
    recorder.shared.lead.reset();
    assert_eq!(recorder.press_decision(), None, "a new arm starts undecided");
}

/// Part 2.6: a failed descriptor write is reported (the take's error names its file), the take is
/// marked approximate, nothing is appended after it, and the partial file is kept, never deleted,
/// its descriptor left pending (never read as a zero lead), for discovery to offer.
#[test]
fn a_failed_descriptor_write_is_reported_the_take_marked_and_its_file_kept() {
    use super::press_writer::{BLOCK, approximate, clocked_start, gate, pumped};
    let (_fake, recorder) = pumped(40, 12);
    let (arm, latch) = (40 * BLOCK, 40 * BLOCK + 300);
    let (reader, input_start) = clocked_start(latch, arm - 500);
    let header = take_origin::wav_float_header(1, RATE, 0, &take_origin::pending()).unwrap();
    let at = payload_at(header.len() as u64);
    let (path, _writes, take) = recorded("origin-failed", vec![0], Some(0), Some(at..at + PAYLOAD_LEN as u64));
    recorder.shared.lead.end_orderly();
    let (done, error) = write_takes_started(&recorder.shared, vec![take], 1, Some(gate(&reader, input_start)));
    let error = error.expect("the failed descriptor write is reported");
    assert!(error.contains("origin could not be written") && error.contains("origin-failed"), "{error}");
    assert!(approximate(&reader), "the take is marked");
    assert!(done.is_empty(), "nothing placeable: no audio was appended");
    let bytes = std::fs::read(&path).expect("the partial file is kept");
    let s = scan(&bytes);
    assert_eq!(s.origin, Origin::Pending);
    assert_eq!(s.data_start, bytes.len() as u64, "no audio after a failed descriptor");
}
