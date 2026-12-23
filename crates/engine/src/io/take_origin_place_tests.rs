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

/// The recording-notice rulings of 2026-12-15 through placement: two tracks of one pass placed by an
/// estimate are two events (each its own track, both the pass), while the engine's log says the
/// estimate once, as before; a second pass on Vox is a third event in another occurrence, so
/// grouping by class shows three events with Vox counted twice, never merged.
#[test]
fn each_tracks_outcome_is_its_own_notice_event_and_the_log_says_it_once() {
    use crate::notice::{Occurrence, Subject, grouped, summary};
    use crate::recording_notice::ESTIMATED as CLASS;
    let dir = transit_test_support::TestDir::new("origin-notices");
    let mut e = Engine::default();
    let vox = armed(&mut e);
    let bass = TrackId(e.execute("track.new", &json!({"name": "Bass", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    e.execute("mix.record_arm", &json!({"tracks": [bass.0], "value": true})).unwrap();
    let (pv, pb) = (dir.join("Audio Files/Vox_01.wav"), dir.join("Audio Files/Bass_01.wav"));
    write_take(&pv, 3_000, &origin(vox));
    write_take(&pb, 3_000, &TakeOrigin { member: 1, ..origin(bass) });
    let mut p = plan(vox, &pv, 47_990, Vec::new());
    p.takes.push(Take { placement: Some(ResolvedPlacement::ZERO), ..Take::new(bass, pb.clone(), 1) });
    let (said, from) = (e.message_pushes(), e.notices().mark());
    let placed = place_pass(&mut e, &p, vec![(vox, pv.clone()), (bass, pb.clone())], true, None);
    assert!(placed.refused.is_none());
    assert_eq!(e.messages_since(said).iter().filter(|m| *m == crate::take_origin::ESTIMATED).count(), 1, "the log: once per pass");
    let pass = Occurrence::Pass(transit_model::PassId::from_bits(PASS));
    let track = |id: TrackId, name: &str| Subject::Track { id, name: name.to_string() };
    let events: Vec<_> = e.notices().since(from).map(|ev| (ev.class.id, ev.subject.clone(), ev.occurrence)).collect();
    assert_eq!(events, [(CLASS.id, track(vox, "Vox"), pass), (CLASS.id, track(bass, "Bass"), pass)]);
    // A second pass on Vox.
    let second = PASS + 1;
    let pv2 = dir.join("Audio Files/Vox_02.wav");
    write_take(&pv2, 3_000, &TakeOrigin { pass: second.to_le_bytes(), ..origin(vox) });
    let p2 = Recording { pass_id: Some(transit_model::PassId::from_bits(second)), ..plan(vox, &pv2, 47_990, Vec::new()) };
    let placed = place_pass(&mut e, &p2, vec![(vox, pv2.clone())], true, None);
    assert!(placed.refused.is_none());
    let all: Vec<_> = e.notices().since(from).collect();
    assert_eq!(all.len(), 3);
    assert_eq!(all[2].occurrence, Occurrence::Pass(transit_model::PassId::from_bits(second)));
    let groups = grouped(all.iter().copied());
    assert_eq!((groups.len(), groups[0].count()), (1, 3));
    assert_eq!(summary(&groups[0]), "Recording timing estimated (3): Vox (2 takes), Bass");
}

/// Review finding 8: a take whose destination track was deleted is refused with its pass, and its
/// outcome (the shortened beginning its file records) names the recording by its file name, never
/// an empty subject.
#[test]
fn an_outcome_whose_track_is_gone_names_the_recording_by_its_file() {
    let dir = transit_test_support::TestDir::new("origin-notice-track-gone");
    let mut e = Engine::default();
    let vox = armed(&mut e);
    let pv = dir.join("Audio Files/Vox_01.wav");
    write_take(&pv, 3_000, &TakeOrigin { flags: flags::FINALIZED | flags::SHORTENED, ..origin(vox) });
    let p = plan(vox, &pv, 48_000, vec![LeadPiece { at: 47_000, len: 1_000 }]);
    e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
    let from = e.notices().mark();
    let placed = place_pass(&mut e, &p, vec![(vox, pv.clone())], true, None);
    assert!(placed.refused.is_some(), "the track is gone: the pass is refused");
    let names: Vec<String> = e.notices().since(from).map(|ev| ev.subject.name().to_string()).collect();
    assert_eq!(names, ["Vox_01.wav"]);
}

/// A shortened lead whose missing frames the plan carries (the writer counted them) says how much is
/// missing, in the notice; the plan keeps the count over a save, for recovery.
#[test]
fn a_shortened_beginning_says_the_frames_its_plan_counted() {
    let dir = transit_test_support::TestDir::new("origin-shortened-counted");
    let mut e = Engine::default();
    let vox = armed(&mut e);
    let pv = dir.join("Audio Files/Vox_01.wav");
    write_take(&pv, 3_000, &TakeOrigin { flags: flags::FINALIZED | flags::SHORTENED, ..origin(vox) });
    let mut p = plan(vox, &pv, 48_000, vec![LeadPiece { at: 47_000, len: 1_000 }]);
    p.takes[0].press_missing = Some(480);
    let p: Recording = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    let from = e.notices().mark();
    let _ = place_pass(&mut e, &p, vec![(vox, pv.clone())], true, None);
    let said: Vec<String> = e.notices().since(from).map(|ev| ev.reason.clone()).collect();
    assert!(said.iter().any(|s| s.contains("480 frames (10 ms) from the Record press on are missing")), "{said:?}");
}

/// The press of a punch could not be located, and the audio from before its take was kept beside it:
/// the take is placed as before and the notice says where that audio is. Without such a file it was
/// unavailable, and the notice says that.
#[test]
fn a_lost_press_says_that_the_earlier_audio_was_kept_only_when_it_was() {
    for kept in [true, false] {
        let dir = transit_test_support::TestDir::new(&format!("origin-earlier-{kept}"));
        let path = dir.join("Audio Files/Vox_01.wav");
        let mut e = Engine::default();
        let vox = armed(&mut e);
        let lost = TakeOrigin { flags: flags::FINALIZED | flags::PRESS_LOST, lead_frames: 0, ..origin(vox) };
        write_take(&path, 3_000, &lost);
        let before = transit_model::earlier_audio_file(&path);
        if kept {
            std::fs::copy(&path, &before).unwrap();
        }
        let p = plan(vox, &path, 48_000, Vec::new());
        let mark = e.message_pushes();
        let _ = place_pass(&mut e, &p, vec![(vox, path.clone())], true, None);
        assert_eq!(clips(&e, vox).len(), 1, "{kept}: placed either way");
        let said = e.messages_since(mark).join("; ");
        assert_eq!(said.contains("The earlier audio was unavailable"), !kept, "{said}");
        assert_eq!(said.contains(&format!("Earlier audio was kept in a separate file at {}", before.display())), kept, "{said}");
    }
}

/// Recovery says of a take it could not place that its completeness is not known: the notice that
/// placing it gave, said again with that, not a second one.
#[test]
fn a_recovered_unplaced_take_says_that_its_completeness_is_not_known() {
    let dir = transit_test_support::TestDir::new("origin-not-known");
    let path = dir.join("Audio Files/Vox_01.wav");
    let mut e = Engine::default();
    let vox = armed(&mut e);
    write_take(&path, 3_000, &TakeOrigin { pass: (PASS + 1).to_le_bytes(), ..origin(vox) });
    let p = plan(vox, &path, 48_000, Vec::new());
    let _ = place_recovered_pass(&mut e, &p, vec![(vox, path.clone())], None);
    crate::io::describe_recovered(&mut e, p.pass_id.unwrap());
    let said: Vec<String> = e.notices().events().map(|ev| ev.reason.clone()).collect();
    assert_eq!(said, [format!("{} Whether it is complete is not known.", crate::take_origin::unplaced_text(&path))]);
}
