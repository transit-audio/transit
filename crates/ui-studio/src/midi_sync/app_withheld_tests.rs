#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Notes the MIDI output withheld (ADR 0071 C2, the first-note rulings: "Beyond that limit,
//! withhold the note and report it"), end to end: the app on the real Player with the fake MIDI
//! backend and the stepped clock of [`super::app_sync_tests`]. A track whose synth needs a full
//! restore (20 bytes: 6.4 ms on a DIN port) locates while playing onto a note: the note is withheld
//! and the musician is told once, naming the port and the track.
use super::app_sync_tests::Rig;
use serde_json::json;
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_midi_io::PortKey;
use transit_midi_io::fake::Fake;
use transit_model::{ChannelFormat, Clip, MidiOutChannel, MidiOutPort, MidiOutput, TrackKind};

/// The tick the locate lands on, where the note starts.
const AT_TICK: i64 = 3_840;

fn out_port(key: &PortKey) -> MidiOutPort {
    MidiOutPort { backend: key.backend.as_str().into(), name: key.name.clone(), ordinal: key.ordinal, id: key.id.clone() }
}

/// "Bass" on `key`, channel 1: a full restore written at tick 0 (bank select MSB and LSB, a
/// program, the sustain pedal, a bend, modulation and the filter: 20 bytes) and a note at
/// [`AT_TICK`]. Returns the note's session sample.
fn bass(r: &mut Rig, key: &PortKey) -> i64 {
    let s = r.app.engine.session_mut();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Bass"));
    let c = |kind, value| CtrlEvent { tick: 0, channel: 0, kind, value };
    let ctrls = vec![
        c(CtrlKind::Cc(0), 1),
        c(CtrlKind::Cc(32), 2),
        c(CtrlKind::Program, 5),
        c(CtrlKind::Cc(64), 127),
        c(CtrlKind::PitchBend, 1_000),
        c(CtrlKind::Cc(1), 20),
        c(CtrlKind::Cc(74), 90),
    ];
    let notes = vec![Note { pitch: 48, velocity: 100, release_velocity: 64, channel: 0, start: AT_TICK, length: 240 }];
    let cid = s.new_clip_id();
    let length = s.tempo.tick_to_samples(AT_TICK * 2, s.sample_rate);
    let seq = Sequence { notes: notes.into(), ctrls };
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::midi(cid, "restore", 0, length, seq));
    track.midi_output = MidiOutput::External { port: out_port(key), channel: MidiOutChannel::Channel(0), offset_ms: 0.0 };
    s.tempo.tick_to_samples(AT_TICK, s.sample_rate)
}

fn withheld(r: &Rig) -> u64 {
    r.app.player.as_ref().unwrap().midi_status().map_or(0, |s| s.output.withheld)
}

fn notices(r: &Rig) -> usize {
    r.app.engine.notices().events().filter(|e| transit_engine::output_notice::is_output(e)).count()
}

/// Play, then a locate onto the note while playing: on a DIN port the 20-byte restore takes 6.4 ms,
/// beyond the 6 ms bound, so the note is withheld; the status line says so once, naming the port
/// and the track, and one notice is kept; more blocks of the same run say nothing more. Control:
/// with the watcher removed from the host step, the note is still withheld but nothing is said.
#[test]
fn a_note_withheld_on_a_din_port_is_said_once_naming_the_port_and_the_track() {
    let fake = Fake::default();
    let synth = fake.add_output("Synth");
    let mut r = Rig::new(fake, "withheld-notice-din");
    let at = bass(&mut r, &synth);
    r.run("transport.play", json!({})).unwrap();
    r.until("playing", |r| r.app.is_playing());
    r.steps(4);
    r.run("transport.locate", json!({"at": at})).unwrap();
    r.until("the note withheld at the output", |r| withheld(r) > 0);
    r.steps(4);
    let sentence = "Some notes at the start were not sent to Synth: restoring the synth's state took longer than 6 ms. Track: Bass.";
    assert_eq!(notices(&r), 1, "one notice for the track and port in this run");
    assert_eq!(r.app.status.last_text(), sentence);
    r.steps(16);
    assert_eq!(notices(&r), 1, "said once per run");
}

/// "Bass" on the DIN port "Synth", playing, with a locate onto its note, and audio blocks alone until
/// the output thread withheld the note: no host step has looked at the MIDI output since. (In
/// [`Rig::step`] the output thread may take the block before that step's look or after it.)
fn withheld_unseen(name: &str) -> (Rig, PortKey) {
    let fake = Fake::default();
    let synth = fake.add_output("Synth");
    let mut r = Rig::new(fake, name);
    let at = bass(&mut r, &synth);
    r.run("transport.play", json!({})).unwrap();
    r.until("playing", |r| r.app.is_playing());
    r.steps(4);
    r.run("transport.locate", json!({"at": at})).unwrap();
    let mut blocks = 0;
    while withheld(&r) == 0 {
        assert!(blocks < 64, "the note was not withheld within {blocks} blocks of the locate");
        r.block_alone();
        blocks += 1;
    }
    (r, synth)
}

/// A note withheld just before Stop, and the output thread handles the Stop before the host's next
/// look at the MIDI output: the musician is still told once.
#[test]
fn a_note_withheld_just_before_stop_is_still_said_once() {
    let (mut r, synth) = withheld_unseen("withheld-notice-stop");
    assert_eq!(notices(&r), 0, "the host has not looked since");
    // Stop: one audio block and the output thread's pass, before the next host step.
    r.run("transport.stop", json!({})).unwrap();
    r.app.player.as_ref().unwrap().step_device_free();
    r.clock.settle();
    r.clock.step_to(r.clock.now_ns() + 5_000_000);
    assert!(r.bytes(&synth).contains(&vec![0xB0, 123, 0]), "the output thread handled the Stop before the host looked");
    r.steps(4);
    assert_eq!(notices(&r), 1, "the withheld note is said once");
}

/// The other order: the host looks at the MIDI output before the Stop. It says the note then, and
/// neither the Stop nor the run kept after it says it again.
#[test]
fn a_note_withheld_and_said_before_stop_is_not_said_again() {
    let (mut r, synth) = withheld_unseen("withheld-notice-seen");
    r.step();
    assert_eq!(notices(&r), 1, "said at the host's next look");
    r.run("transport.stop", json!({})).unwrap();
    r.steps(4);
    assert!(r.bytes(&synth).contains(&vec![0xB0, 123, 0]), "the output thread handled the Stop");
    assert_eq!(notices(&r), 1, "the withheld note is said once");
    // Nor does the status line, whatever it says since.
    r.app.status.set("Something else");
    r.steps(4);
    assert_eq!(r.app.status.to_string(), "Something else");
}

/// The same session with the port set to USB through `midi.sync_output`: the 20-byte restore takes
/// about 0.4 ms at the assumed USB rate, within the bound, so the note plays (late within the
/// bound, said nowhere). Control: with the rates not pushed to the Player, the port stays DIN and
/// the note is withheld.
#[test]
fn on_a_port_set_to_usb_the_same_note_plays() {
    let fake = Fake::default();
    let synth = fake.add_output("Synth");
    let mut r = Rig::new(fake, "withheld-notice-usb");
    let at = bass(&mut r, &synth);
    r.until("the port is listed", |r| r.view().outputs.iter().any(|o| o.connected));
    let reply = r.run("midi.sync_output", json!({"port": super::app_sync_tests::port_json_of(&synth), "wire": "usb"})).unwrap();
    assert_eq!(reply["outputs"][0]["wire"], json!("usb"), "{reply}");
    r.run("transport.play", json!({})).unwrap();
    r.until("playing", |r| r.app.is_playing());
    r.steps(4);
    r.run("transport.locate", json!({"at": at})).unwrap();
    let on = vec![0x90, 48, 100];
    r.until("the note sent or withheld", |r| r.bytes(&synth).contains(&on) || withheld(r) > 0);
    assert_eq!(withheld(&r), 0, "nothing withheld on a USB port");
    assert!(r.bytes(&synth).contains(&on), "the note went out");
    r.steps(4);
    assert_eq!(notices(&r), 0, "late within the bound says nothing");
}
