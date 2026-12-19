//! ADR 0069 section 1.5: a pass punched out while playback continues ends at the record-off's
//! applied frame (its plan's `end`), and the audio cut and the MIDI cut both use that one end. Its
//! take file holds more than that (the writer ran on until the take was collected), so the clip
//! ends at the pass's end, the rest hidden in the file; a wrap the file ran past is no lap.

use super::*;
use serde_json::json;

fn armed(e: &mut Engine, name: &str) -> TrackId {
    let id = e.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("track.input", &json!({"tracks": [id], "input": "In 1"})).unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
    TrackId(id)
}

fn write_take(path: &Path, frames: usize) {
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn plan(start: Samples, end: Samples, cycle: Option<Range>) -> Recording {
    Recording { rate: 48_000, end: Some(end), cycle, count_in: Some(0), ..Recording::new(start) }
}

/// Every clip of `t` on every playlist: (offset in its file, start, length).
fn clips(e: &Engine, t: TrackId) -> Vec<(Samples, Samples, Samples)> {
    let track = e.session().track(t).unwrap();
    track.playlists.iter().flat_map(|p| p.clips.iter().map(|c| (c.source_offset(), c.start, c.length))).collect()
}

#[test]
fn a_punched_out_take_is_placed_through_the_passes_end_and_keeps_the_rest_in_its_file() {
    let dir = transit_test_support::TestDir::new("punch-out-take");
    let path = dir.join("Audio Files/Vox_01.wav");
    // The pass ended 3,000 samples after its latch; the writer ran on to 4,800.
    write_take(&path, 4_800);
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox");
    let ids = place_recording_take(&mut e, &plan(1_000, 3_000, None), vec![(vox, path)], true);
    assert_eq!(ids.len(), 1);
    assert_eq!(clips(&e, vox), vec![(0, 1_000, 3_000)], "the clip ends at the pass's end");
    // The rest is in the file, hidden past the clip's right edge, revealable by a trim.
    let track = e.session().track(vox).unwrap();
    let source = track.clips()[0].source().unwrap();
    assert_eq!(e.session().pool.get(source).map(|a| a.frames()), Some(4_800));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_wrap_the_take_file_ran_past_after_the_passes_end_makes_no_lap() {
    let dir = transit_test_support::TestDir::new("punch-out-cycle");
    let path = dir.join("Audio Files/Gtr_01.wav");
    // A cycle pass over [1,000, 3,000) latched at 1,000, punched out at 3,000 since the latch (one
    // lap and half of the next); the file ran on to 4,800, into a third lap.
    write_take(&path, 4_800);
    let mut e = Engine::default();
    let gtr = armed(&mut e, "Gtr");
    place_recording_take(&mut e, &plan(1_000, 3_000, Some(Range::new(1_000, 3_000))), vec![(gtr, path)], true);
    let mut placed = clips(&e, gtr);
    placed.sort();
    // Two laps, laid out as every cycle pass is (#25): the track plays the second lap over its
    // range and the rest of the first after it; the first lap's start is the other take. A third
    // lap (file offset 4,000) would mean the wrap past the end counted.
    assert_eq!(placed, vec![(0, 1_000, 1_000), (1_000, 2_000, 1_000), (2_000, 1_000, 1_000)]);
    assert!(placed.iter().all(|&(offset, ..)| offset < 3_000), "nothing of the file past the pass's end is placed");
    let _ = std::fs::remove_dir_all(&dir);
}
