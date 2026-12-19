//! ADR 0066 sections 5 and 7 through the real callback on a fake MIDI port: a punch-in while a
//! time-locked MIDI clip's entry holds pedals down on an external destination releases them. The
//! callback is driven by hand; the port is the output ring read back.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::super::tests::{fixture_session, make, recording_clock};
use super::*;
use crate::player::midi_out::{Kind, test_ring};
use crate::record::start;
use std::sync::Arc;
use transit_dsp::event::{CC_SOFT, CC_SOSTENUTO, CC_SUSTAIN};
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_model::{ChannelFormat, Clip, ClipId, MidiOutChannel, MidiOutPort, MidiOutput, Session, TrackKind};
use transit_time::TempoMap;

const PEDALS: [u8; 3] = [CC_SUSTAIN, CC_SOSTENUTO, CC_SOFT];

/// The judge's case: 120 BPM; a MIDI track to an external port with a time-locked clip at 9 s
/// holding note 60 from its tick 480 to 5760 and sustain, sostenuto and soft pedal down from its
/// tick 960, each up at its tick 4800.
fn session() -> Session {
    let mut s = Session { tempo: TempoMap::new(120.0, 4, 4).unwrap(), ..Session::default() };
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let ctrls = PEDALS
        .iter()
        .flat_map(|&p| [960, 4_800].map(|tick| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(p), value: if tick == 960 { 127 } else { 0 } }))
        .collect();
    let notes = vec![Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 480, length: 5_280 }];
    let mut clip = Clip::midi(ClipId(1), "locked", 432_000, 48_000 * 20, Sequence { notes: notes.into(), ctrls });
    clip.time_locked = true;
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(clip);
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    s
}

/// A 120 to 60 BPM edit at 10 s continues the clip (R' = 20 s); a punch-in then latches. After it
/// the port gets each pedal's up (and note 60's off), so no pedal stays down. Base failure: the
/// note's off only: the entry's pedal-ups lay ahead in it, the plain walk places them before the
/// playhead (14 s) and the clip's end sees them up, so the device's pedals stay down until Stop.
/// Control: the mix's `clear_latch` keeps no pedals.
#[test]
fn a_punch_in_while_a_continued_clip_holds_pedals_down_releases_them_on_the_external_port() {
    let s = session();
    let (mut control, mut audio, _shared) = fixture_session(48_000, Arc::new(s.clone()));
    let (out, mut port) = test_ring(4_096);
    audio.set_midi_out(out);
    let (mut start, publisher) = start::pair(transit_mix::EngineEpoch(1));
    audio.transport.record_start = publisher;
    let mut sent: Vec<[u8; 3]> = Vec::new();
    let mut fill = |audio: &mut Audio, control: &mut Control<Command, ActionResult>, sent: &mut Vec<[u8; 3]>| {
        let mut buf = vec![0.0f32; 512 * 2];
        audio.fill(&mut buf, 2, &mut plan_bridge::callback_scope(), &mut action_lane::callback_scope()).unwrap();
        control.service(&mut make);
        let mut notices = [None; 16];
        while control.poll_notices(&mut notices) > 0 {}
        while let Ok(e) = port.pop() {
            if e.kind == Kind::Message {
                sent.push(e.bytes);
            }
        }
    };
    fill(&mut audio, &mut control, &mut sent);
    control.note_loop(None);
    control.send_action(Command::Play { from: 0, end: None, looped: None }, true).unwrap();
    let mut guard = 0;
    while audio.transport.render_position < 480_000 {
        fill(&mut audio, &mut control, &mut sent);
        guard += 1;
        assert!(guard < 10_000, "the transport plays (stall guard)");
    }
    let downs: Vec<[u8; 3]> = PEDALS.iter().map(|&p| [0xB0, p, 127]).collect();
    assert_eq!(sent, [vec![[0x90, 60, 100]], downs].concat(), "the note and the pedals before the edit");
    let mut slower = s.clone();
    slower.tempo = TempoMap::new(60.0, 4, 4).unwrap();
    control.request(Arc::new(slower), None).unwrap();
    for _ in 0..4 {
        fill(&mut audio, &mut control, &mut sent);
    }
    let r = audio.transport.render_position;
    assert!(r > 959_000 && r < 970_000, "re-anchored to about 20 s: {r}");
    recording_clock(&mut audio, 48_000);
    let reader = start.prepare().unwrap();
    control.send_action(Command::Record { ticket: reader.ticket(), from: None, end: None, looped: None, count_in: None }, true).unwrap();
    let mark = sent.len();
    for _ in 0..8 {
        fill(&mut audio, &mut control, &mut sent);
    }
    assert!(audio.transport.recording, "the punch-in latched: {:?}", reader.status());
    let after = &sent[mark..];
    for p in PEDALS {
        let last = sent.iter().rev().find(|m| m[0] == 0xB0 && m[1] == p);
        assert_eq!(last, Some(&[0xB0, p, 0]), "pedal {p} up after the punch-in: {after:?}");
    }
    assert!(after.contains(&[0x80, 60, 64]), "note 60 ends at the punch-in: {after:?}");
    start.cancel();
    control.retire(audio.plans, audio.actions);
}
