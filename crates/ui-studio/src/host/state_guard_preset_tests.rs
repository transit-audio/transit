//! ADR 0064 HM5 with issue #68's live restore: a preset recall on a hosted MIDI effect stage (its
//! preset file loaded into the live instance, then `plugin.preset_load` through its MIDI slot) is
//! one undo step, and Undo and Redo of it load the stored state into the stage's same live instance,
//! as for a hosted insert (`Engine::take_state_restores`, the header's restore job). The stage is
//! the fake on the rig's instrument track; frames are counted, never timed.

use super::*;
use transit_dsp::JobPoll;

/// The stage's slot key in the player.
fn stage_key() -> usize {
    transit_mix::midi_fx_slot(0).unwrap()
}

/// Adds the fake as a hosted MIDI effect stage of the rig's instrument track, waits for its
/// instance, captures the states (the stage stores "factory") and returns its live state.
fn add_stage(r: &mut Rig) -> Arc<Live> {
    let t = r.t;
    let n = r.made.count() + 1;
    let before = r.app.engine.session_arc();
    r.app.engine.session_mut().track_mut(t).unwrap().midi_effects.push(transit_model::MidiEffectSlot::new(ID));
    r.app.engine.push_undo("MIDI Effect", before);
    r.wait_made(n, |app| {
        app.player.as_ref().unwrap().live_name(t, stage_key()).is_some() && app.player.as_ref().unwrap().plays(&app.engine.session_arc())
    });
    let (_, live) = r.made.last();
    r.app.capture_plugin_states().unwrap();
    r.wait_made(n, |app| app.player.as_ref().unwrap().plays(&app.engine.session_arc()));
    assert_eq!(stored_stage(r).as_deref(), Some(&b"factory"[..]), "the stage's state is stored");
    live
}

fn stored_stage(r: &Rig) -> Option<Vec<u8>> {
    r.app.engine.session().track(r.t)?.midi_effects.first()?.state_bytes()
}

/// Frames until `live` holds `want`, at most 200 frames (a handshake, not a timing assertion).
fn until_live(r: &mut Rig, live: &Live, want: &[u8], what: &str) {
    for _ in 0..200 {
        if live.state.lock().unwrap().as_slice() == want {
            return;
        }
        r.frame();
    }
    panic!("{what}: the stage's live state is {:?} (status {:?})", String::from_utf8_lossy(&live.state.lock().unwrap()), r.app.status);
}

#[test]
fn undo_and_redo_of_a_stage_preset_recall_load_the_stored_state_into_its_live_instance() {
    let mut r = rig(true);
    let t = r.t;
    let live = add_stage(&mut r);
    let root = transit_test_support::TestDir::new("hm5-stage-presets");
    let _ = std::fs::remove_dir_all(&root);
    let path = transit_engine::presets::path(&root, ID, "Bright").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    transit_engine::io::presets::write(&path, ID, b"bright").unwrap();
    let made = r.made.count();
    // The recall as the header makes one: the live state is stored already ("factory"); the preset
    // is loaded into the live instance, then the command records it with the values reported.
    let job = r.app.player.as_ref().unwrap().begin_load_state(t, stage_key(), b"bright".to_vec()).unwrap();
    let mut job = Some(job);
    for _ in 0..200 {
        match job.as_mut().unwrap().poll() {
            JobPoll::Ready(values) => {
                assert_eq!(values, Some(Vec::new()), "the stage took the preset");
                job = None;
                break;
            }
            JobPoll::Failed(e) => panic!("the live load failed: {e}"),
            JobPoll::Waiting => r.frame(),
        }
    }
    assert!(job.is_none(), "the live load finished");
    let steps = r.app.engine.undo_history().len();
    r.app.run("plugin.preset_load", json!({"track": t.0, "slot": "midi1", "path": path.to_string_lossy(), "params": {}})).unwrap();
    assert_eq!((r.app.engine.undo_history().len(), r.app.engine.undo_label()), (steps + 1, Some("Load Preset")), "one undo step");
    assert_eq!(stored_stage(&r).as_deref(), Some(&b"bright"[..]));
    r.frames(4);
    assert_eq!(live.state.lock().unwrap().as_slice(), b"bright", "the recall itself loads nothing again");
    // Undo: the same live instance gets the state from before the recall.
    r.app.run("edit.undo", json!({})).unwrap();
    assert_eq!(stored_stage(&r).as_deref(), Some(&b"factory"[..]));
    until_live(&mut r, &live, b"factory", "undo");
    // Redo: the preset goes live again.
    r.app.run("edit.redo", json!({})).unwrap();
    until_live(&mut r, &live, b"bright", "redo");
    assert_eq!(r.made.count(), made, "no instance was made again: the live instance took each state");
    let _ = std::fs::remove_dir_all(&root);
}
