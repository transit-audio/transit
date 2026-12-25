//! #847: letting a control go ends its own gesture, never the pass. A device knob, a rack macro and
//! a MIDI effect value turned twice during a pass: on the written track they are part of the pass's
//! one step, on another track each turn is a step of its own below it.

use super::*;

/// What is turned: where it is drawn now, how far to drag it, and what it holds.
struct Control {
    at: fn(&T, TrackId) -> (f32, f32),
    by: (f32, f32),
    value: fn(&T, TrackId) -> Option<f32>,
}

fn control_of(t: &T, id: TrackId, param: &str) -> (f32, f32) {
    let w = t.app.builtin_editor.windows.iter().find(|w| w.key.0 == id).expect("the device's window is open");
    mid(w.rows.iter().find(|r| r.param == param).expect("the parameter's row").control)
}

fn device_param(t: &T, id: TrackId, param: &str) -> Option<f32> {
    t.app.engine.session().track(id).unwrap().mixer.inserts[0].as_ref().and_then(|i| i.params.get(param).copied())
}

/// A Compressor on `id` with its window open, `id` the track the Devices row shows.
fn compressor(t: &mut T, id: TrackId) -> Control {
    t.app.add_device(id, "compressor").unwrap();
    show(t, id);
    let card = t.app.mixer.devices.cards.iter().find(|c| c.plugin == "compressor").cloned().expect("the Compressor's card");
    t.click(mid(card.editor_button));
    Control { at: |t, id| control_of(t, id, "threshold"), by: (0.0, -20.0), value: |t, id| device_param(t, id, "threshold") }
}

fn rack_macro(t: &mut T, id: TrackId) -> Control {
    show(t, id);
    Control {
        at: |t, _| {
            let k = t.app.mixer.devices.rack.clone().expect("the rack's card").macros[0];
            ((k[0] + k[2]) / 2.0, k[1] + 20.0)
        },
        by: (0.0, -30.0),
        value: |t, id| t.app.engine.session().track(id).unwrap().rack.as_ref().map(|r| r.macros[0].value),
    }
}

fn midi_effect(t: &mut T, id: TrackId) -> Control {
    t.app.add_midi_effect(id, "midi_transpose").unwrap();
    show(t, id);
    Control {
        at: |t, _| mid(t.app.mixer.devices.midi_fx.clone().expect("the MIDI effects card").rows[0].params[0].2),
        by: (30.0, 0.0),
        value: |t, id| t.app.engine.session().track(id).unwrap().midi_effects[0].params.get("semitones").copied(),
    }
}

fn show(t: &mut T, id: TrackId) {
    t.app.ui.show_devices = true;
    t.app.focus(id);
    t.frames(5);
}

/// Drags the control once, press to release, and returns what it holds then.
fn turn(t: &mut T, c: &Control, id: TrackId) -> Option<f32> {
    let (x, y) = (c.at)(t, id);
    t.input("ui.drag", json!({"x": x, "y": y, "to_x": x + c.by.0, "to_y": y + c.by.1, "steps": 10}));
    assert!(t.app.synthetic.is_empty(), "the button is up again");
    (c.value)(t, id)
}

fn undo(t: &mut T) {
    t.app.run("edit.undo", json!({})).unwrap();
}

/// The knob is what the pass writes: Touch writes it while it is held, Latch goes on after the
/// first release.
///
/// Negative control: the device window's release ending the merge: a step per turn.
#[test]
fn a_device_knob_turned_twice_in_a_touch_or_latch_pass_is_one_step() {
    for mode in [AutomationMode::Touch, AutomationMode::Latch] {
        let mut t = T::new();
        let a = t.with_lane();
        let c = compressor(&mut t, a);
        t.app.set_automation_mode(a, mode).unwrap();
        t.frames(3);
        let (before, start) = (t.undo_len(), (c.value)(&t, a));
        t.key("Space");
        let first = turn(&mut t, &c, a);
        let second = turn(&mut t, &c, a);
        assert!(first != start && second != first, "{mode:?}: both turns moved it: {start:?} {first:?} {second:?}");
        t.key("Space");
        t.frames(3);
        let lane = AutoParam::Plugin { slot: 0, param: "threshold".into() };
        assert!(!t.points(a, &lane).is_empty(), "{mode:?}: the pass wrote the knob");
        let h = t.app.engine.undo_history();
        assert_eq!(h.len(), before + 1, "{mode:?}: {h:?}");
        assert_eq!(h.last().map(String::as_str), Some("Write Automation"), "{mode:?}: {h:?}");
        undo(&mut t);
        assert!(t.points(a, &lane).is_empty(), "{mode:?}: one Undo removes the whole pass");
        assert_eq!((c.value)(&t, a), start, "{mode:?}: and both turns");
    }
}

/// A click is the first thing a Touch pass writes: the switch's change and its point are one step.
///
/// Negative control: `end_gesture` without the touch that waits for the pass: two steps.
#[test]
fn a_switch_clicked_first_in_a_touch_pass_is_one_step_with_its_point() {
    let mut t = T::new();
    let a = t.with_lane();
    compressor(&mut t, a);
    t.app.set_automation_mode(a, AutomationMode::Touch).unwrap();
    t.frames(3);
    let (before, start) = (t.undo_len(), device_param(&t, a, "limiter"));
    t.key("Space");
    t.click(control_of(&t, a, "limiter"));
    assert_eq!(device_param(&t, a, "limiter"), Some(1.0));
    t.key("Space");
    t.frames(3);
    let lane = AutoParam::Plugin { slot: 0, param: "limiter".into() };
    assert!(!t.points(a, &lane).is_empty(), "the pass wrote the switch");
    let h = t.app.engine.undo_history();
    assert_eq!(h.len(), before + 1, "{h:?}");
    undo(&mut t);
    assert_eq!((t.points(a, &lane), device_param(&t, a, "limiter")), (vec![], start));
}

/// Each control, on the written track and on another one, turned twice while a Write pass goes on.
///
/// Negative controls: a release ending the merge (the pass is split); `beside_pass` returning false
/// (the other track's turns are undone with the pass).
#[test]
fn a_control_let_go_during_a_write_pass_does_not_split_it() {
    type Make = fn(&mut T, TrackId) -> Control;
    for (name, make) in [("knob", compressor as Make), ("macro", rack_macro as Make), ("MIDI effect", midi_effect as Make)] {
        for written in [true, false] {
            let row = format!("{name}, on the written track {written}");
            let mut t = T::new();
            let keys = t.track("instrument", "Keys");
            let id =
                if name == "macro" { TrackId(t.app.run("rack.new", json!({"tracks": [keys.0]})).unwrap()["rack"].as_u64().unwrap()) } else { keys };
            let a = if written { id } else { t.track("audio", "Vox") };
            let c = make(&mut t, id);
            t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
            t.frames(3);
            let (before, start) = (t.undo_len(), (c.value)(&t, id));
            t.key("Space");
            ramp(&mut t, a, 5);
            let first = turn(&mut t, &c, id);
            ramp(&mut t, a, 5);
            let second = turn(&mut t, &c, id);
            ramp(&mut t, a, 5);
            assert!(first != start && second != first, "{row}: both turns moved it: {start:?} {first:?} {second:?}");
            t.key("Space");
            t.frames(3);
            let h = t.app.engine.undo_history();
            assert_eq!(h.len(), before + if written { 1 } else { 3 }, "{row}: {h:?}");
            assert_eq!(h.last().map(String::as_str), Some("Write Automation"), "{row}: {h:?}");
            undo(&mut t);
            assert!(t.points(a, &AutoParam::Volume).is_empty(), "{row}: one Undo removes the whole pass");
            if written {
                assert_eq!((c.value)(&t, id), start, "{row}: and what was turned in it");
                continue;
            }
            assert_eq!((c.value)(&t, id), second, "{row}: and leaves the other track's control");
            undo(&mut t);
            assert_eq!((c.value)(&t, id), first, "{row}: the next takes the second turn");
            undo(&mut t);
            assert_eq!((c.value)(&t, id), start, "{row}: and the next the first");
        }
    }
}

/// A factory preset recalled on a device during a pass: part of the pass on the written track, one
/// step of its own on another.
///
/// Negative control: `apply_preset` running its command outside the gesture: the pass is split.
#[test]
fn a_preset_recalled_during_a_pass_does_not_split_it() {
    for written in [true, false] {
        for instrument in [true, false] {
            let row = format!("instrument {instrument}, on the written track {written}");
            let mut t = T::new();
            let id = t.track("instrument", "Keys");
            let a = if written { id } else { t.track("audio", "Vox") };
            let slot = if instrument {
                transit_mix::INSTRUMENT_SLOT
            } else {
                t.app.add_device(id, "compressor").unwrap();
                0
            };
            let plugin =
                if instrument { t.app.engine.session().track(id).unwrap().instrument.as_ref().unwrap().plugin.clone() } else { "compressor".into() };
            let info = transit_dsp::plugin_info(&plugin).unwrap();
            let (name, preset) = crate::presets::factory_for(&plugin).into_iter().next().expect("a factory preset");
            let params = |t: &T| {
                let tr = t.app.engine.session().track(id).unwrap();
                let ins = if instrument { tr.instrument.clone() } else { tr.mixer.inserts[0].clone() };
                ins.map(|i| (i.params, i.preset))
            };
            t.app.set_automation_mode(a, AutomationMode::Write).unwrap();
            t.frames(3);
            let (before, start) = (t.undo_len(), params(&t));
            t.key("Space");
            ramp(&mut t, a, 5);
            t.app.apply_preset((id, slot), info, name, &preset);
            let recalled = params(&t);
            assert_ne!(recalled, start, "{row}: the preset changed the device");
            ramp(&mut t, a, 5);
            t.key("Space");
            t.frames(3);
            let h = t.app.engine.undo_history();
            assert_eq!(h.len(), before + if written { 1 } else { 2 }, "{row}: {h:?}");
            undo(&mut t);
            assert!(t.points(a, &AutoParam::Volume).is_empty(), "{row}: one Undo removes the whole pass");
            assert_eq!(params(&t), if written { start.clone() } else { recalled }, "{row}");
            if !written {
                undo(&mut t);
                assert_eq!(params(&t), start, "{row}: the next takes the recall");
            }
        }
    }
}
