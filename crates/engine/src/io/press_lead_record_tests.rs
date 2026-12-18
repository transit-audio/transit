//! ADR 0073 rule 3.13 through placement: a punch's take file begins at its press, and its plan
//! names the press lead; the clip starts at the press, and a piece of the lead in the lap before a
//! loop wrap is a take of its own, numbered before lap 0's.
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

fn plan(start: Samples, track: TrackId, path: &Path, press: Vec<crate::take_placement::LeadPiece>) -> Recording {
    let take = Take { placement: Some(crate::take_placement::ResolvedPlacement::ZERO), press_lead: press, ..Take::new(track, path.to_path_buf(), 1) };
    Recording { takes: vec![take], ..Recording::new(start) }
}

/// Pressed 1,000 samples before its latch at 48,000: one clip from the file's first sample, at the
/// press; nothing hidden before it.
#[test]
fn a_punch_take_starts_at_its_press() {
    let dir = transit_test_support::TestDir::new("press-lead-take");
    let path = dir.join("Audio Files/Vox_01.wav");
    write_take(&path, 6_000);
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox");
    let lead = vec![crate::take_placement::LeadPiece { at: 47_000, len: 1_000 }];
    let ids = add_recording_take(&mut e, &plan(48_000, vox, &path, lead), vec![(vox, path.clone())], false);
    assert_eq!(ids.len(), 1);
    let c = e.session().find_clip(ids[0]).unwrap().1.clone();
    assert_eq!((c.source_offset(), c.start, c.length), (0, 47_000, 6_000));
}

/// Rule 3.13's wrap, cycle recording over [48,000, 96,000): the press at 95,000, the latch at
/// 48,100, two laps after it. The lap-before piece is the first take, 1,000 samples, and does not
/// lie on lap 0's take; lap 0's clip starts at 48,000 with the lead's last 100 samples.
#[test]
fn a_lead_piece_in_the_lap_before_is_a_take_of_its_own_before_lap_0() {
    let dir = transit_test_support::TestDir::new("press-lead-wrap");
    let path = dir.join("Audio Files/Gtr_01.wav");
    // 1,100 of lead, 47,900 to the loop end, one whole lap more.
    write_take(&path, 1_100 + 47_900 + 48_000);
    let mut e = Engine::default();
    let gtr = armed(&mut e, "Gtr");
    let lead = vec![crate::take_placement::LeadPiece { at: 95_000, len: 1_000 }, crate::take_placement::LeadPiece { at: 48_000, len: 100 }];
    let recording = Recording { cycle: Some(Range::new(48_000, 96_000)), ..plan(48_100, gtr, &path, lead) };
    let ids = add_recording_take(&mut e, &recording, vec![(gtr, path.clone())], false);
    assert_eq!(ids.len(), 3, "the lap-before piece and two laps");
    let t = e.session().track(gtr).unwrap();
    let clips: Vec<Vec<(Samples, Samples, Samples)>> =
        t.playlists.iter().map(|p| p.clips.iter().map(|c| (c.source_offset(), c.start, c.length)).collect()).collect();
    let all: Vec<_> = clips.iter().flatten().copied().collect();
    assert!(all.contains(&(0, 95_000, 1_000)), "{clips:?}");
    assert!(all.contains(&(1_000, 48_000, 48_000)), "lap 0 from the lead's last 100 samples: {clips:?}");
    assert!(all.contains(&(49_000, 48_000, 48_000)), "{clips:?}");
    for playlist in &clips {
        assert!(
            !(playlist.contains(&(0, 95_000, 1_000)) && playlist.contains(&(1_000, 48_000, 48_000))),
            "the lead is never on lap 0's take: {clips:?}"
        );
    }
    let numbered = |offset: Samples| t.playlists.iter().flat_map(|p| p.clips.iter()).find(|c| c.source_offset() == offset).and_then(|c| c.take);
    if let (Some(lead_take), Some(lap0)) = (numbered(0), numbered(1_000)) {
        assert!(lead_take < lap0, "the lead's take is numbered before lap 0's: {lead_take} {lap0}");
    }
}

/// Rule 3.12: the recovery plan carries the press lead, and a plan read back from its file places
/// the take as completion does.
#[test]
fn a_recovered_plan_places_the_press_lead_as_completion_does() {
    let dir = transit_test_support::TestDir::new("press-lead-recover");
    let path = dir.join("Audio Files/Vox_01.wav");
    write_take(&path, 6_000);
    let placed = |plan: &Recording| {
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox");
        let plan = Recording { takes: plan.takes.iter().map(|t| Take { track: vox, ..t.clone() }).collect(), ..plan.clone() };
        let ids = add_recording_take(&mut e, &plan, vec![(vox, path.clone())], false);
        ids.iter().map(|id| e.session().find_clip(*id).unwrap().1.clone()).map(|c| (c.source_offset(), c.start, c.length)).collect::<Vec<_>>()
    };
    let lead = vec![crate::take_placement::LeadPiece { at: 47_000, len: 1_000 }];
    let completed = plan(48_000, TrackId(1), &path, lead);
    let text = serde_json::to_string(&completed).unwrap();
    assert!(text.contains("press_lead"), "{text}");
    let recovered: Recording = serde_json::from_str(&text).unwrap();
    assert_eq!(placed(&recovered), placed(&completed));
    assert_eq!(placed(&recovered), vec![(0, 47_000, 6_000)]);
}

/// A file that holds only part of its press lead (a crash after 400 of 1,000 lead frames) is
/// placed with what it holds, where it was played, never reported empty (rule 3.3 as corrected);
/// across a wrap, the part in the lap before is its own take and the rest joins lap 0's place.
#[test]
fn a_file_holding_only_part_of_its_press_lead_is_placed_with_what_it_holds() {
    let dir = transit_test_support::TestDir::new("press-lead-partial");
    let path = dir.join("Audio Files/Vox_01.wav");
    write_take(&path, 400);
    let mut e = Engine::default();
    let vox = armed(&mut e, "Vox");
    let lead = vec![crate::take_placement::LeadPiece { at: 47_000, len: 1_000 }];
    let ids = add_recording_take(&mut e, &plan(48_000, vox, &path, lead), vec![(vox, path.clone())], false);
    let clips: Vec<_> = ids.iter().map(|id| e.session().find_clip(*id).unwrap().1.clone()).map(|c| (c.source_offset(), c.start, c.length)).collect();
    assert_eq!(clips, vec![(0, 47_000, 400)]);

    let wrapped = dir.join("Audio Files/Gtr_01.wav");
    write_take(&wrapped, 1_050);
    let gtr = armed(&mut e, "Gtr");
    let lead = vec![crate::take_placement::LeadPiece { at: 95_000, len: 1_000 }, crate::take_placement::LeadPiece { at: 48_000, len: 100 }];
    let recording = Recording { cycle: Some(Range::new(48_000, 96_000)), ..plan(48_100, gtr, &wrapped, lead) };
    let ids = add_recording_take(&mut e, &recording, vec![(gtr, wrapped.clone())], false);
    let mut clips: Vec<_> =
        ids.iter().map(|id| e.session().find_clip(*id).unwrap().1.clone()).map(|c| (c.source_offset(), c.start, c.length)).collect();
    clips.sort();
    assert_eq!(clips, vec![(0, 95_000, 1_000), (1_000, 48_000, 50)]);
}

/// N7 ruling 1, the judgment's counterexample through placement: cycle [48,000, 96,000), press at
/// 95,000, latch at 48,100, and the audio history reaching back only 100 samples. The pass's
/// common press mapping (its MIDI interval) has the lap-before piece at 95,000: lap 0 of the pass,
/// whatever medium holds it. The shortened audio take holds only the 100 samples at 48,000, so its
/// clips are the pass's laps 1 and 2, numbered as the MIDI take's latch lap and the lap after.
#[test]
fn a_shortened_audio_take_keeps_the_passs_lap_numbers_beside_its_midi_press() {
    let dir = transit_test_support::TestDir::new("press-lead-shortened-laps");
    let path = dir.join("Audio Files/Gtr_01.wav");
    write_take(&path, 96_000);
    let mut e = Engine::default();
    let gtr = armed(&mut e, "Gtr");
    let lead = vec![crate::take_placement::LeadPiece { at: 48_000, len: 100 }];
    let common = crate::take_placement::PassPress::new(vec![
        crate::take_placement::LeadPiece { at: 95_000, len: 1_000 },
        crate::take_placement::LeadPiece { at: 48_000, len: 100 },
    ]);
    let recording = Recording { cycle: Some(Range::new(48_000, 96_000)), press: Some(common), ..plan(48_100, gtr, &path, lead) };
    let ids = add_recording_take(&mut e, &recording, vec![(gtr, path.clone())], false);
    let t = e.session().track(gtr).unwrap();
    let numbered: Vec<(Samples, Samples, Option<u32>)> = ids
        .iter()
        .filter_map(|id| t.playlists.iter().flat_map(|p| p.clips.iter()).find(|c| c.id == *id))
        .map(|c| (c.source_offset(), c.start, c.take))
        .collect();
    assert_eq!(numbered, vec![(0, 48_000, Some(2)), (48_000, 48_000, Some(3))], "the pass's laps 1 and 2 (lap 0 is the MIDI lap-before piece)");
}
