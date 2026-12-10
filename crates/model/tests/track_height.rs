//! ADR 0044: stored representations survive; effective row heights are bounded.
use serde_json::json;
use transit_model::{ChannelFormat, Track, TrackHeight, TrackId, TrackKind};

#[test]
fn payload_heights_bound_both_ends_without_rewriting_the_payload() {
    for height in [TrackHeight::Custom(0), TrackHeight::Fit(0)] {
        assert_eq!(height.points(), 24.0);
    }
    for height in [TrackHeight::Custom(u16::MAX), TrackHeight::Fit(u16::MAX)] {
        assert_eq!(height.points(), 440.0);
        assert_eq!(height.step(true), height);
        assert_eq!(height.step(false), TrackHeight::Jumbo);
    }
}

#[test]
fn numeric_heights_clamp_round_half_up_and_snap_to_presets() {
    use TrackHeight::*;
    for (points, expected) in [
        (-100.0, Mini),
        (0.0, Mini),
        (24.49, Mini),
        (24.5, Custom(25)),
        (45.5, Small),
        (46.49, Small),
        (56.49, Custom(56)),
        (56.5, Custom(57)),
        (439.5, Extreme),
        (1e30, Extreme),
    ] {
        assert_eq!(TrackHeight::from_points(points), expected, "{points}");
    }
    for height in TrackHeight::ALL {
        assert_eq!(TrackHeight::from_points(height.points()), height);
        assert_eq!(TrackHeight::from_id(&height.label().to_ascii_uppercase()), Some(height));
    }
    assert_eq!(Custom(46).step(true), Medium);
    assert_eq!(Fit(46).step(false), Mini);
    assert_eq!(Fit(0).step(false), Fit(0));
}

#[test]
fn every_variant_keeps_its_serde_spelling_and_payload() {
    use TrackHeight::*;
    let cases = [
        (Mini, json!("Mini")),
        (Small, json!("Small")),
        (Medium, json!("Medium")),
        (Large, json!("Large")),
        (Jumbo, json!("Jumbo")),
        (Extreme, json!("Extreme")),
        (Custom(57), json!({"Custom":57})),
        (Custom(0), json!({"Custom":0})),
        (Fit(300), json!({"Fit":300})),
        (Fit(u16::MAX), json!({"Fit":65535})),
    ];
    for (height, value) in cases {
        assert_eq!(serde_json::to_value(height).unwrap(), value);
        assert_eq!(serde_json::from_value::<TrackHeight>(value).unwrap(), height);
    }
}

/// A track's own row is never shorter than 24 points (#516): no preset, payload, numeric height
/// or step reaches below it.
#[test]
fn no_row_height_below_24_points_is_reachable() {
    for height in TrackHeight::ALL {
        assert!(height.points() >= 24.0, "{height:?}");
        assert!(height.step(false).points() >= 24.0, "{height:?}");
    }
    for points in [0u16, 1, 16, 23] {
        assert_eq!(TrackHeight::Custom(points).points(), 24.0, "Custom({points})");
        assert_eq!(TrackHeight::Fit(points).points(), 24.0, "Fit({points})");
        assert_eq!(TrackHeight::Custom(points).step(false), TrackHeight::Custom(points), "at the floor a step down does nothing");
    }
    for points in [f32::NEG_INFINITY, f32::NAN, -100.0, 0.0, 16.0, 23.9, 24.49] {
        assert_eq!(TrackHeight::from_points(points), TrackHeight::Mini, "{points}");
    }
    assert_eq!(TrackHeight::from_points(24.5), TrackHeight::Custom(25));
    assert_eq!(TrackHeight::Mini.step(false), TrackHeight::Mini);
    assert_eq!(TrackHeight::from_id("micro"), None, "no preset name below the floor");
}

/// A session saved with a row under 24 points opens with that row at 24 (#516). The retired
/// 16-point preset's spelling reads as Mini and is saved as Mini; a short Custom or Fit payload
/// keeps its stored value on an unedited save (ADR 0044's rule for payloads) and draws at 24.
#[test]
fn a_saved_short_row_opens_at_24_points() {
    let micro: TrackHeight = serde_json::from_value(json!("Micro")).unwrap();
    assert_eq!(micro, TrackHeight::Mini);
    assert_eq!(serde_json::to_value(micro).unwrap(), json!("Mini"));
    for value in [json!({"Custom":16}), json!({"Fit":16})] {
        let height: TrackHeight = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(height.points(), 24.0, "{value}");
        assert_eq!(serde_json::to_value(height).unwrap(), value);
    }
}

#[test]
fn a_new_track_uses_small() {
    for kind in TrackKind::ALL {
        let track = Track::new(TrackId(1), "New", kind, ChannelFormat::Stereo, [0; 3]);
        assert_eq!(track.height, TrackHeight::Small);
    }
}
