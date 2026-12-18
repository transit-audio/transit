//! An External Instrument's return whose round trip `T` never became known (an input on another
//! device than the output: no duplex read position) is placed as today, without the instrument's
//! latency, and the musician is told on the take (ADR 0073 amendment 2026-12-16; not only the log).
//! Driven through the host's own functions with no recorder (so no `T`), as Stop calls them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::ExternalReturn;
use crate::{Services, StudioApp};
use serde_json::json;
use transit_engine::Engine;
use transit_engine::io::{Recording, Take};
use transit_engine::take_placement::{Reference, ResolvedPlacement};
use transit_model::{PassId, TrackId};

fn app_with_take() -> (StudioApp, TrackId, Recording) {
    let mut engine = Engine::default();
    let take = TrackId(engine.execute("track.new", &json!({"name": "Take", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap());
    let app = StudioApp::new(engine, None, Services::default());
    let mut t = Take::new(take, std::path::PathBuf::from("Take_01.wav"), 2);
    t.placement = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: None });
    let plan = Recording { takes: vec![t], pass_id: Some(PassId::from_bits(73)), ..Recording::new(48_000) };
    (app, take, plan)
}

/// A clip of the take on its track, as Stop placed it.
fn placed_clip(app: &mut StudioApp, track: TrackId) -> Vec<transit_model::ClipId> {
    let id = transit_model::ClipId(7_301);
    let clip = transit_model::Clip::audio(id, "Take_01", transit_model::SourceId(1), 0, 0, 480);
    app.engine.session_mut().track_mut(track).unwrap().playlists[0].clips.push(clip);
    vec![id]
}

fn latency_events(app: &StudioApp) -> Vec<(String, String)> {
    app.engine
        .notices()
        .events()
        .filter(|e| e.class.id == transit_engine::recording_notice::LATENCY_NOT_APPLIED.id)
        .map(|e| {
            let subject = match &e.subject {
                transit_engine::notice::Subject::Track { name, .. } => name.clone(),
                other => format!("{other:?}"),
            };
            (subject, e.reason.clone())
        })
        .collect()
}

/// At Stop with `T` unknown the return's shift is written as 0 (today's placement) and one notice
/// on "Take" says why, naming the instrument; no estimate is claimed (the figure placed nothing).
/// Controls: while recording (`finished` false) nothing is written and nothing said; a return whose
/// shift was latched says nothing of it.
#[test]
fn a_return_without_a_round_trip_is_placed_as_today_and_said_on_the_take() {
    let (mut app, take, mut plan) = app_with_take();
    app.external_return =
        vec![ExternalReturn { track: take, instrument: "Synth".into(), latency: 1_094, estimated: Some("set by hand".into()), unshifted: false }];
    assert!(!app.latch_external_returns(&mut plan, false), "while recording: nothing until T is known");
    assert_eq!(plan.takes[0].placement.unwrap().shift, None);
    assert!(app.latch_external_returns(&mut plan, true), "at Stop: written");
    assert_eq!(plan.takes[0].placement.unwrap().shift, Some(0), "today's placement");
    let placed = placed_clip(&mut app, take);
    let notes = app.external_return_notes(&plan, &placed);
    assert!(notes.is_empty(), "no estimate claimed for a take the figure did not place: {notes:?}");
    let said = super::separate_device_note("Synth");
    assert!(said.contains("different devices") && said.contains("Synth"), "{said}");
    assert_eq!(latency_events(&app), vec![("Take".to_string(), said)], "one notice on the take");

    let (mut app, take, mut plan) = app_with_take();
    app.external_return = vec![ExternalReturn { track: take, instrument: "Synth".into(), latency: 1_094, estimated: None, unshifted: false }];
    plan.takes[0].placement = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: Some(1_094) });
    assert!(!app.latch_external_returns(&mut plan, true), "a latched shift is never rewritten");
    let placed = placed_clip(&mut app, take);
    let _ = app.external_return_notes(&plan, &placed);
    assert!(latency_events(&app).is_empty(), "a return placed by its latency says nothing of it");
}

/// The review's cancellation case: a pass stopped during its count-in, with no mapped start and no
/// audio file, placed nothing: its return is written 0 at Stop and nothing is said of a take that
/// does not exist. Control: the same Stop with the take's clip placed says it (above).
#[test]
fn a_return_stopped_before_anything_was_recorded_says_nothing_of_a_separate_device() {
    let (mut app, take, mut plan) = app_with_take();
    app.external_return = vec![ExternalReturn { track: take, instrument: "Synth".into(), latency: 1_094, estimated: None, unshifted: false }];
    assert!(app.latch_external_returns(&mut plan, true), "at Stop: written");
    let _ = app.external_return_notes(&plan, &[]);
    assert!(latency_events(&app).is_empty(), "no take placed: nothing said");
}

/// The figure's source travels with the latched shift (ADR 0073 amendment 2026-12-16, section 7):
/// a manual figure's take carries "Synth's latency set by hand" in the plan, and the pass says the
/// sentence recovery says from it.
#[test]
fn a_latched_return_carries_its_figures_source_in_the_plan() {
    let (mut app, take, mut plan) = app_with_take();
    app.external_return =
        vec![ExternalReturn { track: take, instrument: "Synth".into(), latency: 1_094, estimated: Some("set by hand".into()), unshifted: false }];
    plan.takes[0].placement = Some(ResolvedPlacement { reference: Some(Reference::Sent), shift: None });
    app.test_round_trip = Some(Some((0, true)));
    assert!(app.latch_external_returns(&mut plan, false), "latched once T is known");
    assert_eq!(plan.takes[0].placement.unwrap().shift, Some(1_094));
    assert_eq!(plan.takes[0].estimated.as_deref(), Some("Synth's latency set by hand"));
    let placed = placed_clip(&mut app, take);
    assert_eq!(app.external_return_notes(&plan, &placed), vec!["Timing estimated on Take: placed by Synth's latency set by hand".to_string()]);
}
