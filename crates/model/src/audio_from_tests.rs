//! ADR 0068 installment M1 in the model: the `audio_from` field, the `plugin_outputs` need, the 1.3
//! invariant on load, parked routes on a load conflict, the effective input, the route-graph edge,
//! the plan's lowering onto busses, and decision 3a's copies.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{ChannelFormat, Insert, Route, TrackKind};

pub(crate) const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";

/// An instrument track holding the multi-output plug-in.
pub(crate) fn source(s: &mut Session, name: &str) -> TrackId {
    let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(name));
    s.track_mut(id).unwrap().instrument = Some(Insert::new(PLUGIN));
    id
}

pub(crate) fn key(index: u32, name: &str, channels: u16) -> OutputKey {
    OutputKey { index, id: Some(100 + index), name: name.into(), channels }
}

/// An aux track taking output `index` of `from` (the invariant kept: no bus).
pub(crate) fn receiver(s: &mut Session, from: TrackId, index: u32, name: &str) -> TrackId {
    let id = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some(name));
    let t = s.track_mut(id).unwrap();
    t.mixer.input = Route::None;
    t.audio_from = Some(AudioFrom { track: from, slot: SourceSlot::Instrument, plugin: PLUGIN.into(), output: key(index, name, 2), parked: false });
    id
}

#[test]
fn audio_from_round_trips_and_is_absent_when_unset() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let plain = s.to_json().unwrap();
    assert!(!plain.contains("audio_from") && !plain.contains("\"needs\""), "{plain}");
    let snare = receiver(&mut s, drums, 2, "Snare");
    let text = s.to_json().unwrap();
    let back = Session::from_json(&text).unwrap();
    assert_eq!(back.track(snare).unwrap().audio_from, s.track(snare).unwrap().audio_from);
    assert!(back.load_notes.is_empty(), "{:?}", back.load_notes);
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["needs"], serde_json::json!(["plugin_outputs"]));
    assert!(!text.contains("parked"), "parked is written only when true");
    s.track_mut(snare).unwrap().audio_from = None;
    let cleared = s.to_json().unwrap();
    assert!(!cleared.contains("audio_from") && !cleared.contains("\"needs\""), "{cleared}");
}

/// The need warns a build that does not know it (an older build, decision 1.5).
#[test]
fn an_older_build_is_warned_by_the_need() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    receiver(&mut s, drums, 1, "Snare");
    let v: serde_json::Value = serde_json::from_str(&s.to_json().unwrap()).unwrap();
    let older: Vec<&str> = Session::KNOWN_NEEDS.iter().copied().filter(|n| *n != "plugin_outputs").collect();
    assert_eq!(crate::unknown_needs(&v, &older), vec!["plugin_outputs".to_string()]);
    assert!(crate::unknown_needs(&v, &Session::KNOWN_NEEDS).is_empty());
}
