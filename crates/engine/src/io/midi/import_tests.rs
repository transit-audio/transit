//! MIDI file import keeps tracks that hold channel events without notes (#676).

use super::*;
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence, Smf, SmfTrack};

fn track(name: &str, notes: Vec<Note>, ctrls: Vec<CtrlEvent>) -> SmfTrack {
    SmfTrack { name: name.into(), sequence: Sequence { notes: notes.into(), ctrls } }
}

#[test]
fn a_track_with_only_program_changes_and_controllers_is_imported_and_an_empty_one_is_not() {
    let note = Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
    let ctrls = vec![
        CtrlEvent { tick: 0, channel: 2, kind: CtrlKind::Program, value: 5 },
        CtrlEvent { tick: 480, channel: 2, kind: CtrlKind::Cc(1), value: 90 },
        CtrlEvent { tick: 960, channel: 2, kind: CtrlKind::PitchBend, value: -1000 },
    ];
    let smf = Smf {
        tracks: vec![track("Notes", vec![note], vec![]), track("Controllers", vec![], ctrls.clone()), track("Meta", vec![], vec![])],
        ..Default::default()
    };
    let mut e = Engine::default();
    let ids = import_midi_bytes(&mut e, &transit_midi::write_smf(&smf).unwrap(), 0, false).unwrap();
    assert_eq!(ids.len(), 2, "the notes track and the controller track, not the empty one");
    let t = e.session().track(ids[1]).unwrap();
    assert_eq!(t.name, "Controllers");
    let transit_model::ClipContent::Midi { sequence } = &t.clips()[0].content else { panic!("not MIDI") };
    assert!(sequence.notes.is_empty());
    assert_eq!(sequence.ctrls, ctrls);
}
