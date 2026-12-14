//! ADR 0073 amendment 2026-12-13, 4.1 to 4.4 through placement: a take file carrying its origin
//! (`tlpl`) is placed from what it holds and the latch it verifies, reconciled with its plan before
//! anything is cut; a file of another pass is kept unplaced and said with its path.
use super::*;
use crate::take_placement::{LatchId, LeadPiece, ResolvedPlacement};
use serde_json::json;
use transit_audio_io::take_origin::{TakeOrigin, flags};

const PASS: u128 = 0xFEED_0000_0000_0000_0000_0000_0000_0073;

fn armed(e: &mut Engine) -> TrackId {
    let id = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
    TrackId(id)
}

fn origin(track: TrackId) -> TakeOrigin {
    TakeOrigin {
        flags: flags::FINALIZED,
        pass: PASS.to_le_bytes(),
        member: 0,
        session_rate: 48_000,
        latch: 48_000,
        lead_frames: 1_000,
        transport: 7,
        latch_output_frame: 123_456,
        track: track.0,
        file_rate: 48_000,
    }
}

/// A take file of `frames` mono frames carrying `o` (the recorder's header with the chunk).
fn write_take(path: &Path, frames: usize, o: &TakeOrigin) {
    let mut bytes = transit_audio_io::take_origin::wav_float_header(1, 48_000, frames as u64, &o.encode()).unwrap();
    bytes.extend((0..frames).flat_map(|i| (0.25 + i as f32 * 1e-6).to_le_bytes()));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn plan(track: TrackId, path: &Path, start: Samples, press: Vec<LeadPiece>) -> Recording {
    let take = Take {
        placement: Some(ResolvedPlacement::ZERO),
        press_frames: (!press.is_empty()).then_some(1_000),
        press_lead: press,
        ..Take::new(track, path.to_path_buf(), 1)
    };
    Recording {
        takes: vec![take],
        rate: 48_000,
        pass_id: Some(transit_model::PassId::from_bits(PASS)),
        press_format: true,
        midi_expected: false,
        latch_id: Some(LatchId { transport: 7, output_frame: 123_456 }),
        ..Recording::new(start)
    }
}

fn clips(e: &Engine, track: TrackId) -> Vec<(Samples, Samples, Samples)> {
    e.session().track(track).unwrap().clips().iter().map(|c| (c.source_offset(), c.start, c.length)).collect()
}

/// 4.4's partial lead: latch 48,000, a 1,000-frame lead, 400 frames survived: the clip starts at
/// 47,000, file offset 0, length 400, never at 47,600.
#[test]
fn a_partial_lead_is_placed_at_its_intended_origin() {
    let dir = transit_test_support::TestDir::new("origin-partial");
    let path = dir.join("Audio Files/Vox_01.wav");
    let mut e = Engine::default();
    let vox = armed(&mut e);
    write_take(&path, 400, &origin(vox));
    let p = plan(vox, &path, 48_000, vec![LeadPiece { at: 47_000, len: 1_000 }]);
    let placed = place_pass(&mut e, &p, vec![(vox, path.clone())], true, None);
    assert!(placed.refused.is_none());
    assert_eq!(clips(&e, vox), [(0, 47_000, 400)]);
}

/// Finding C: the plan's start is the requested position (47,990) and holds no pieces; the file's
/// verified latch places its lead linearly, marked.
#[test]
fn the_files_latch_places_a_lead_the_plan_cannot() {
    let dir = transit_test_support::TestDir::new("origin-latch");
    let path = dir.join("Audio Files/Vox_01.wav");
    let mut e = Engine::default();
    let vox = armed(&mut e);
    write_take(&path, 3_000, &origin(vox));
    let p = plan(vox, &path, 47_990, Vec::new());
    let mark = e.message_pushes();
    let placed = place_pass(&mut e, &p, vec![(vox, path.clone())], true, None);
    assert!(placed.refused.is_none());
    assert_eq!(clips(&e, vox), [(0, 47_000, 3_000)], "from the file's latch, its whole lead visible");
    assert!(e.messages_since(mark).iter().any(|m| m == crate::take_origin::ESTIMATED), "{:?}", e.messages_since(mark));
}

/// A file whose origin names another pass, at the same lengths: kept unplaced, never retried on
/// open, tagged with this pass and said with its path; nothing placed from it.
#[test]
fn a_file_of_another_pass_is_kept_unplaced_and_said() {
    let dir = transit_test_support::TestDir::new("origin-other-pass");
    let path = dir.join("Audio Files/Vox_01.wav");
    let mut e = Engine::default();
    let vox = armed(&mut e);
    write_take(&path, 3_000, &TakeOrigin { pass: (PASS + 1).to_le_bytes(), ..origin(vox) });
    let p = plan(vox, &path, 48_000, vec![LeadPiece { at: 47_000, len: 1_000 }]);
    let mark = e.message_pushes();
    let _ = place_pass(&mut e, &p, vec![(vox, path.clone())], true, None);
    assert!(clips(&e, vox).is_empty(), "nothing placed");
    let listed: Vec<_> = e
        .session()
        .unplaced_takes
        .iter()
        .filter(|u| matches!(u, transit_model::UnplacedTake::File { path: p, .. } if *p == path.display().to_string()))
        .collect();
    assert_eq!(listed.len(), 1, "kept once");
    assert!(!listed[0].retry_on_open(), "never retried on open");
    assert_eq!(listed[0].pass(), p.pass_id);
    assert_eq!(listed[0].member(), Some((0, Some(vox))));
    let said = crate::take_origin::unplaced_text(&path);
    assert!(e.messages_since(mark).contains(&said), "{:?}", e.messages_since(mark));
}
