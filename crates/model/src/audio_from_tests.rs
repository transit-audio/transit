//! ADR 0068 installment M1 in the model: the `audio_from` field, the `plugin_outputs` need, the 1.3
//! invariant on load, parked routes on a load conflict, the effective input, the route-graph edge,
//! the plan's lowering onto busses, and decision 3a's copies.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::{EdgeKind, Frozen, Insert, RouteNode, SourceId};

pub(crate) const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";

/// The display name the host reported for [`PLUGIN`] when a route was made.
pub(crate) const PLUGIN_NAME: &str = "Multi Out";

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
    t.audio_from = Some(AudioFrom {
        track: from,
        slot: SourceSlot::Instrument,
        plugin: PLUGIN.into(),
        plugin_name: PLUGIN_NAME.into(),
        output: key(index, name, 2),
        parked: false,
    });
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

/// Decision 1.3: a hand-edited file with both a bus and a route keeps the route, loads the bus as
/// `None` with one load note, and opens as modified.
#[test]
fn a_hand_edited_file_with_both_fields_keeps_the_route() {
    let mut s = Session::default();
    let bus = s.add_bus("Drum Bus", ChannelFormat::Stereo);
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 1, "Snare");
    s.track_mut(snare).unwrap().mixer.input = Route::Bus(bus);
    let (back, stored) = Session::from_json_as_saved(&s.to_json().unwrap()).unwrap();
    let t = back.track(snare).unwrap();
    assert_eq!(t.mixer.input, Route::None);
    assert!(t.audio_from.is_some());
    assert_eq!(back.load_notes.iter().filter(|n| n.contains("Snare")).count(), 1, "{:?}", back.load_notes);
    assert_eq!(stored.expect("opens as modified").track(snare).unwrap().mixer.input, Route::Bus(bus));
}

/// Decision 3: two unparked routes naming one output load with the first kept and the other parked,
/// a load note naming both, and the session modified.
#[test]
fn a_hand_edited_double_route_loads_with_one_parked() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let first = receiver(&mut s, drums, 1, "Snare");
    let second = receiver(&mut s, drums, 1, "Snare Copy");
    let (back, stored) = Session::from_json_as_saved(&s.to_json().unwrap()).unwrap();
    assert!(!back.track(first).unwrap().audio_from.as_ref().unwrap().parked);
    assert!(back.track(second).unwrap().audio_from.as_ref().unwrap().parked);
    assert!(back.load_notes.iter().any(|n| n.contains("Snare ") && n.contains("Snare Copy")), "{:?}", back.load_notes);
    assert!(stored.is_some(), "opens as modified");
    let i = back.track_index(second).unwrap();
    assert_eq!(back.audio_route_state(i), AudioRouteState::Parked);
    assert_eq!(back.effective_input(i), EffectiveInput::Nothing);
    assert_eq!(back.audio_route_tip(i).unwrap(), "Snare Copy feeds Snare", "the helper names each output after its track");
}

#[test]
fn states_follow_the_source() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 1, "Snare");
    let i = s.track_index(snare).unwrap();
    let k = s.track_index(drums).unwrap();
    assert_eq!(s.audio_route_state(i), AudioRouteState::Connected { source: k });
    assert!(matches!(s.effective_input(i), EffectiveInput::Output { source, .. } if source == k));
    assert_eq!(s.audio_route_label(i).unwrap(), "Drums · Snare");
    assert_eq!(s.audio_route_tip(i), None, "connected and playing: no tip");
    // An inactive source: connected but silent, the label kept and the tip saying why.
    s.track_mut(drums).unwrap().inactive = true;
    assert_eq!(s.audio_route_state(i), AudioRouteState::Connected { source: k });
    assert_eq!(s.audio_route_label(i).unwrap(), "Drums · Snare");
    assert_eq!(s.audio_route_tip(i).unwrap(), "Drums is inactive");
    s.track_mut(drums).unwrap().inactive = false;
    // An emptied slot, then a different plug-in: disconnected, the field unchanged.
    s.track_mut(drums).unwrap().instrument = None;
    assert_eq!(s.audio_route_state(i), AudioRouteState::Disconnected(Unresolved::Replaced));
    s.track_mut(drums).unwrap().instrument = Some(Insert::new("clap:other"));
    assert_eq!(s.audio_route_state(i), AudioRouteState::Disconnected(Unresolved::Replaced));
    assert_eq!(s.audio_route_label(i).unwrap(), NO_INPUT);
    assert_eq!(s.audio_route_tip(i).unwrap(), "Drums no longer holds Multi Out; put it back or pick another input");
    // The same plug-in again reconnects by its key.
    s.track_mut(drums).unwrap().instrument = Some(Insert::new(PLUGIN));
    assert_eq!(s.audio_route_state(i), AudioRouteState::Connected { source: k });
    // A frozen source (a hand-edited file): inert.
    s.track_mut(drums).unwrap().freeze = Some(Frozen { source: SourceId(9), start: 0, length: 10, hash: 0, revision: 0, latency: 0 });
    assert_eq!(s.audio_route_state(i), AudioRouteState::Disconnected(Unresolved::BadSource("it is frozen")));
    assert_eq!(s.audio_route_tip(i).unwrap(), "Drums is frozen; unfreeze it to hear this output");
    s.track_mut(drums).unwrap().freeze = None;
    // The source deleted.
    s.tracks.retain(|t| t.id != drums);
    let i = s.track_index(snare).unwrap();
    assert_eq!(s.audio_route_state(i), AudioRouteState::Disconnected(Unresolved::SourceMissing));
    assert_eq!(s.audio_route_tip(i).unwrap(), "The track it took audio from was deleted");
}

/// The route graph: a connected route is an edge from the source to the receiver, which renders a
/// layer later; the receiver's kept bus (never stored, but a plan or a hand edit could hold one) is
/// not an input edge; a parked or disconnected route is no edge.
#[test]
fn a_connected_route_is_an_edge_and_the_bus_is_not() {
    let mut s = Session::default();
    let bus = s.add_bus("B", ChannelFormat::Stereo);
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 1, "Snare");
    s.track_mut(snare).unwrap().mixer.input = Route::Bus(bus);
    let (k, i) = (s.track_index(drums).unwrap(), s.track_index(snare).unwrap());
    let g = s.route_graph();
    assert!(g.edges().iter().any(|e| e.kind == EdgeKind::InstrumentOutput && e.from == RouteNode::Track(k) && e.to == RouteNode::Track(i)));
    assert!(!g.edges().iter().any(|e| e.kind == EdgeKind::Input && e.to == RouteNode::Track(i)), "the effective input is the route");
    let l = g.layering();
    assert!(l.depth[i] > l.depth[k]);
    s.track_mut(snare).unwrap().audio_from.as_mut().unwrap().parked = true;
    assert!(!s.route_graph().edges().iter().any(|e| e.kind == EdgeKind::InstrumentOutput));
}

/// The plan's lowering: a connected route reads a bus of its own of the output's width, and the
/// source lists the tap; the user's session is unchanged.
#[test]
fn the_plan_lowers_a_connected_route_onto_a_bus() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 1, "Snare");
    let parked = receiver(&mut s, drums, 2, "Hat");
    s.track_mut(parked).unwrap().audio_from.as_mut().unwrap().parked = true;
    let s = std::sync::Arc::new(s);
    let plan = s.with_output_busses();
    let id = output_bus_id(snare);
    assert!(is_output_bus(id));
    assert_eq!(plan.track(snare).unwrap().mixer.input, Route::Bus(id));
    assert_eq!(plan.track(parked).unwrap().mixer.input, Route::None);
    assert_eq!(plan.busses.iter().filter(|b| is_output_bus(b.id)).count(), 1);
    assert_eq!(plan.output_taps(plan.track_index(drums).unwrap()), vec![(key(1, "Snare", 2), id)]);
    assert!(s.busses.is_empty() && s.track(snare).unwrap().mixer.input == Route::None);
}

/// Decision 3a: a receiver copied alone is parked; copied with its source it follows the copy.
#[test]
fn copies_park_or_follow_their_source() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 1, "Snare");
    let copy = receiver(&mut s, drums, 1, "Snare 2");
    follow_copies(&mut s, &[(snare, copy)]);
    assert!(s.track(copy).unwrap().audio_from.as_ref().unwrap().parked);
    assert!(!s.track(snare).unwrap().audio_from.as_ref().unwrap().parked);
    let drums2 = source(&mut s, "Drums 2");
    let copy2 = receiver(&mut s, drums, 1, "Snare 3");
    follow_copies(&mut s, &[(drums, drums2), (snare, copy2)]);
    let a = s.track(copy2).unwrap().audio_from.clone().unwrap();
    assert_eq!((a.track, a.parked), (drums2, false));
}

/// Decisions 1.5, 5.3 to 5.5: a parked route takes no output, so it counts for none of the source's
/// refusals and notes (freeze, flatten, deactivate, Bounce in Place's note).
#[test]
fn a_parked_route_counts_for_no_refusal() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 1, "Drums Snare");
    s.track_mut(snare).unwrap().audio_from.as_mut().unwrap().parked = true;
    assert!(freeze_refusal(&s, drums).is_none());
    assert!(flatten_refusal(&s, drums).is_none());
    assert!(deactivate_refusal(&s, drums).is_none());
    assert!(bounce_note(&s, drums).is_none());
    s.track_mut(snare).unwrap().audio_from.as_mut().unwrap().parked = false;
    assert!(freeze_refusal(&s, drums).is_some() && deactivate_refusal(&s, drums).is_some(), "unparked, it counts");
}

/// A parked route whose source is not a track of this session (pasted from another session without
/// it) says so, naming no track.
#[test]
fn a_parked_route_from_elsewhere_names_no_track() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 1, "Snare");
    s.track_mut(snare).unwrap().audio_from.as_mut().unwrap().parked = true;
    let i = s.track_index(snare).unwrap();
    assert_eq!(s.audio_route_tip(i).unwrap(), "Drums · Snare is free: choose it again to take it");
    s.track_mut(snare).unwrap().audio_from.as_mut().unwrap().track = TrackId(9999);
    assert_eq!(s.audio_route_tip(i).unwrap(), "The track Snare came from is not in this session");
}

/// Decision 1.6, 5.3 to 5.5: the refusal wordings.
#[test]
fn refusals_name_the_receivers() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    assert!(freeze_refusal(&s, drums).is_none() && deactivate_refusal(&s, drums).is_none());
    receiver(&mut s, drums, 1, "Drums Snare");
    assert_eq!(freeze_refusal(&s, drums).unwrap(), "Drums can't be frozen while 1 track takes its outputs: clear their inputs first");
    receiver(&mut s, drums, 2, "Drums Hat");
    assert_eq!(freeze_refusal(&s, drums).unwrap(), "Drums can't be frozen while 2 tracks take its outputs: clear their inputs first");
    assert_eq!(flatten_refusal(&s, drums).unwrap(), "Drums can't be flattened while 2 tracks take its outputs: remove those routes first");
    assert_eq!(
        deactivate_refusal(&s, drums).unwrap(),
        "Deactivating Drums would silence Drums Snare and Drums Hat, which take its outputs: choose Mute instead"
    );
    assert_eq!(bounce_note(&s, drums).unwrap(), "Bounce in Place printed the main output; Drums also feeds 2 tracks");
    assert_eq!(folder_refusal("Drums Snare"), "Drums Snare takes an instrument output: clear its input first");
    assert_eq!(taken_refusal("Snare", "Drums Snare"), "Snare already feeds Drums Snare");
}

/// A hand-edited file whose route has no output index (or no output at all) names no output: the
/// route loads disconnected with a load note, plays nothing and takes no output, so it
/// is never connected to whatever port 0 of the plug-in is; two such routes are not a double; the
/// file is saved without the index, as it was loaded.
#[test]
fn a_route_without_an_output_index_loads_disconnected_with_a_note() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let kick = receiver(&mut s, drums, 1, "Kick");
    let other = receiver(&mut s, drums, 1, "Other");
    let mut v: serde_json::Value = serde_json::from_str(&s.to_json().unwrap()).unwrap();
    let tracks = v["tracks"].as_array_mut().unwrap();
    let kick_json = tracks.iter_mut().find(|t| t["name"] == "Kick").unwrap();
    kick_json["audio_from"]["output"].as_object_mut().unwrap().remove("index");
    let other_json = tracks.iter_mut().find(|t| t["name"] == "Other").unwrap();
    other_json["audio_from"].as_object_mut().unwrap().remove("output");
    let back = Session::from_json(&v.to_string()).unwrap();
    for (t, name) in [(kick, "Kick"), (other, "Other")] {
        let i = back.track_index(t).unwrap();
        let from = back.track(t).unwrap().audio_from.as_ref().unwrap();
        assert!(!from.output.has_index() && !from.parked, "{name}: loaded without an index, not parked as a double");
        assert_eq!(back.audio_route_state(i), AudioRouteState::Disconnected(Unresolved::NoOutput), "{name}");
        assert_eq!(back.effective_input(i), EffectiveInput::Nothing, "{name}");
        assert_eq!(back.audio_route_tip(i).unwrap(), "The session file names no output of Drums", "{name}");
        assert!(back.load_notes.contains(&format!("{name} has no input: The session file names no output of Drums.")), "{:?}", back.load_notes);
    }
    assert_eq!(output_name(&back.track(other).unwrap().audio_from.as_ref().unwrap().output), "no output");
    assert_eq!(receivers(&back, drums).count(), 2, "still the source's receivers for the refusals");
    assert!(back.output_taker(drums, SourceSlot::Instrument, &key(1, "Kick", 2)).is_none(), "it takes no output");
    let saved: serde_json::Value = serde_json::from_str(&back.to_json().unwrap()).unwrap();
    let kick_saved = saved["tracks"].as_array().unwrap().iter().find(|t| t["name"] == "Kick").unwrap();
    assert!(kick_saved["audio_from"]["output"].get("index").is_none(), "saved without the index: {kick_saved}");
}

/// Decision 4.1 (M3): the outputs a host keeps active are every connected route naming the source,
/// whatever the receiving track's state (muted, inactive, frozen); a parked route, a route of
/// another source and a disconnected one (the slot holds another plug-in) activate nothing.
#[test]
fn the_routed_outputs_follow_the_routes_not_the_receivers_state() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let other = source(&mut s, "Keys");
    let snare = receiver(&mut s, drums, 1, "Snare");
    let hat = receiver(&mut s, drums, 2, "Hat");
    let tom = receiver(&mut s, drums, 3, "Tom");
    receiver(&mut s, other, 4, "Pad");
    let parked = receiver(&mut s, drums, 5, "Parked");
    s.track_mut(parked).unwrap().audio_from.as_mut().unwrap().parked = true;
    s.track_mut(snare).unwrap().mixer.mute = true;
    s.track_mut(hat).unwrap().inactive = true;
    s.track_mut(tom).unwrap().freeze = Some(Frozen { source: SourceId(9), start: 0, length: 10, hash: 0, revision: 0, latency: 0 });
    let at = |s: &Session, id| s.track_index(id).unwrap();
    assert_eq!(s.routed_outputs(at(&s, drums)), vec![1, 2, 3]);
    assert_eq!(s.routed_outputs(at(&s, other)), vec![4]);
    // As a plan's session lowers a frozen receiver (an audio track of its render): still routed.
    let mut plan = s.clone();
    plan.track_mut(tom).unwrap().kind = TrackKind::Audio;
    assert_eq!(plan.routed_outputs(at(&plan, drums)), vec![1, 2, 3], "a frozen receiver keeps its output routed");
    plan.track_mut(tom).unwrap().freeze = None;
    assert_eq!(plan.routed_outputs(at(&plan, drums)), vec![1, 2], "an audio track that is not frozen takes nothing");
    s.track_mut(drums).unwrap().instrument = Some(Insert::new("vst3:another"));
    assert!(s.routed_outputs(at(&s, drums)).is_empty(), "a replaced plug-in disconnects its routes");
}

/// Decision 1.1 (M3): a VST3 output is keyed by its bus index alone (no `id` written), resolves by
/// index after a save and load, and activates its bus; a route saved with a CLAP instrument names
/// that plug-in, so the same slot holding a VST3 instrument disconnects it (decision 3) and it
/// activates nothing there, whatever its output index.
#[test]
fn a_vst3_output_is_keyed_by_index_and_a_clap_route_does_not_resolve_to_a_vst3_instrument() {
    const VST3: &str = "vst3:0123456789ABCDEF0123456789ABCDEF";
    let mut s = Session::default();
    let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
    s.track_mut(drums).unwrap().instrument = Some(Insert::new(VST3));
    let snare = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Drums Snare"));
    let key = OutputKey { index: 1, id: None, name: "Snare".into(), channels: 1 };
    s.track_mut(snare).unwrap().audio_from =
        Some(AudioFrom { track: drums, slot: SourceSlot::Instrument, plugin: VST3.into(), plugin_name: String::new(), output: key, parked: false });
    let text = s.to_json().unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let output = &v["tracks"][1]["audio_from"]["output"];
    assert!(output.get("id").is_none(), "no id written for a VST3 bus: {output}");
    let back = Session::from_json(&text).unwrap();
    let at = back.track_index(drums).unwrap();
    assert_eq!(back.routed_outputs(at), vec![1], "resolved by its index");
    let mut clap = back.clone();
    let from = clap.track_mut(snare).unwrap().audio_from.as_mut().unwrap();
    from.plugin = PLUGIN.into();
    from.output.id = Some(101);
    let i = clap.track_index(snare).unwrap();
    assert_eq!(clap.audio_route_state(i), AudioRouteState::Disconnected(Unresolved::Replaced));
    assert!(clap.routed_outputs(at).is_empty(), "a CLAP route activates nothing on the VST3 instrument");
}

/// #838: a replaced instrument is named by the display name its route saved (the name its card
/// showed), with the next step, in the tip and in the load note; never by its identifier.
#[test]
fn a_replaced_instrument_is_named_by_the_display_name_its_route_saved() {
    const VST3: &str = "vst3:4E545356614262346174746572792034";
    let mut s = Session::default();
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Inst 1"));
    s.track_mut(inst).unwrap().instrument = Some(Insert::new(VST3));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Inst 1 Snare"));
    s.track_mut(aux).unwrap().audio_from = Some(AudioFrom {
        track: inst,
        slot: SourceSlot::Instrument,
        plugin: VST3.into(),
        plugin_name: "Drum Machine".into(),
        output: OutputKey { index: 1, id: None, name: "Snare".into(), channels: 2 },
        parked: false,
    });
    s.track_mut(inst).unwrap().instrument = Some(Insert::new("vst3:0123456789ABCDEF0123456789ABCDEF"));
    let i = s.track_index(aux).unwrap();
    assert_eq!(s.audio_route_tip(i).unwrap(), "Inst 1 no longer holds Drum Machine; put it back or pick another input");
    // The saved name survives a save and load, and the load note says the same.
    let back = Session::from_json(&s.to_json().unwrap()).unwrap();
    assert_eq!(back.track(aux).unwrap().audio_from.as_ref().unwrap().plugin_name, "Drum Machine");
    let notes = audio_route_load_notes(&back);
    assert_eq!(notes, vec!["Inst 1 Snare has no input: Inst 1 no longer holds Drum Machine; put it back or pick another input.".to_string()]);
    assert!(!notes[0].contains("4E5453"), "never the identifier: {notes:?}");
}

/// #838, no migration: a route saved before routes kept the name (no `plugin_name` in the file)
/// says it in words; a route without a name writes none.
#[test]
fn a_route_saved_without_a_name_says_it_in_words() {
    const VST3: &str = "vst3:4E545356614262346174746572792034";
    let mut s = Session::default();
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Inst 1"));
    s.track_mut(inst).unwrap().instrument = Some(Insert::new(VST3));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Inst 1 Snare"));
    s.track_mut(aux).unwrap().audio_from = Some(AudioFrom {
        track: inst,
        slot: SourceSlot::Instrument,
        plugin: VST3.into(),
        plugin_name: String::new(),
        output: OutputKey { index: 1, id: None, name: "Snare".into(), channels: 2 },
        parked: false,
    });
    let text = s.to_json().unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(v["tracks"][1]["audio_from"].get("plugin_name").is_none(), "no name, none written: {}", v["tracks"][1]["audio_from"]);
    let mut back = Session::from_json(&text).unwrap();
    back.track_mut(inst).unwrap().instrument = None;
    let i = back.track_index(aux).unwrap();
    let tip = back.audio_route_tip(i).unwrap();
    assert_eq!(tip, "Inst 1 no longer holds the instrument this output came from; pick another input");
    assert!(!tip.contains("4E5453"), "{tip}");
}

/// #838: a CLAP route is never named by its id (the old wording printed what followed "clap:").
#[test]
fn a_clap_route_is_never_named_by_its_id() {
    let mut s = Session::default();
    let drums = source(&mut s, "Drums");
    let snare = receiver(&mut s, drums, 2, "Snare");
    s.track_mut(snare).unwrap().audio_from.as_mut().unwrap().plugin_name = String::new();
    s.track_mut(drums).unwrap().instrument = Some(Insert::new("clap:other"));
    let i = s.track_index(snare).unwrap();
    let tip = s.audio_route_tip(i).unwrap();
    assert_eq!(tip, "Drums no longer holds the instrument this output came from; pick another input");
    assert!(!tip.contains("org.soundcraft"), "{tip}");
    s.track_mut(snare).unwrap().audio_from.as_mut().unwrap().plugin_name = PLUGIN_NAME.into();
    assert_eq!(s.audio_route_tip(i).unwrap(), "Drums no longer holds Multi Out; put it back or pick another input");
}
