//! External MIDI clip playback while following a master at a tempo other than the session's (rig
//! builds). While following, a block covers the session samples of its musical span, not its
//! frames, so the external scheduler's "where the previous block ended" must advance by that span:
//! otherwise every block looks like a locate, every held note is released and chased again, and
//! the synthesizer retriggers instead of sustaining. The slice 1 harness (the ingress worker's
//! follower, the callback's slot, `Audio::fill` block by block, the test's presentation line) with
//! the MIDI output thread's playback ring read back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::follow::Presentation;
use super::follow_tests::{BASE, Ev, Run};
use crate::player::midi_out::{Kind, OutEvent, test_ring};
use transit_midi::{Note, Sequence};
use transit_model::{ChannelFormat, Clip, MidiOutChannel, MidiOutPort, MidiOutput, Session, TrackKind};

/// A steady master at `bpm`: Clocks from `BASE`, the Start 1 ms before the Clock half a second in,
/// running for `seconds`.
fn steady(bpm: f64, seconds: f64) -> Vec<(u64, Ev)> {
    let period = 60e9 / (24.0 * bpm);
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut started = false;
    while t < BASE as f64 + seconds * 1e9 {
        if !started && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            started = true;
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += period;
    }
    out.sort_by_key(|(at, _)| *at);
    out
}

/// A 120 BPM session (48 kHz) with one MIDI track sent to a hardware port: note 60 held from the
/// top for 40 quarters (20 seconds), and note 64 for an eighth from the downbeat of bar 3 (sample
/// 192,000). Note times are ticks, 960 a quarter.
fn session() -> Session {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = |pitch, start, length| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let cid = s.new_clip_id();
    let seq = Sequence { notes: vec![note(60, 0, 38_400), note(64, 7_680, 480)].into(), ..Default::default() };
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 960_000, seq));
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    s
}

/// What the playback path pushed for the output thread while following `bpm` for seven seconds:
/// (kind, bytes) in push order.
fn pushed(clock: Presentation, bpm: f64) -> Vec<(Kind, [u8; 3])> {
    let script = steady(bpm, 8.0);
    let mut run = Run::with_session(clock, session());
    let (out, mut rx) = test_ring(65_536);
    run.audio.set_midi_out(out);
    let mut sent = Vec::new();
    while run.presented_at(run.next_frame()) < BASE + 7_500_000_000 {
        run.block(&script, false);
        while let Ok(OutEvent { kind, bytes, .. }) = rx.pop() {
            sent.push((kind, bytes));
        }
    }
    assert!(run.audio.transport.playing, "{clock:?} at {bpm}: following plays");
    assert!(run.audio.transport.render_position > 220_000, "{clock:?} at {bpm}: past note 64 ({})", run.audio.transport.render_position);
    sent
}

/// A sustained note on an external synthesizer stays held across blocks while following at 150 and
/// at 100 BPM against a 120 BPM session: one note-on for it, no release and no chase after the
/// start; note 64 inside the run is sent once, on and off (none lost, none repeated).
#[test]
fn a_sustained_external_note_stays_held_while_following_another_tempo() {
    for clock in [Presentation::Map, Presentation::Entry] {
        for bpm in [150.0, 100.0] {
            let sent = pushed(clock, bpm);
            let releases = sent.iter().filter(|(k, _)| *k == Kind::Release).count();
            let on = |key: u8| sent.iter().filter(|(k, b)| *k == Kind::Message && b[0] & 0xF0 == 0x90 && b[1] == key && b[2] > 0).count();
            let off = |key: u8| {
                sent.iter().filter(|(k, b)| *k == Kind::Message && (b[0] & 0xF0 == 0x80 || (b[0] & 0xF0 == 0x90 && b[2] == 0)) && b[1] == key).count()
            };
            assert_eq!(
                (releases, on(60), off(60), on(64), off(64)),
                (0, 1, 0, 1, 1),
                "{clock:?} at {bpm} BPM: (releases, note 60 on, off, note 64 on, off); {} pushes",
                sent.len()
            );
        }
    }
}
