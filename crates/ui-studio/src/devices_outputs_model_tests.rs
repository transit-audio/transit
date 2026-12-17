//! The Outputs button's model without a window: the face and hover of every state (the wording of
//! the approved design, `notes/mockups/outputs-chip.md` in the maintainer's notes), where the list
//! opens, how many rows it shows, and the arrow keys' steps.

use crate::devices_outputs_model::{Face, ListMetrics, Outputs, face, key_start, key_step, list_place};
use egui::{Rect, pos2};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn live(total: usize, takers: &[String]) -> Option<Face> {
    face(&Outputs { plugin: "Drum Machine", source: "Drums", total, takers, frozen: false, receivers: &[] })
}

#[test]
fn the_face_with_none_taken_counts_the_extra_outputs() {
    for (total, text) in [(1, "1 extra output"), (9, "9 extra outputs"), (31, "31 extra outputs")] {
        let f = live(total, &[]).unwrap();
        assert_eq!((f.text.as_str(), f.available), (text, true), "{total}");
    }
    assert_eq!(
        live(1, &[]).unwrap().hover,
        "Drum Machine has 1 output besides its main one. Give it its own track: a new aux track after Drums takes it."
    );
    assert_eq!(
        live(9, &[]).unwrap().hover,
        "Drum Machine has 9 outputs besides its main one. Choose one to give it its own track: a new aux track after Drums takes it."
    );
}

#[test]
fn the_face_with_some_taken_says_how_many_are_free_and_names_the_takers() {
    let three = names(&["Drums Snare", "Drums Hat", "Drums Perc"]);
    let f = live(9, &three).unwrap();
    assert_eq!((f.text.as_str(), f.available), ("6 of 9 outputs free", true));
    assert_eq!(
        f.hover,
        "3 of Drum Machine's 9 extra outputs have their own tracks: Drums Snare, Drums Hat, Drums Perc. Choose a free one to give it a track."
    );
    let six = names(&["A", "B", "C", "D", "E", "F"]);
    assert_eq!(
        live(9, &six).unwrap().hover,
        "6 of Drum Machine's 9 extra outputs have their own tracks: A, B and 4 more. Choose a free one to give it a track."
    );
    let one = names(&["Drums Snare"]);
    assert_eq!(live(9, &one).unwrap().text, "8 of 9 outputs free");
    assert_eq!(
        live(9, &one).unwrap().hover,
        "1 of Drum Machine's 9 extra outputs has its own track: Drums Snare. Choose a free one to give it a track."
    );
    // The widest any state prints.
    assert_eq!(live(63, &names(&["A"])).unwrap().text, "62 of 63 outputs free");
}

#[test]
fn the_face_with_all_taken_still_opens() {
    let nine: Vec<String> = (2..=10).map(|n| format!("Drums {n}")).collect();
    let f = live(9, &nine).unwrap();
    assert_eq!((f.text.as_str(), f.available), ("All 9 outputs in use", true));
    assert_eq!(f.hover, "Every extra output of Drum Machine has its own track. The list shows which track takes each.");
    assert_eq!(live(1, &names(&["Drums 2"])).unwrap().text, "Extra output in use");
}

#[test]
fn a_frozen_source_is_unavailable_and_says_why() {
    let f = face(&Outputs { plugin: "Drum Machine", source: "Drums", total: 9, takers: &[], frozen: true, receivers: &[] }).unwrap();
    assert_eq!((f.text.as_str(), f.available), ("9 extra outputs", false));
    assert_eq!(f.hover, "Drums is frozen: it plays its render and Drum Machine is off. Unfreeze it to give an output its own track.");
}

#[test]
fn a_plugin_not_loaded_with_waiting_tracks_is_unavailable_and_names_them() {
    let not_loaded =
        |receivers: &[String]| face(&Outputs { plugin: "Drum Machine", source: "Drums", total: 0, takers: &[], frozen: false, receivers });
    let three = names(&["Drums Snare", "Drums Hat", "Drums Perc"]);
    let f = not_loaded(&three).unwrap();
    assert_eq!((f.text.as_str(), f.available), ("Feeds 3 tracks", false));
    assert_eq!(
        f.hover,
        "Drum Machine is not loaded, so its outputs are silent. Drums Snare, Drums Hat and Drums Perc wait for it and play again when it loads."
    );
    let one = not_loaded(&names(&["Drums Snare"])).unwrap();
    assert_eq!(one.text, "Feeds 1 track");
    assert_eq!(one.hover, "Drum Machine is not loaded, so its outputs are silent. Drums Snare waits for it and plays again when it loads.");
    // Nothing declared and nothing waiting: no button.
    assert_eq!(not_loaded(&[]), None);
    assert_eq!(live(0, &[]), None);
}

/// The chrome's measures in a menu without a gutter: rows 24 with 4 between them (the theme's item
/// spacing), the note line one row high, padding 4 and a 1 px edge, the 4 gap, 260 wide.
const M: ListMetrics = ListMetrics { row: 24.0, spacing: 4.0, note: 24.0, frame: 5.0, gap: 4.0, width: 260.0 };

#[test]
fn the_list_opens_upward_from_a_button_at_the_bottom_with_at_most_twelve_rows() {
    let window = Rect::from_min_max(pos2(0.0, 0.0), pos2(1366.0, 768.0));
    let button = Rect::from_min_size(pos2(500.0, 700.0), egui::vec2(152.0, 22.0));
    for (outputs, rows) in [(1, 1), (9, 9), (12, 12), (31, 12), (63, 12)] {
        let p = list_place(button, window, outputs, &M, 1.0);
        assert!(p.above, "{outputs}: upward");
        assert_eq!(p.rows, rows, "{outputs}: rows");
        assert_eq!(p.rect.max.y, button.min.y - 4.0, "{outputs}: its bottom 4 above the button");
        assert_eq!(p.rect.min.x, button.min.x, "{outputs}: left edges aligned");
        assert_eq!(p.rect.width(), 260.0);
        assert_eq!(p.rect.height(), 10.0 + 24.0 + 4.0 + rows as f32 * 24.0 + (rows - 1) as f32 * 4.0, "{outputs}: height");
        assert!(window.contains_rect(p.rect), "{outputs}: inside the window");
    }
}

#[test]
fn a_short_room_above_shows_fewer_rows_and_flips_below_under_three() {
    let window = Rect::from_min_max(pos2(0.0, 0.0), pos2(1366.0, 768.0));
    // Room above: top 200 - gap 4 - margin 4 = 192; fixed 38; (192 - 38 + 4) / 28 = 5.6: five rows.
    let button = Rect::from_min_size(pos2(500.0, 200.0), egui::vec2(152.0, 22.0));
    let p = list_place(button, window, 31, &M, 1.0);
    assert_eq!((p.above, p.rows), (true, 5));
    assert!(p.rect.min.y >= 4.0, "{p:?} keeps the margin at the window's top");
    // Room for exactly three: 38 + 3 * 24 + 2 * 4 = 118 above, so the top at 126.
    let three = Rect::from_min_size(pos2(500.0, 126.0), egui::vec2(152.0, 22.0));
    assert_eq!(list_place(three, window, 31, &M, 1.0).rows, 3);
    assert!(list_place(three, window, 31, &M, 1.0).above);
    // One point less: two fit, so it opens below.
    let two = Rect::from_min_size(pos2(500.0, 125.0), egui::vec2(152.0, 22.0));
    let p = list_place(two, window, 31, &M, 1.0);
    assert!(!p.above, "flips below");
    assert_eq!(p.rect.min.y, two.max.y + 4.0, "4 under the button");
    assert_eq!(p.rows, 12);
    assert!(window.contains_rect(p.rect));
    // Two outputs need only two rows above.
    let p = list_place(two, window, 2, &M, 1.0);
    assert!(p.above && p.rows == 2, "{p:?}");
}

/// At 150 percent a button on a half pixel (top 701, 1051.5 px) puts the list's bottom on the whole
/// pixel above its gap: 1045 px, so the gap is 4 and a third points (6.5 px), never less than 4.
#[test]
fn the_list_edge_facing_the_button_sits_on_a_whole_pixel_at_least_the_gap_away() {
    let window = Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 720.0));
    let button = Rect::from_min_size(pos2(334.0, 701.0), egui::vec2(152.0, 22.0));
    let p = list_place(button, window, 9, &M, 1.5);
    assert!(p.above);
    assert_eq!(p.rect.max.y * 1.5, 1045.0);
    let gap = button.min.y - p.rect.max.y;
    assert!((4.0..4.0 + 1.0 / 1.5).contains(&gap), "{gap}");
    // On a whole pixel already: exactly 4.
    let whole = Rect::from_min_size(pos2(334.0, 702.0), egui::vec2(152.0, 22.0));
    assert_eq!(whole.min.y - list_place(whole, window, 9, &M, 1.5).rect.max.y, 4.0);
    // Below, the top edge rounds the other way.
    let low = Rect::from_min_size(pos2(334.0, 100.5), egui::vec2(152.0, 22.0));
    let p = list_place(low, window, 31, &M, 1.5);
    assert!(!p.above);
    let gap = p.rect.min.y - low.max.y;
    assert!((4.0..4.0 + 1.0 / 1.5).contains(&gap) && (p.rect.min.y * 1.5).fract() == 0.0, "{gap}");
}

#[test]
fn the_arrow_keys_step_over_taken_rows_and_stop_at_the_ends() {
    let free = [true, false, false, true, true, false];
    assert_eq!(key_start(&free), Some(0));
    assert_eq!(key_step(&free, None, true), Some(0));
    assert_eq!(key_step(&free, None, false), Some(4));
    assert_eq!(key_step(&free, Some(0), true), Some(3), "skips the taken rows");
    assert_eq!(key_step(&free, Some(3), true), Some(4));
    assert_eq!(key_step(&free, Some(4), true), Some(4), "stays at the last free row");
    assert_eq!(key_step(&free, Some(3), false), Some(0));
    assert_eq!(key_step(&free, Some(0), false), Some(0), "stays at the first");
    assert_eq!(key_step(&[false, false], None, true), None, "nothing to pick");
    assert_eq!(key_start(&[false, true]), Some(1));
}
