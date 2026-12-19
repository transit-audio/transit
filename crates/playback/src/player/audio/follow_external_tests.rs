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

/// A master at `a` BPM for `clocks` Clocks from its Start, then at `b` BPM (Clocks from `BASE`, the
/// Start 1 ms before the Clock half a second in), running for `seconds`.
fn stepped(a: f64, clocks: u64, b: f64, seconds: f64) -> Vec<(u64, Ev)> {
    let (pa, pb) = (60e9 / (24.0 * a), 60e9 / (24.0 * b));
    let mut out = Vec::new();
    let mut t = BASE as f64;
    let mut running: Option<u64> = None;
    while t < BASE as f64 + seconds * 1e9 {
        if running.is_none() && t >= BASE as f64 + 0.5e9 {
            out.push((t as u64 - 1_000_000, Ev::Start));
            running = Some(0);
        }
        out.push((t as u64 + 300_000, Ev::Clock));
        t += if running.is_some_and(|n| n >= clocks) { pb } else { pa };
        running = running.map(|n| n + 1);
    }
    out.sort_by_key(|(at, _)| *at);
    out
}

/// B6, the review's variation: a sustained note on an external synthesizer across the master's
/// step from 300 to 30 BPM (a 120 BPM session, 128-frame callbacks). Its next Clock 83 ms away, the
/// follower holds at its cap: whole blocks cover no session samples. A zero span is a real span:
/// the scheduler scans nothing, sends nothing new and expects the next block where it is, so the
/// note sustains through the hold (no release, no second note-on), its note-off goes once at its
/// time after the hold, and note 64, after the step, goes once, on and off.
#[test]
fn a_sustained_external_note_stays_held_through_a_clock_hold() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = |pitch, start, length| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let cid = s.new_clip_id();
    // Note 60 for six quarters from the top; note 64 an eighth on the sixth quarter.
    let seq = Sequence { notes: vec![note(60, 0, 5_760), note(64, 4_800, 480)].into(), ..Default::default() };
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 960_000, seq));
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    // Four quarters at 300 BPM (0.8 s), then 30 BPM: the sixth quarter ends 4 s after the step.
    let script = stepped(300.0, 96, 30.0, 6.5);
    let mut run = Run::with_session(Presentation::Map, s);
    run.callback = 128;
    let (out, mut rx) = test_ring(65_536);
    run.audio.set_midi_out(out);
    let mut sent = Vec::new();
    let (mut held, mut last, mut first_hold) = (0, None, None);
    while run.presented_at(run.next_frame()) < BASE + 6_000_000_000 {
        run.block(&script, false);
        while let Ok(OutEvent { kind, bytes, .. }) = rx.pop() {
            sent.push((kind, bytes));
        }
        let position = run.audio.transport.playing.then_some(run.audio.transport.render_position);
        if position.is_some() && position == last {
            held += 1;
            first_hold.get_or_insert(sent.len());
        }
        last = position;
    }
    assert!(run.audio.transport.playing && run.audio.transport.render_position > 6 * 24_000, "following plays past the sixth quarter");
    assert!(held >= 3, "whole blocks held at the cap: {held}");
    let releases = sent.iter().filter(|(k, _)| *k == Kind::Release).count();
    let on = |key: u8| sent.iter().filter(|(k, b)| *k == Kind::Message && b[0] & 0xF0 == 0x90 && b[1] == key && b[2] > 0).count();
    let off = |key: u8| {
        sent.iter().filter(|(k, b)| *k == Kind::Message && (b[0] & 0xF0 == 0x80 || (b[0] & 0xF0 == 0x90 && b[2] == 0)) && b[1] == key).count()
    };
    assert_eq!(
        (releases, on(60), off(60), on(64), off(64)),
        (0, 1, 1, 1, 1),
        "{held} held blocks: (releases, note 60 on, off, note 64 on, off); {} pushes",
        sent.len()
    );
    let off60 = sent.iter().position(|(k, b)| *k == Kind::Message && b[0] & 0xF0 == 0x80 && b[1] == 60);
    assert!(off60 >= first_hold, "note 60's off went after the hold began ({off60:?}, the first held block at push {first_hold:?})");
}
