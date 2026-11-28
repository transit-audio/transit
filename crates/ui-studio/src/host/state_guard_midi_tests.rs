//! ADR 0064 HM3 with issue #574's protection: a hosted MIDI effect stage's opaque state is
//! treated as a hosted insert's. Removing or replacing the stage, an undo or redo that takes it
//! away, and an Undo History jump capture its live state before its instance is dropped, and the
//! jump carries the captured state through its intermediate snapshots. Each case starts from a
//! stage whose live state changed after its last capture (the stored one is stale).

use super::round2::add_fake;
use super::*;

/// The MIDI effect stage's slot key in the player.
fn stage_key() -> usize {
    transit_mix::midi_fx_slot(0).unwrap()
}

/// Adds the fake as a hosted MIDI effect stage of the rig's instrument track as one undo step,
/// waits for its instance, captures the states (the stage stores "factory") and returns its live
/// state.
fn add_stage(r: &mut Rig) -> Arc<Live> {
    let t = r.t;
    let n = r.made.count() + 1;
    let before = r.app.engine.session_arc();
    r.app.engine.session_mut().track_mut(t).unwrap().midi_effects.push(transit_model::MidiEffectSlot::new(ID));
    r.app.engine.push_undo("MIDI Effect", before);
    let key = stage_key();
    r.wait_made(n, |app| app.player.as_ref().unwrap().live_name(t, key).is_some() && app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
    let (_, live) = r.made.last();
    r.app.capture_plugin_states().unwrap();
    r.wait_made(n, |app| app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
    assert_eq!(stored_stage(r).as_deref(), Some(&b"factory"[..]), "the stage's state is stored");
    live
}

fn stored_stage(r: &Rig) -> Option<Vec<u8>> {
    r.app.engine.session().track(r.t)?.midi_effects.first()?.state_bytes()
}

fn params(v: serde_json::Value) -> impl Fn(TrackId) -> serde_json::Value {
    move |t: TrackId| {
        let mut p = v.clone();
        p["track"] = json!(t.0);
        p
    }
}

#[test]
fn undo_of_a_stage_replacement_restores_the_live_state_at_the_replacement() {
    let made = change_then_undo_with("mix.midi_effect_replace", json!({"index": 0, "plugin": "midi_transpose"}));
    assert_eq!(made.as_deref(), Some(&b"live after the capture"[..]), "made again with the live state, not the stored one");
}

#[test]
fn undo_of_a_stage_removal_restores_the_live_state_at_the_removal() {
    let made = change_then_undo_with("mix.midi_effect_remove", json!({"index": 0}));
    assert_eq!(made.as_deref(), Some(&b"live after the capture"[..]), "made again with the live state, not the stored one");
}

/// Runs `id` on the stage, then Undo: the state the stage's new instance was made with.
fn change_then_undo_with(id: &str, p: serde_json::Value) -> Option<Vec<u8>> {
    let make = params(p);
    let mut r = rig(true);
    let live = add_stage(&mut r);
    live.set(b"live after the capture");
    let n = r.made.count();
    r.app.run(id, make(r.t)).unwrap();
    // The player adopts the document without the stage: its instance is gone.
    let t = r.t;
    r.wait_made(n, |app| {
        app.player.as_ref().unwrap().plays(&app.engine.session_arc()) && app.player.as_ref().unwrap().live_name(t, stage_key()).is_none()
    });
    r.app.run("edit.undo", json!({})).unwrap();
    r.wait_made(n + 1, |_| true);
    r.made.last().0
}

/// Undo of the stage's addition takes it away; Redo brings it back with the state it had then.
#[test]
fn redo_after_an_undo_that_removed_a_stage_restores_its_live_state() {
    let mut r = rig(true);
    let live = add_stage(&mut r);
    live.set(b"tweaked");
    let n = r.made.count();
    r.app.run("edit.undo", json!({})).unwrap();
    r.frames(2);
    r.app.run("edit.redo", json!({})).unwrap();
    r.wait_made(n + 1, |_| true);
    assert_eq!(r.made.last().0.as_deref(), Some(&b"tweaked"[..]), "made again with the state it had when undone");
}

/// Remove, Undo, a new live change, Redo (the removal again), Undo: each instance is made with the
/// live state of the moment its predecessor was dropped.
#[test]
fn undo_redo_undo_of_a_stage_removal_keeps_each_live_state() {
    let mut r = rig(true);
    let live = add_stage(&mut r);
    live.set(b"first");
    let t = r.t;
    let n = r.made.count();
    r.app.run("mix.midi_effect_remove", json!({"track": t.0, "index": 0})).unwrap();
    r.frames(2);
    r.app.run("edit.undo", json!({})).unwrap();
    r.wait_made(n + 1, |app| app.player.as_ref().unwrap().live_name(t, stage_key()).is_some());
    let (made_with, live) = r.made.last();
    assert_eq!(made_with.as_deref(), Some(&b"first"[..]));
    live.set(b"second");
    r.app.run("edit.redo", json!({})).unwrap();
    r.frames(2);
    r.app.run("edit.undo", json!({})).unwrap();
    r.wait_made(n + 2, |_| true);
    assert_eq!(r.made.last().0.as_deref(), Some(&b"second"[..]), "the state it had when the redo removed it");
}

/// An Undo History jump over two steps, the newer adding a hosted insert, the older adding the
/// stage: the capture before the jump (for the insert) reads the stage too, and the jump carries
/// the stage's captured state into the snapshot between the steps, so Redo of the stage's addition
/// makes it with the state it had at the jump.
#[test]
fn an_undo_history_jump_carries_the_stages_captured_state() {
    let mut r = rig(true);
    let live = add_stage(&mut r);
    live.set(b"at the jump");
    add_fake(&mut r, 1);
    let keep = r.app.engine.undo_history().len() - 2;
    let n = r.app.undo_to(keep);
    assert_eq!((n, r.app.status.as_str()), (2, "Undid 2 steps"));
    let made = r.made.count();
    r.frames(2);
    r.app.run("edit.redo", json!({})).unwrap();
    r.wait_made(made + 1, |_| true);
    assert_eq!(r.made.last().0.as_deref(), Some(&b"at the jump"[..]), "the stage made again with its state at the jump");
}

/// The predicate for the MIDI effect commands.
#[test]
fn removing_or_replacing_a_hosted_stage_captures_first_and_a_built_in_does_not() {
    let mut app = crate::tests::app();
    let r = app.run("track.new", json!({"kind": "instrument"})).unwrap();
    let t = r["tracks"][0].as_u64().unwrap();
    {
        let tr = app.engine.session_mut().track_mut(TrackId(t)).unwrap();
        tr.instrument = Some(transit_model::Insert::new("macro_oscillator"));
        tr.midi_effects.push(transit_model::MidiEffectSlot::new("midi_velocity"));
        tr.midi_effects.push(transit_model::MidiEffectSlot::new(ID));
    }
    for (id, p, drops) in [
        ("mix.midi_effect_remove", json!({"track": t, "index": 1}), true),
        ("mix.midi_effect_remove", json!({"track": t, "index": 0}), false),
        ("mix.midi_effect_replace", json!({"track": t, "index": 1, "plugin": "midi_transpose"}), true),
        ("mix.midi_effect_replace", json!({"track": t, "index": 0, "plugin": "midi_transpose"}), false),
        ("mix.midi_effect_move", json!({"track": t, "from": 1, "to": 0}), false),
        ("mix.midi_effect_bypass", json!({"track": t, "index": 1}), false),
        ("instrument.external", json!({"track": t, "return": "In 1"}), true),
        ("track.delete", json!({"tracks": [t]}), true),
    ] {
        assert_eq!(app.drops_live_state(id, &p), drops, "{id} {p}");
    }
    let with = app.engine.session_arc();
    let mut without = (*with).clone();
    without.track_mut(TrackId(t)).unwrap().midi_effects.pop();
    assert!(drops_hosted(&with, &without), "an undo that takes the stage away drops a hosted device");
}

/// The rig with a BUILT-IN instrument (the Macro Oscillator) on its instrument track and the fake
/// as a hosted MIDI effect stage, so no hosted instrument's capture can stand in for the stage's.
fn builtin_rig() -> (Rig, Arc<Live>) {
    let mut r = rig(true);
    let t = r.t;
    r.app.engine.session_mut().track_mut(t).unwrap().instrument = Some(transit_model::Insert::new("macro_oscillator"));
    r.wait_made(1, |app| {
        app.player.as_ref().unwrap().plays(&app.engine.session_arc())
            && app.player.as_ref().unwrap().live_name(t, transit_mix::INSTRUMENT_SLOT).is_some()
    });
    let live = add_stage(&mut r);
    (r, live)
}

/// Frames until the player plays the current document and the stage has no instance.
fn until_stage_gone(r: &mut Rig) {
    let t = r.t;
    let n = r.made.count();
    r.wait_made(n, |app| {
        app.player.as_ref().unwrap().plays(&app.engine.session_arc()) && app.player.as_ref().unwrap().live_name(t, stage_key()).is_none()
    });
}

/// `id` takes the stage's instance away while its slot and uid stay (the track can no longer take
/// a stage); Undo brings it back; a new live state B without a capture; Redo `id` (a history step,
/// adopted); Undo: the state the stage is made with the last time. A render the step runs (flatten,
/// freeze) asks the host registry for the stage's plug-in, so these tests run in a child process
/// ([`in_child`]) and the registry looks in the test's folders only (never the machine's).
fn redo_of_an_ineligible_step_then_undo(id: &str, params: impl Fn(TrackId) -> serde_json::Value) -> Option<Vec<u8>> {
    transit_clap_host::set_scan_extra_dirs_only(true);
    let (mut r, live) = builtin_rig();
    let t = r.t;
    let mut seq = transit_midi::Sequence::default();
    seq.notes.push(transit_midi::Note { pitch: 60, velocity: 100, release_velocity: 0, channel: 0, start: 4, length: 20 });
    let cid = r.app.engine.session_mut().new_clip_id();
    r.app.engine.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.push(transit_model::Clip::midi(cid, "notes", 0, 48_000, seq));
    r.wait_made(r.made.count(), |app| app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
    live.set(b"A");
    r.app.run(id, params(t)).unwrap();
    until_stage_gone(&mut r);
    assert!(!r.app.engine.session().track(t).unwrap().midi_effects.is_empty(), "{id}: the slot stays");
    let n = r.made.count();
    r.app.run("edit.undo", json!({})).unwrap();
    r.wait_made(n + 1, |app| {
        app.player.as_ref().unwrap().live_name(t, stage_key()).is_some() && app.player.as_ref().unwrap().plays(&app.engine.session_arc())
    });
    let (made_with, live) = r.made.last();
    assert_eq!(made_with.as_deref(), Some(&b"A"[..]), "{id}: the first capture");
    live.set(b"B");
    r.app.run("edit.redo", json!({})).unwrap();
    until_stage_gone(&mut r);
    let n = r.made.count();
    r.app.run("edit.undo", json!({})).unwrap();
    r.wait_made(n + 1, |_| true);
    r.made.last().0
}

/// The review's repro: a built-in instrument with a hosted stage; External Instrument; Undo; live
/// B; Redo; Undo.
#[test]
fn redo_of_an_external_instrument_captures_the_stages_live_state() {
    if !in_child("redo_of_an_external_instrument_captures_the_stages_live_state") {
        return;
    }
    let made = redo_of_an_ineligible_step_then_undo("instrument.external", |t| json!({"track": t.0, "return": "In 1"}));
    assert_eq!(made.as_deref(), Some(&b"B"[..]), "the stage made again with B, not the stale A");
}

/// Flatten keeps the stage's slot while the track becomes an audio track.
#[test]
fn redo_of_a_flatten_captures_the_stages_live_state() {
    if !in_child("redo_of_a_flatten_captures_the_stages_live_state") {
        return;
    }
    let made = redo_of_an_ineligible_step_then_undo("track.flatten", |t| json!({"tracks": [t.0]}));
    assert_eq!(made.as_deref(), Some(&b"B"[..]), "the stage made again with B, not the stale A");
}

/// Freeze keeps the track's devices and their uids while the track plays its render: no instance.
#[test]
fn redo_of_a_freeze_captures_the_stages_live_state() {
    if !in_child("redo_of_a_freeze_captures_the_stages_live_state") {
        return;
    }
    let made = redo_of_an_ineligible_step_then_undo("track.freeze", |t| json!({"tracks": [t.0]}));
    assert_eq!(made.as_deref(), Some(&b"B"[..]), "the stage made again with B, not the stale A");
}

/// True in the child process that runs test `name` alone; in the shared test process, runs that
/// child, asserts it passed exactly that test, and returns false (the host registries are
/// process-global, and the shared process must not scan: `tests::the_shared_host_registries_*`).
fn in_child(name: &str) -> bool {
    const CHILD: &str = "TRANSIT_GUARD_MIDI_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let test = format!("host::state_guard::state_guard_tests::midi::{name}");
    let output =
        std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", &test, "--nocapture"]).env(CHILD, "1").output().unwrap();
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{out}{}", String::from_utf8_lossy(&output.stderr));
    assert!(out.contains("1 passed"), "the child ran no test:\n{out}");
    false
}
