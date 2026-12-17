//! ADR 0073 rule 3.3 at the unit level (step S1): a take's pieces from its origin `audio_lead`
//! after its first sample, with nonzero leads injected here only. Every lead 0 cuts as before.
#![allow(clippy::unwrap_used)]

use super::*;

/// A take of 48,000 frames latched at 96,000 with a shift of 2,400: its origin (file frame 2,400)
/// is placed at the latch, the 2,400 before it stay hidden in the file, and the clip is 45,600
/// long. With a lead of 0, today's piece. Negative control: `take_pieces` without `lead` (offset
/// 0, 48,000 long) fails the first assertion.
#[test]
fn a_shifted_take_places_its_origin_at_the_latch_and_keeps_the_lead_hidden() {
    let (pieces, merged, short) = take_pieces(96_000, None, None, 48_000, 45_600, 2_400);
    assert_eq!(pieces, vec![Piece { offset: 2_400, at: 96_000, len: 45_600, lap: 0 }]);
    assert_eq!((merged, short), (0, 0));
    let (today, ..) = take_pieces(96_000, None, None, 48_000, 48_000, 0);
    assert_eq!(today, vec![Piece { offset: 0, at: 96_000, len: 48_000, lap: 0 }], "lead 0: as before");
    // ADR 0073 rule 3.3 as the author ruled it (N7): a take whose file holds no more than its
    // lead is placed with what it holds, a visible clip from where it was played; never empty.
    let (short, ..) = take_pieces(96_000, None, None, 2_000, 0, 2_400);
    assert_eq!(short, vec![Piece { offset: 0, at: 93_600, len: 2_000, lap: 0 }], "a file holding only lead is placed whole");
}

/// Laps where heard: a loop recording of 48,000-sample laps latched at 48,000 whose file holds
/// 100,000 frames, shifted by 2,400: the laps are cut over the 97,600 from the origin on, so each
/// lap's piece starts at the lap's heard start in the file (2,400 and 50,400), and the short last
/// lap holds 1,600. Negative control: laps cut over the whole file (lead 0) give offsets 0 and
/// 48,000 and a short lap of 4,000.
#[test]
fn laps_are_cut_where_heard() {
    let end = crate::take_placement::take_end(100_000, 2_400);
    let (pieces, merged, short) = take_pieces(48_000, Some(48_000), None, 100_000, end, 2_400);
    assert_eq!(pieces, vec![Piece { offset: 2_400, at: 48_000, len: 48_000, lap: 0 }, Piece { offset: 50_400, at: 48_000, len: 48_000, lap: 1 }]);
    assert_eq!((merged, short), (0, 1_600));
    // Cut at the wraps of a cycle the pass started inside, as its MIDI is (#567).
    let cycle = Range::new(48_000, 96_000);
    let (pieces, ..) = take_pieces(72_000, None, Some(cycle), 60_000, crate::take_placement::take_end(60_000, 2_400), 2_400);
    assert_eq!(pieces, vec![Piece { offset: 2_400, at: 72_000, len: 24_000, lap: 0 }, Piece { offset: 26_400, at: 48_000, len: 33_600, lap: 1 }]);
}

/// Every lead 0 cuts exactly as the base did, for straight, looped and wrapped takes alike (the
/// cut before S1 had no `lead`; these are the base's own expectations).
#[test]
fn a_zero_lead_cuts_as_before() {
    assert_eq!(take_pieces(0, None, None, 10, 10, 0).0, vec![Piece { offset: 0, at: 0, len: 10, lap: 0 }]);
    let (pieces, _, short) = take_pieces(48_000, Some(48_000), None, 100_000, 100_000, 0);
    assert_eq!(pieces, vec![Piece { offset: 0, at: 48_000, len: 48_000, lap: 0 }, Piece { offset: 48_000, at: 48_000, len: 48_000, lap: 1 }]);
    assert_eq!(short, 4_000);
}

/// A punched-out shifted take ends at its end from the origin: a file of end + lead + 1,000
/// frames with the plan's end 4,800 and a lead of 2,400 places 4,800 samples from file frame
/// 2,400. The pass end counts from the origin (ADR 0073 rule 3.3) and the file is cut where a
/// punch out while playing ended it (ADR 0069 section 1.5), so the cap is `end + lead`, never
/// `end`. Negative control: capping at `end` places 2,400.
#[test]
fn a_punched_out_shifted_take_ends_at_its_end_from_the_origin() {
    let dir = transit_test_support::TestDir::new("placement-cap");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Take_01.wav");
    let frames = 4_800 + 2_400 + 1_000;
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / 16_384.0).to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &serde_json::json!({"name": "Take", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mut take = Take::new(t, path.clone(), 1);
    take.placement = Some(crate::take_placement::ResolvedPlacement { reference: None, shift: Some(2_400) });
    let plan = Recording { takes: vec![take], rate: 48_000, end: Some(4_800), ..Recording::new(48_000) };
    let placed = place_pass(&mut e, &plan, vec![(t, path)], false, None);
    let clip = e.session().find_clip(placed.audio[0]).unwrap().1.clone();
    let transit_model::ClipContent::Audio { offset, .. } = clip.content else { panic!("audio") };
    assert_eq!((clip.start, clip.length, offset), (48_000, 4_800, 2_400));
    let _ = std::fs::remove_dir_all(&dir);
}

/// ADR 0073 rule 3.3 (as corrected, 86e62dc4): "a take whose file holds no more than its audio_lead
/// is placed with what it holds: a visible clip of that material at the position where it was played
/// (before the latch position ...), with the status line 'The take on <track> contains only <length>
/// of material placed before the record start. It was kept at <position>.' It is never reported
/// empty or dropped." With a shift of 2,400, a 1,000-frame take latched at 48,000 is a clip at 45,600 of
/// 1,000 from file frame 0, said once. A file of no frames is still empty. Negative control: today's
/// emptiness test (`take_end(frames, lead) == 0`) drops the take and says it is empty.
#[test]
fn a_take_that_holds_only_its_lead_is_placed_where_it_was_played_and_said() {
    let dir = transit_test_support::TestDir::new("placement-lead-only");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Take_01.wav");
    let frames = 1_000usize;
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / 16_384.0 + 0.001).to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &serde_json::json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mut take = Take::new(t, path.clone(), 1);
    take.placement = Some(crate::take_placement::ResolvedPlacement { reference: None, shift: Some(2_400) });
    let plan = Recording { takes: vec![take], rate: 48_000, start: 48_000, ..Recording::new(48_000) };
    let mark = e.message_pushes();
    let placed = place_pass(&mut e, &plan, vec![(t, path)], false, None);
    assert_eq!(placed.audio.len(), 1, "placed, not dropped: {:?}", e.messages_since(mark));
    let clip = e.session().find_clip(placed.audio[0]).unwrap().1.clone();
    let transit_model::ClipContent::Audio { offset, .. } = clip.content else { panic!("audio") };
    assert_eq!((clip.start, clip.length, offset), (45_600, 1_000, 0));
    let at = e.session().format_position(45_600, e.session().edit.main_counter);
    let said: Vec<&String> = e.messages_since(mark).iter().filter(|m| m.contains("of material placed before the record start")).collect();
    assert_eq!(said, [&format!("The take on Vox contains only 0.02 s of material placed before the record start. It was kept at {at}.")]);
    assert!(!e.messages_since(mark).iter().any(|m| m.contains("is empty")), "{:?}", e.messages_since(mark));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The lead-only line follows the piece that is placed (the S1 review, N-B2): a file of 4,000 frames
/// with a lead of 2,400 whose pass ended at its origin (`end` 0: a punch out on the fly right at the
/// latch) is cut at `end + lead` = 2,400 frames, all lead, and placed whole before the latch; the
/// line is said. Negative control: deciding "lead only" on the file before the cut (4,000 > 2,400)
/// places the piece silently.
#[test]
fn a_take_cut_to_its_lead_by_its_end_is_placed_and_said() {
    let dir = transit_test_support::TestDir::new("placement-lead-cut");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Take_01.wav");
    let frames = 4_000usize;
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / 16_384.0 + 0.001).to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &serde_json::json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mut take = Take::new(t, path.clone(), 1);
    take.placement = Some(crate::take_placement::ResolvedPlacement { reference: None, shift: Some(2_400) });
    let plan = Recording { takes: vec![take], rate: 48_000, end: Some(0), ..Recording::new(48_000) };
    let mark = e.message_pushes();
    let placed = place_pass(&mut e, &plan, vec![(t, path)], false, None);
    assert_eq!(placed.audio.len(), 1, "{:?}", e.messages_since(mark));
    let clip = e.session().find_clip(placed.audio[0]).unwrap().1.clone();
    assert_eq!((clip.start, clip.length), (45_600, 2_400));
    let said = e.messages_since(mark).iter().filter(|m| m.contains("of material placed before the record start")).count();
    assert_eq!(said, 1, "{:?}", e.messages_since(mark));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pinned for the first Autopunch landing (the S1 review, N-B4; ADR 0073 Part 4: Autopunch is not
/// on main): a lead-only take whose piece lies wholly before an Autopunch range's start is today
/// clamped by the punch intersection to a one-sample clip at its last frame (46,599), while the line
/// says it was kept at 45,600: what was played is effectively lost. Recorded takes are precious and
/// nothing ends silently, so the Autopunch landing must change this; the test states today's outcome
/// so that change is seen. Task line on #801: "an Autopunch range clamps a lead-only take to one
/// sample while the status line says it was kept (punch intersection before the lead-only rule)".
#[test]
fn an_autopunch_range_after_a_lead_only_take_clamps_it_to_one_sample_today() {
    let dir = transit_test_support::TestDir::new("placement-lead-punch");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Take_01.wav");
    let frames = 1_000usize;
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / 16_384.0 + 0.001).to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &serde_json::json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mut take = Take::new(t, path.clone(), 1);
    take.placement = Some(crate::take_placement::ResolvedPlacement { reference: None, shift: Some(2_400) });
    let punch = transit_time::Range::new(48_000, 96_000);
    let plan = Recording { takes: vec![take], rate: 48_000, punch: Some(punch), ..Recording::new(48_000) };
    let mark = e.message_pushes();
    let placed = place_pass(&mut e, &plan, vec![(t, path)], false, None);
    let clips: Vec<(i64, i64)> = placed
        .audio
        .iter()
        .map(|id| {
            let c = e.session().find_clip(*id).unwrap().1.clone();
            (c.start, c.length)
        })
        .collect();
    assert_eq!(clips, [(46_599, 1)], "today: one sample left of the take");
    let said = e.messages_since(mark).iter().filter(|m| m.contains("of material placed before the record start")).count();
    assert_eq!(said, 1, "today: the line says it was kept");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Rule 3.3's lead-only take before bar 1 (R2 T3, review D): with ADR 0052 slice 11 a piece wholly
/// before sample 0 stays in the pre-count zone, so a 1,000-frame take latched at 1,000 with a shift
/// of 2,400 is a clip at -1,400 of 1,000 from file frame 0, said once with that position. Negative
/// control: the lead-only piece clamped at bar 1 (`.max(0)`, the old cut at bar 1) puts it at 0.
#[test]
fn a_lead_only_take_before_bar_one_stays_in_the_zone_and_is_said() {
    let dir = transit_test_support::TestDir::new("placement-lead-bar-one");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Take_01.wav");
    let frames = 1_000usize;
    let mut bytes = transit_audio_io::wav_float_header(1, 48_000, frames as u64).unwrap();
    bytes.extend((0..frames).flat_map(|i| (i as f32 / 16_384.0 + 0.001).to_le_bytes()));
    std::fs::write(&path, bytes).unwrap();
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &serde_json::json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
    let mut take = Take::new(t, path.clone(), 1);
    take.placement = Some(crate::take_placement::ResolvedPlacement { reference: None, shift: Some(2_400) });
    let plan = Recording { takes: vec![take], rate: 48_000, ..Recording::new(1_000) };
    let mark = e.message_pushes();
    let placed = place_pass(&mut e, &plan, vec![(t, path)], false, None);
    assert_eq!(placed.audio.len(), 1, "placed, not dropped: {:?}", e.messages_since(mark));
    let clip = e.session().find_clip(placed.audio[0]).unwrap().1.clone();
    let transit_model::ClipContent::Audio { offset, .. } = clip.content else { panic!("audio") };
    assert_eq!((clip.start, clip.length, offset), (-1_400, 1_000, 0), "before bar 1, in the zone");
    let at = e.session().format_position(-1_400, e.session().edit.main_counter);
    let said: Vec<&String> = e.messages_since(mark).iter().filter(|m| m.contains("of material placed before the record start")).collect();
    assert_eq!(said, [&format!("The take on Vox contains only 0.02 s of material placed before the record start. It was kept at {at}.")]);
    let _ = std::fs::remove_dir_all(&dir);
}
