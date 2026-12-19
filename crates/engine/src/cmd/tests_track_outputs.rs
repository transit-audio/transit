//! ADR 0068 installment M1, engine commands: `track.input` with `from`, `track.new_from_output` and
//! `track.new_from_outputs`, every refusal with its message (decision 1.6, 1.7, 5.3 to 5.5), the
//! invariant and its undo sequences as revision 5 gives them (1.3), deletion and undo reconnecting
//! (3), duplication and import (3a), and the inspection reply (1.7).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;
use crate::EngineError;
use serde_json::json;
use transit_dsp::OutputDesc;
use transit_model::{AudioRouteState, ChannelFormat, Insert, Route, Session, TrackId, TrackKind};

const PLUGIN: &str = "clap:org.soundcraft.test.multi-out";

fn outputs() -> Vec<OutputDesc> {
    [(1, "Snare", 1), (2, "Hat", 2), (3, "Tom", 2)]
        .into_iter()
        .map(|(index, name, channels)| OutputDesc { index, id: Some(index + 1), name: name.into(), channels })
        .collect()
}

/// Drums (the multi-output instrument, its outputs reported), a bus B read by an aux "Return".
fn engine() -> (Engine, TrackId, TrackId, transit_model::BusId) {
    let mut s = Session::default();
    let drums = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
    s.track_mut(drums).unwrap().instrument = Some(Insert::new(PLUGIN));
    let b = s.add_bus("B", ChannelFormat::Stereo);
    let ret = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    s.track_mut(ret).unwrap().mixer.input = Route::Bus(b);
    let mut e = Engine::new(s);
    e.set_plugin_outputs(drums, PLUGIN, "Multi Out", outputs());
    (e, drums, ret, b)
}

fn refused(e: &mut Engine, id: &str, p: Value, message: &str) {
    let before = e.session().to_json().unwrap();
    let pushes = e.undo_pushes();
    match e.execute(id, &p) {
        Err(EngineError::BadParams(_, m)) => assert_eq!(m, message, "{p}"),
        other => panic!("{id} {p}: expected a refusal, got {other:?}"),
    }
    assert_eq!(e.session().to_json().unwrap(), before, "{id} {p} changed the session");
    assert_eq!(e.undo_pushes(), pushes);
}

fn take(e: &mut Engine, receiver: TrackId, source: TrackId, output: u64) -> Value {
    e.execute("track.input", &json!({"track": receiver.0, "from": {"track": source.0, "output": output}})).unwrap()
}

fn state(e: &Engine, t: TrackId) -> AudioRouteState {
    e.session().audio_route_state(e.session().track_index(t).unwrap())
}

/// Decision 1.6's reply names the source in full; the assignment clears `mixer.input` (1.3).
#[test]
fn taking_an_output_names_the_source_and_clears_the_bus() {
    let (mut e, drums, ret, _) = engine();
    let r = take(&mut e, ret, drums, 2);
    assert_eq!(r["from"]["track"], json!(drums.0));
    assert_eq!(r["from"]["track_name"], json!("Drums"));
    assert_eq!(r["from"]["slot"], json!("instrument"));
    assert_eq!(r["from"]["output"], json!(2));
    assert_eq!(r["from"]["name"], json!("Snare"));
    let t = e.session().track(ret).unwrap();
    assert_eq!(t.mixer.input, Route::None);
    assert!(matches!(state(&e, ret), AudioRouteState::Connected { .. }));
    // `slot: "instrument"` is the default and is accepted.
    e.execute("track.input", &json!({"track": ret.0, "from": {"track": drums.0, "slot": "instrument", "output": "Hat"}})).unwrap();
    assert_eq!(e.session().track(ret).unwrap().audio_from.as_ref().unwrap().output.index, 2);
    let info = crate::inspect::track(&e, ret).unwrap();
    assert_eq!(info["input_label"], json!("Drums · Hat"));
    assert_eq!(info["from"]["output"], json!(3));
}

/// Revision 5's undo sequences: B, then the output, then Undo gives B back with the route cleared;
/// B, then the output, then a clear, then Undo gives the output back with `mixer.input` `None`, and
/// a second Undo gives B. A bus input given later clears the route.
#[test]
fn undo_restores_the_whole_previous_snapshot() {
    let (mut e, drums, ret, b) = engine();
    take(&mut e, ret, drums, 2);
    assert!(e.undo());
    let t = e.session().track(ret).unwrap();
    assert_eq!((t.mixer.input.clone(), t.audio_from.is_none()), (Route::Bus(b), true));

    take(&mut e, ret, drums, 2);
    e.execute("track.input", &json!({"track": ret.0, "from": null})).unwrap();
    let t = e.session().track(ret).unwrap();
    assert_eq!((t.mixer.input.clone(), t.audio_from.is_none()), (Route::None, true), "clearing leaves no input");
    assert!(e.undo());
    let t = e.session().track(ret).unwrap();
    assert_eq!((t.mixer.input.clone(), t.audio_from.is_some()), (Route::None, true));
    assert!(e.undo());
    let t = e.session().track(ret).unwrap();
    assert_eq!((t.mixer.input.clone(), t.audio_from.is_none()), (Route::Bus(b), true));

    take(&mut e, ret, drums, 2);
    e.execute("track.input", &json!({"tracks": [ret.0], "input": "B"})).unwrap();
    let t = e.session().track(ret).unwrap();
    assert_eq!((t.mixer.input.clone(), t.audio_from.is_none()), (Route::Bus(b), true), "a bus input clears the route");
}

/// Every refusal of decision 1.6, before any change, with its message.
#[test]
fn refusals_come_before_any_change_with_their_reason() {
    let (mut e, drums, ret, _) = engine();
    let audio = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let p = |r: TrackId, src: TrackId, output: Value| json!({"track": r.0, "from": {"track": src.0, "output": output}});
    refused(&mut e, "track.input", p(audio, drums, json!(2)), "Vox cannot take an instrument output: it is not an aux track");
    refused(&mut e, "track.input", p(ret, drums, json!(9)), "Drums has no output 9");
    refused(&mut e, "track.input", p(ret, drums, json!(65)), "transit takes the first 64 outputs of a plug-in");
    refused(&mut e, "track.input", p(ret, audio, json!(2)), "Vox has no extra outputs: it is not an instrument track");
    // An instrument whose plug-in declares no extra output (nothing reported for it).
    let synth = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Synth"));
    refused(&mut e, "track.input", p(ret, synth, json!(2)), "Synth has no extra outputs: its instrument declares one output");
    // A frozen source, a rack and an External Instrument.
    let mut frozen = e.session().clone();
    frozen.track_mut(drums).unwrap().freeze =
        Some(transit_model::Frozen { source: transit_model::SourceId(9), start: 0, length: 1, hash: 0, revision: 0, latency: 0 });
    let mut fe = Engine::new(frozen);
    fe.set_plugin_outputs(drums, PLUGIN, "Multi Out", outputs());
    refused(&mut fe, "track.input", p(ret, drums, json!(2)), "Drums has no extra outputs: it is frozen");
    let mut ext = e.session().clone();
    ext.track_mut(drums).unwrap().instrument = Some(Insert::external("In 1-2"));
    let mut xe = Engine::new(ext);
    refused(&mut xe, "track.input", p(ret, drums, json!(2)), "Drums has no extra outputs: it holds an External Instrument");
    // An output already taken.
    let other = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drums Snare"));
    take(&mut e, other, drums, 2);
    refused(&mut e, "track.input", p(ret, drums, json!(2)), "Snare already feeds Drums Snare");
    refused(&mut e, "track.new_from_output", json!({"track": drums.0, "output": 2}), "Snare already feeds Drums Snare");
    refused(
        &mut e,
        "track.input",
        json!({"track": ret.0, "from": {"track": drums.0, "slot": "insert", "output": 2}}),
        "`slot` must be \"instrument\"",
    );
}

/// Decision 7: the new receiving track is an aux after the source and its receiving tracks in output
/// order, named "<source> <output>", the source's color, the output's width, not grouped.
#[test]
fn new_tracks_from_outputs_are_placed_named_and_shaped() {
    let (mut e, drums, _, _) = engine();
    let hat = e.execute("track.new_from_output", &json!({"track": drums.0, "output": 3})).unwrap()["track"].as_u64().unwrap();
    let snare = e.execute("track.new_from_output", &json!({"track": drums.0, "output": "Snare"})).unwrap()["track"].as_u64().unwrap();
    let s = e.session();
    let at = |id: u64| s.track_index(TrackId(id)).unwrap();
    let d = s.track_index(drums).unwrap();
    assert_eq!((at(snare), at(hat)), (d + 1, d + 2), "after the source, in output order");
    let t = s.track(TrackId(snare)).unwrap();
    assert_eq!((t.name.as_str(), t.kind, t.format, t.color), ("Drums Snare", TrackKind::Aux, ChannelFormat::Mono, s.track(drums).unwrap().color));
    assert_eq!(t.mixer.input, Route::None);
    assert!(s.groups.iter().all(|g| !g.members.contains(&TrackId(snare))), "not grouped");
    let all = e.execute("track.new_from_outputs", &json!({"track": drums.0})).unwrap();
    assert_eq!(all["tracks"].as_array().unwrap().len(), 1, "only the Tom output was free");
    refused(&mut e, "track.new_from_outputs", json!({"track": drums.0}), "every output of Drums already feeds a track");
}

/// Decision 3: deleting the source disconnects its receiving track; undo reconnects it.
#[test]
fn deleting_the_source_disconnects_and_undo_reconnects() {
    let (mut e, drums, ret, _) = engine();
    take(&mut e, ret, drums, 2);
    e.execute("track.delete", &json!({"tracks": [drums.0]})).unwrap();
    assert_eq!(state(&e, ret), AudioRouteState::Disconnected(transit_model::audio_from::Unresolved::SourceMissing));
    assert!(e.session().track(ret).unwrap().audio_from.is_some(), "the field is kept");
    assert!(e.undo());
    assert!(matches!(state(&e, ret), AudioRouteState::Connected { .. }));
}

/// Decisions 5.3, 5.4, 1.7: a source's freeze and flatten, and a receiving track's conversion to a
/// folder, are refused with their messages.
#[test]
fn freeze_flatten_and_folder_conversion_are_refused() {
    let (mut e, drums, ret, _) = engine();
    take(&mut e, ret, drums, 2);
    let hat = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drums Hat"));
    take(&mut e, hat, drums, 3);
    refused(&mut e, "track.freeze", json!({"tracks": [drums.0]}), "Drums can't be frozen while 2 tracks take its outputs: clear their inputs first");
    refused(
        &mut e,
        "track.flatten",
        json!({"tracks": [drums.0]}),
        "Drums can't be flattened while 2 tracks take its outputs: remove those routes first",
    );
    refused(&mut e, "track.convert_aux_to_folder", json!({"tracks": [ret.0]}), "Return takes an instrument output: clear its input first");
}

/// Decision 5.5: Bounce in Place's and Commit's deactivating source options are refused for a source
/// whose outputs are taken, before anything renders, naming the receiving tracks, on all three
/// commands and on `io::commit_track`.
#[test]
fn deactivating_bounce_options_are_refused_for_a_source() {
    let (mut e, drums, ret, _) = engine();
    take(&mut e, ret, drums, 2);
    let hat = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drums Hat"));
    take(&mut e, hat, drums, 3);
    let cid = e.session_mut().new_clip_id();
    let seq = transit_midi::Sequence::default();
    e.session_mut().track_mut(drums).unwrap().playlist_mut().unwrap().clips.push(transit_model::Clip::midi(cid, "beat", 0, 48_000, seq));
    let msg = "Deactivating Drums would silence Return and Drums Hat, which take its outputs: choose Mute instead";
    for source in ["mute_deactivate", "hide"] {
        refused(&mut e, "track.bounce", json!({"tracks": [drums.0], "source": source}), msg);
        refused(&mut e, "track.commit", json!({"tracks": [drums.0], "source": source}), msg);
        refused(&mut e, "clip.bounce", json!({"clips": [cid.0], "source": source}), msg);
    }
    let before = e.session().to_json().unwrap();
    match crate::io::commit_track(&mut e, drums) {
        Err(EngineError::BadParams(_, m)) => assert_eq!(m, msg),
        other => panic!("expected the refusal, got {other:?}"),
    }
    assert_eq!(e.session().to_json().unwrap(), before);
}

/// Decision 5.5 with a selection: a plain track ahead of the source in the same Commit or Bounce in
/// Place with a deactivating option. The whole command is refused, the plain track is not printed
/// or deactivated, and the receiving track keeps its input and its route. The plain track alone
/// prints, so the source is the only reason for the refusal.
#[test]
fn a_selection_holding_a_source_is_refused_whole_and_the_receiver_keeps_its_input() {
    let (mut e, drums, ret, _) = engine();
    take(&mut e, ret, drums, 2);
    let bass = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Bass"));
    // Bass first in the track order, so every form reaches it before Drums.
    let at = e.session().track_index(bass).unwrap();
    let tr = e.session_mut().tracks.remove(at);
    e.session_mut().tracks.insert(0, tr);
    let mut clips = Vec::new();
    for t in [bass, drums] {
        let cid = e.session_mut().new_clip_id();
        let clip = transit_model::Clip::midi(cid, "beat", 0, 48_000, transit_midi::Sequence::default());
        e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
        clips.push(cid.0);
    }
    let msg = "Deactivating Drums would silence Return, which takes its outputs: choose Mute instead";
    for source in ["mute_deactivate", "hide"] {
        refused(&mut e, "track.commit", json!({"tracks": [bass.0, drums.0], "source": source}), msg);
        refused(&mut e, "track.bounce", json!({"tracks": [bass.0, drums.0], "source": source}), msg);
        refused(&mut e, "clip.bounce", json!({"clips": clips, "source": source}), msg);
        assert!(matches!(state(&e, ret), AudioRouteState::Connected { .. }), "{source}: the receiver keeps its input");
        assert!(!e.session().track(bass).unwrap().inactive, "{source}: Bass untouched");
    }
    let r = e.execute("track.commit", &json!({"tracks": [bass.0], "source": "mute_deactivate"})).unwrap();
    assert_eq!(r["tracks"].as_array().map(Vec::len), Some(1), "Bass alone prints");
    assert!(e.session().track(bass).unwrap().inactive);
}

/// Decision 5.5: Bounce in Place's note for a source whose outputs are taken follows the zone notice
/// in the reply (ADR 0052 decision 10), one note per printed source; a parked route counts for none.
#[test]
fn the_bounce_note_follows_the_zone_notice() {
    use crate::cmd::clip_bounce::{ZONE_LEFT_OUT_NOTICE, bounce_notice};
    let (mut e, drums, ret, _) = engine();
    assert_eq!(bounce_notice(None, &[]), None);
    take(&mut e, ret, drums, 2);
    let note = transit_model::audio_from::bounce_note(e.session(), drums).unwrap();
    assert_eq!(note, "Bounce in Place printed the main output; Drums also feeds 1 track");
    assert_eq!(bounce_notice(Some(ZONE_LEFT_OUT_NOTICE), std::slice::from_ref(&note)), Some(format!("{ZONE_LEFT_OUT_NOTICE} {note}")));
    assert_eq!(bounce_notice(None, std::slice::from_ref(&note)), Some(note));
    e.session_mut().track_mut(ret).unwrap().audio_from.as_mut().unwrap().parked = true;
    assert_eq!(transit_model::audio_from::bounce_note(e.session(), drums), None);
}

/// The demo's key (ADR 0015 with decision 1.3): a receiving track is an aux, so it can key the
/// built-in Compressor on an FX channel (an aux reading a bus), post- or pre-fader, in one undo step.
#[test]
fn a_receiving_track_keys_a_compressor_on_an_fx_channel() {
    use transit_model::{KeyFrom, KeySource, Tap};
    let (mut e, drums, kick, b) = engine();
    take(&mut e, kick, drums, 2);
    let comp = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Bass Comp"));
    e.session_mut().track_mut(comp).unwrap().mixer.input = Route::Bus(b);
    e.execute("mix.insert", &json!({"track": comp.0, "slot": 0, "plugin": "compressor"})).unwrap();
    let key = |e: &Engine| e.session().track(comp).unwrap().mixer.inserts[0].as_ref().unwrap().key;
    for (tap, want) in [("post", Tap::Post), ("pre", Tap::Pre)] {
        let steps = e.undo_history().len();
        e.execute("mix.insert_key", &json!({"track": comp.0, "slot": 0, "from": {"track": kick.0}, "tap": tap})).unwrap();
        assert_eq!(key(&e), Some(KeySource { from: KeyFrom::Track(kick), tap: want }), "{tap}");
        assert_eq!(e.undo_history().len(), steps + 1, "one undo step");
    }
}

/// Decision 3a: a receiving track duplicated alone is parked (the original keeps its route); a
/// source duplicated alone gets no receivers; a source and its receivers duplicated together form
/// their own set; undo removes the copies.
#[test]
fn duplicates_park_or_form_their_own_set() {
    let (mut e, drums, ret, _) = engine();
    take(&mut e, ret, drums, 2);
    let dup = e.execute("track.duplicate", &json!({"tracks": [ret.0]})).unwrap()["tracks"][0].as_u64().map(TrackId).unwrap();
    assert_eq!(state(&e, dup), AudioRouteState::Parked);
    assert!(matches!(state(&e, ret), AudioRouteState::Connected { .. }));
    let i = e.session().track_index(dup).unwrap();
    assert_eq!(e.session().audio_route_label(i).unwrap(), "No input");
    assert_eq!(e.session().audio_route_tip(i).unwrap(), "Snare feeds Return");
    assert!(e.undo());
    assert!(e.session().track(dup).is_none());
    let copies = e.execute("track.duplicate", &json!({"tracks": [drums.0, ret.0]})).unwrap()["tracks"].clone();
    let (d2, r2) = (TrackId(copies[0].as_u64().unwrap()), TrackId(copies[1].as_u64().unwrap()));
    let a = e.session().track(r2).unwrap().audio_from.clone().unwrap();
    assert_eq!((a.track, a.parked), (d2, false), "the copy follows the copied source");
    assert_eq!(e.session().track(ret).unwrap().audio_from.as_ref().unwrap().track, drums, "the original keeps its source");
    let alone = e.execute("track.duplicate", &json!({"tracks": [drums.0]})).unwrap()["tracks"][0].as_u64().map(TrackId).unwrap();
    assert_eq!(transit_model::audio_from::receivers(e.session(), alone).count(), 0, "a source copied alone has no receivers");
}

/// Decision 3a.4: a receiving track imported without its source is parked, even beside a track of
/// its source's name; imported with it, it follows the copy.
#[test]
fn an_imported_receiver_follows_its_source_or_is_parked() {
    let dir = transit_test_support::TestDir::new("audio-route-import");
    std::fs::create_dir_all(&dir).unwrap();
    let (donor_engine, drums, ret, _) = engine();
    let mut donor_engine = donor_engine;
    take(&mut donor_engine, ret, drums, 2);
    let path = dir.join("donor.transit");
    std::fs::write(&path, donor_engine.session().to_json().unwrap()).unwrap();
    let mut s = Session::default();
    s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Drums"));
    let mut e = Engine::new(s);
    let p = path.to_string_lossy().into_owned();
    e.execute("file.import_session_data", &json!({"path": p, "tracks": ["Return"]})).unwrap();
    let r = e.session().tracks.iter().find(|t| t.name.starts_with("Return")).unwrap().id;
    assert_eq!(state(&e, r), AudioRouteState::Parked, "its source did not come along");
    e.execute("file.import_session_data", &json!({"path": p, "tracks": ["Drums", "Return"]})).unwrap();
    let pasted: Vec<&transit_model::Track> = e.session().tracks.iter().filter(|t| t.name.starts_with("Return")).collect();
    let last = pasted.last().unwrap();
    let a = last.audio_from.as_ref().unwrap();
    assert!(!a.parked);
    assert!(e.session().track(a.track).unwrap().name.starts_with("Drums") && a.track != e.session().tracks[0].id);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Decision 3a.4 with ADR 0065's import rule: a receiving track imported without its source names
/// no track here, even when the donor's source id is the id of an unrelated track in this session,
/// so its tip never names that track.
#[test]
fn an_imported_parked_receiver_names_no_track_here() {
    let dir = transit_test_support::TestDir::new("audio-route-import-id");
    std::fs::create_dir_all(&dir).unwrap();
    let (mut donor, drums, ret, _) = engine();
    take(&mut donor, ret, drums, 2);
    let path = dir.join("donor.transit");
    std::fs::write(&path, donor.session().to_json().unwrap()).unwrap();
    let mut s = Session::default();
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    s.track_mut(keys).unwrap().instrument = Some(Insert::new(PLUGIN));
    assert_eq!(keys, drums, "the donor's source id is an unrelated track's id here");
    let mut e = Engine::new(s);
    e.execute("file.import_session_data", &json!({"path": path.to_string_lossy(), "tracks": ["Return"]})).unwrap();
    let r = e.session().tracks.iter().find(|t| t.name.starts_with("Return")).unwrap().id;
    assert_eq!(state(&e, r), AudioRouteState::Parked);
    let a = e.session().track(r).unwrap().audio_from.clone().unwrap();
    assert!(a.source().is_some_and(|id| e.session().track(id).is_none()), "names no track here: {a:?}");
    let tip = e.session().audio_route_tip(e.session().track_index(r).unwrap()).unwrap();
    assert_eq!(tip, "The track Snare came from is not in this session");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #838: a route made from the table saves the display name the host reported with the outputs,
/// by `track.input` and by `track.new_from_output(s)`, so a replaced instrument is named by it.
#[test]
fn a_route_saves_the_name_the_host_reported() {
    let (mut e, drums, ret, _) = engine();
    take(&mut e, ret, drums, 2);
    let made = e.execute("track.new_from_output", &json!({"track": drums.0, "output": 3})).unwrap()["track"].as_u64().unwrap();
    for id in [ret, TrackId(made)] {
        assert_eq!(e.session().track(id).unwrap().audio_from.as_ref().unwrap().plugin_name, "Multi Out");
    }
    e.session_mut().track_mut(drums).unwrap().instrument = Some(Insert::new("clap:other"));
    let tip = e.session().audio_route_tip(e.session().track_index(ret).unwrap()).unwrap();
    assert_eq!(tip, "Drums no longer holds Multi Out; put it back or pick another input");
}
