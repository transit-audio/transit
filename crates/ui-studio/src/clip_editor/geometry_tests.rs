//! The stack, the lanes, the narrow header and the tag fold as numbers (ADR 0067 decisions 4.2,
//! 4.6 and 6.2).

use super::geometry::{self, ELLIPSIS, HeaderFit, fit_header, fold_tags, stack};

/// The record's worked numbers (decision 4.6): pane, channels, lane without the cue strip, cue
/// strip shown, lane with the cue rule, labels (at the cue rule's lane; `None` for mono).
const TABLE: [(f32, usize, f32, bool, f32, Option<bool>); 8] = [
    (160.0, 1, 65.0, true, 49.0, None),
    (160.0, 2, 32.50, true, 24.50, Some(true)),
    (160.0, 6, 10.83, true, 8.17, Some(false)),
    (160.0, 8, 8.13, false, 8.13, Some(false)),
    (340.0, 1, 245.0, true, 229.0, None),
    (340.0, 2, 122.50, true, 114.50, Some(true)),
    (340.0, 6, 40.83, true, 38.17, Some(true)),
    (340.0, 8, 30.63, true, 28.63, Some(true)),
];

/// `stack_heights_match_the_records_table`: at 160 and 340 points for 1, 2, 6 and 8 channels,
/// with and without cue points, every lane is the table's height (to its two decimals), the
/// strip shows as the table says, the labels follow the 22 point rule, the lanes tile the well
/// exactly (separators and midlines take no height of their own) and no lane is under 8 points.
/// In pixels at 1.5 every figure is the same times 1.5 (the stack is laid out in points).
#[test]
fn stack_heights_match_the_records_table() {
    for (pane, ch, bare, cue_shown, with_cue, labels) in TABLE {
        let plain = stack(pane, ch, false);
        let cued = stack(pane, ch, true);
        for (st, lane, what) in [(&plain, bare, "without cue points"), (&cued, with_cue, "with cue points")] {
            assert_eq!(st.lanes.len(), ch, "{pane}/{ch} {what}: one lane per channel");
            for ln in &st.lanes {
                assert!((ln.height - lane).abs() < 0.006, "{pane}/{ch} {what}: lane {} for the table's {lane}", ln.height);
                assert!(ln.height >= 8.0, "{pane}/{ch} {what}: a lane is at least 8 points ({})", ln.height);
            }
            let (top, bottom) = st.well;
            assert!(
                (st.lanes[0].top - top).abs() < 1e-4 && (st.lanes.last().unwrap().top + lane_h(st) - bottom).abs() < 1e-3,
                "{pane}/{ch} {what}: the lanes tile the well"
            );
            for w in st.lanes.windows(2) {
                assert!((w[0].top + w[0].height - w[1].top).abs() < 1e-3, "{pane}/{ch} {what}: no gap between lanes");
            }
            // Pixels at 1.5: the figure times 1.5 (a lane of 8.13 points is 12.2 pixels).
            assert!(lane_h(st) * 1.5 >= 12.0, "{pane}/{ch} {what}: at least 12 px at 1.5");
        }
        assert!(plain.cue.is_none() && !plain.cue_hidden, "{pane}/{ch}: no cue points, no strip");
        assert_eq!(cued.cue.is_some(), cue_shown, "{pane}/{ch}: the cue strip");
        assert_eq!(cued.cue_hidden, !cue_shown, "{pane}/{ch}: hidden because the pane is too short");
        match labels {
            None => assert!(cued.lanes.iter().all(|l| l.label.is_none()), "{pane}/{ch}: mono has no label"),
            Some(on) => assert_eq!(cued.lanes.iter().all(|l| l.label.is_some()), on, "{pane}/{ch}: labels at {with_cue}"),
        }
    }
}

fn lane_h(st: &geometry::Stack) -> f32 {
    st.lanes[0].height
}

/// The strips: the header 33, the brace 14, the ruler 20, the region strip 12 and the source ruler
/// 16 at the foot, at any height; at 340 the well is 245 points, at 160 it is 65.
#[test]
fn the_strips_are_always_reserved() {
    for (pane, well) in [(340.0, 245.0), (160.0, 65.0)] {
        let st = stack(pane, 2, false);
        assert_eq!((st.brace, st.ruler, st.region), ((33.0, 47.0), (47.0, 67.0), (67.0, 79.0)));
        assert_eq!(st.source, (pane - 16.0, pane));
        assert_eq!(st.well.1 - st.well.0, well);
    }
}

/// Labels: L and R for stereo, numbers otherwise, none for mono; a lane shorter than 22 points
/// draws none and keeps its channel's name for the tooltip and the accessible name. Above eight
/// channels one overlaid lane.
#[test]
fn lanes_are_labeled_and_named() {
    let st = stack(340.0, 2, false);
    assert_eq!(st.lanes.iter().map(|l| l.label.clone().unwrap()).collect::<Vec<_>>(), ["L", "R"]);
    assert_eq!(st.lanes[0].name, "Channel 1 of 2, left");
    let st = stack(160.0, 8, false);
    assert!(st.lanes.iter().all(|l| l.label.is_none()));
    assert_eq!(st.lanes[2].name, "Channel 3 of 8");
    let st = stack(340.0, 6, false);
    assert_eq!(st.lanes[5].label.as_deref(), Some("6"));
    let st = stack(340.0, 1, false);
    assert!(st.lanes[0].label.is_none());
    let st = stack(340.0, 12, false);
    assert!(st.overlaid && st.lanes.len() == 1 && st.lanes[0].label.is_none());
    assert_eq!(st.lanes[0].name, "All 12 channels, overlaid");
}

/// The order of giving way: 0 everything whole, 1 the file name elided, 2 the format elided, 3 the
/// file line gone, 4 the name at 12 characters, 5 Zoom to Clip hidden, 6 the name shorter, 7 the
/// chip alone.
fn stage(f: &HeaderFit, name: &str, file_name: &str) -> u8 {
    match (&f.file, f.zoom) {
        (Some(line), true) if line.starts_with(file_name) => 0,
        (Some(line), true) if line.contains(" · 44.1 kHz") && line.contains("0:08.000") => 1,
        (Some(_), true) => 2,
        (None, true) if f.name == name => 3,
        (None, true) => 4,
        (None, false) if f.name == geometry::first_chars(name, 12) => 5,
        (None, false) if !f.name.is_empty() => 6,
        _ => 7,
    }
}

/// `the_narrow_header_gives_way_in_the_records_order` (decision 4.2), with a measure of 6 points a
/// character: as the room shrinks, each item gives way fully before the next, never back; every
/// elided text ends in an ellipsis; the tabs and the Snap menu are outside the room and never give
/// way (the UI test checks them at 1.0 and 1.5).
#[test]
fn the_narrow_header_gives_way_in_the_records_order() {
    let measure = |s: &str| s.chars().count() as f32 * 6.0;
    let (name, file_name, rest) = ("breaks_120_long_take", "breaks_120.wav", "44.1 kHz · 24 bit · stereo, played at 48 kHz · 0:08.000");
    let mut last = 0;
    let mut seen = std::collections::BTreeSet::new();
    let mut room = 900.0;
    while room >= 0.0 {
        let f = fit_header(room, 8.0, 26.0, name, file_name, rest, &measure, &measure);
        let st = stage(&f, name, file_name);
        assert!(st >= last, "room {room}: stage {st} after {last} ({f:?})");
        last = st;
        seen.insert(st);
        if let Some(line) = &f.file
            && st > 0
        {
            assert!(line.contains(ELLIPSIS), "room {room}: elided line {line}");
        }
        if st == 4 || st == 6 {
            assert!(f.name.ends_with(ELLIPSIS), "room {room}: {}", f.name);
        }
        // What is drawn fits.
        let w = measure(&f.name) + f.file.as_ref().map_or(0.0, |l| 8.0 + measure(l)) + if f.zoom { 34.0 } else { 0.0 };
        assert!(w <= room || st == 7, "room {room}: {w} drawn");
        room -= 1.0;
    }
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), (0..=7).collect::<Vec<u8>>(), "every stage is reached in turn");
}

/// The tag fold (decision 6.2): at most three, as many as fit in half the well, the rest fold.
#[test]
fn tags_fold_past_three_or_half_the_well() {
    let tags: Vec<String> = ["frozen", "track inactive", "muted", "Analyzing…", "disk peaks"].iter().map(|s| s.to_string()).collect();
    let w = |s: &str| s.chars().count() as f32 * 6.0 + 8.0;
    let (shown, folded) = fold_tags(&tags, 1000.0, 4.0, &w);
    assert_eq!((shown.len(), folded.len()), (3, 2), "at most three");
    let (shown, folded) = fold_tags(&tags, 100.0, 4.0, &w);
    assert_eq!(shown, &tags[..1], "frozen (44) and track inactive (96 with its gap) do not both fit 100: {shown:?}");
    assert_eq!(folded.len(), tags.len() - shown.len());
    let (shown, _) = fold_tags(&tags[2..3], 1000.0, 4.0, &w);
    assert_eq!(shown, &tags[2..3]);
}
