//! ADR 0073 amendment 2026-12-13, test 8.1, group 2 (the builders' row (i)): a valid MIDI journal
//! beside a shortened audio lead, recovered after a crash, keeps the pass's take NUMBERS, not only
//! its positions: the N7 judgment's counterexample (loop [48,000, 96,000), press at 95,000, latch
//! at 48,100, the audio history reaching back only 100 frames, a note played 100 frames after the
//! press). The take file is the real writer's (its write log replayed whole).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::crash_enum_audio_tests::{CHANNELS, OUTPUT_FRAME, PASS, RATE, TRANSPORT, prefix, sample, writes};
use serde_json::json;
use transit_audio_io::take_origin::flags;
use transit_engine::Engine;
use transit_engine::autosave::{Autosaver, leftovers, recover};
use transit_engine::io::{Recording, Take};
use transit_engine::midi_journal::{Header, Latch, Record, Writer};
use transit_engine::midi_take::Msg;
use transit_engine::take_placement::{LatchId, LeadPiece, PassPress, ResolvedPlacement};
use transit_model::{ClipContent, PassId, TrackId};
use transit_playback::record::press::PressDecision;
use transit_playback::record::write_log::Step;
use transit_time::Range;

const LATCH: i64 = 48_100;
const SHORT: u64 = 100;
const SHORTENED: &str = "The beginning of this recording was unavailable. Everything from the earliest available audio was kept.";

/// Each clip of `track` as (file offset, start, length, take number, MIDI note starts).
fn clips(e: &Engine, track: TrackId) -> Vec<(i64, i64, i64, Option<u32>, Vec<i64>)> {
    let t = e.session().track(track).unwrap();
    let mut v: Vec<_> = t
        .playlists
        .iter()
        .flat_map(|p| p.clips.iter())
        .map(|c| {
            let notes = match &c.content {
                // 120 bpm at 48 kHz: 25 samples a tick.
                ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| c.start + n.start * 25).collect(),
                ClipContent::Audio { .. } => Vec::new(),
            };
            (c.source_offset(), c.start, c.length, c.take, notes)
        })
        .collect();
    v.sort_by_key(|c| (c.3, c.1));
    // A take's clips that continue one another (the file and the timeline both contiguous) are one
    // placed span: a later lap layered over an earlier take splits the earlier take's clip there.
    let mut merged: Vec<(i64, i64, i64, Option<u32>, Vec<i64>)> = Vec::new();
    for c in v {
        match merged.last_mut() {
            Some(m) if m.3 == c.3 && m.1 + m.2 == c.1 && m.0 + m.2 == c.0 => {
                m.2 += c.2;
                m.4.extend(c.4);
            }
            _ => merged.push(c),
        }
    }
    merged
}

#[test]
fn a_valid_journal_beside_a_shortened_audio_lead_recovers_the_passs_take_numbers() {
    let dir = transit_test_support::TestDir::new("crash-enum-laps");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("Autosave");
    let mut e = Engine::default();
    let gtr = TrackId(e.execute("track.new", &json!({"name": "Gtr", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let keys = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let folder = root.join(transit_engine::io::sanitize_name(&e.session().name)).join("Audio Files");
    std::fs::create_dir_all(&folder).unwrap();
    // The writer kept 100 frames before the latch (its history reached no further), then the lap
    // from the latch to the loop end (47,900 frames) and 7,000 frames of the next lap (a last lap of
    // an eighth of the loop or more is a take).
    let decision = PressDecision {
        flags: flags::FINALIZED | flags::SHORTENED,
        lead_frames: SHORT,
        latch: LATCH,
        transport: TRANSPORT,
        latch_output_frame: OUTPUT_FRAME,
    };
    let steps = [Step::Publish, Step::Audio(SHORT), Step::Header, Step::Audio(47_900), Step::Audio(7_000), Step::Header];
    let calls = writes(gtr, &decision, &steps);
    let path = folder.join("Gtr_01.wav");
    std::fs::write(&path, prefix(&calls, calls.len(), None)).unwrap();
    // The pass's common press mapping: 1,000 frames from the press at 95,000 to the loop end, then
    // 100 from the loop start to the latch.
    let common = PassPress::new(vec![LeadPiece { at: 95_000, len: 1_000 }, LeadPiece { at: 48_000, len: 100 }]);
    let mut take = Take::new(gtr, path.clone(), CHANNELS);
    take.placement = Some(ResolvedPlacement::ZERO);
    take.press_lead = vec![LeadPiece { at: 48_000, len: 100 }];
    take.press_frames = Some(SHORT);
    let journal = folder.join(format!("Keys.{}", transit_engine::midi_journal::EXTENSION));
    let latch_id = LatchId { transport: TRANSPORT, output_frame: OUTPUT_FRAME };
    let plan = Recording {
        takes: vec![take],
        rate: RATE,
        count_in: Some(0),
        cycle: Some(Range::new(48_000, 96_000)),
        press: Some(common),
        midi_journal: Some(journal.clone()),
        midi_expected: true,
        pass_id: Some(PassId::from_bits(PASS)),
        press_format: true,
        latch_id: Some(latch_id),
        ..Recording::new(LATCH)
    };
    // A note played 100 frames after the press (1,000 before the latch), released 50 later.
    let latch = Latch { output_frame: OUTPUT_FRAME, position: LATCH, device_rate: RATE, session_rate: RATE };
    let rec = |frame, msg| Record { frame, track: keys, channel: 0, approximate: false, msg, lead: 0, tempo_shift: 0, unmapped: false, press: true };
    let records =
        [rec(OUTPUT_FRAME - 1_000, Msg::NoteOn { pitch: 60, velocity: 90 }), rec(OUTPUT_FRAME - 950, Msg::NoteOff { pitch: 60, velocity: 0 })];
    let mut w = Writer::new(journal);
    w.append(&Header::new(latch, &plan, plan.cycle, vec![keys]).with_latch(latch_id), &records, records.len()).unwrap();
    w.flush().unwrap();
    drop(w);
    let a = Autosaver::new(root.clone());
    a.write(e.session_arc(), None, Some(plan));
    drop(a);
    let mut left = leftovers(&root);
    let mut r = Engine::default();
    let result = recover(&mut r, &left.remove(0)).unwrap();
    assert!(result.refused.is_none() && result.missing.is_empty(), "{result:?}");
    // The MIDI's lap-before piece is the pass's first take (1), the note where it was played; the
    // audio's laps are the pass's laps 1 and 2 (takes 2 and 3), from its earliest retained frame.
    assert_eq!(clips(&r, keys).iter().map(|c| (c.1, c.3, c.4.clone())).collect::<Vec<_>>(), vec![(95_000, Some(1), vec![95_100])], "the MIDI take");
    assert_eq!(
        clips(&r, gtr).iter().map(|c| (c.0, c.1, c.2, c.3)).collect::<Vec<_>>(),
        vec![(0, 48_000, 48_000, Some(2)), (48_000, 48_000, 7_000, Some(3))],
        "the audio takes: numbered by the pass's laps"
    );
    let said = r.messages_since(0).to_vec();
    assert_eq!(said.iter().filter(|m| m.as_str() == SHORTENED).count(), 1, "the shortened beginning said once: {said:?}");
    assert!(!said.iter().any(|m| m.contains("estimated") || m.contains("not kept")), "{said:?}");
    let bytes = std::fs::read(&path).unwrap();
    let (_, d) = transit_audio_io::decode(&bytes, Some("wav")).unwrap();
    assert!((0..55_000u64).all(|f| (0..CHANNELS).all(|c| d.channels[c][f as usize] == sample(f, c))), "the audio is the writer's");
    let _ = std::fs::remove_dir_all(&dir);
}
