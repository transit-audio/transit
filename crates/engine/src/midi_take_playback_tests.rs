//! What a recorded take PLAYS at its free right edge (#808, audit A2-F4, ruling N-1): a note-on
//! or controller captured last must reach the output, not only the clip's data. Playback is read
//! through the public external-MIDI schedule (`transit_mix::external_midi_events`), which applies
//! the clip-edge rules of ADR 0052 decision 17 as instrument playback does.
#![allow(clippy::unwrap_used)]

use super::*;
use transit_model::{Clip, MidiOutChannel, MidiOutPort, MidiOutput, Session, TrackKind};

const T: TrackId = TrackId(1);

fn ev(offset: Samples, msg: Msg) -> RecEvent {
    RecEvent { track: T, channel: 0, offset, tempo_shift: 0, msg }
}
fn on(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOn { pitch, velocity: 90 })
}
fn off(offset: Samples, pitch: u8) -> RecEvent {
    ev(offset, Msg::NoteOff { pitch, velocity: 0 })
}
fn cc(offset: Samples, value: u8) -> RecEvent {
    ev(offset, Msg::Cc { cc: 1, value })
}
fn tempo() -> (TempoMap, SampleRate) {
    let s = Session::default();
    (s.tempo.clone(), s.sample_rate)
}
fn cut(start: Samples, stop: Samples) -> Cut {
    Cut { start, pass: None, punch: None, stop, count_in: Some(0) }
}

/// A session with `tempo` and one MIDI track sent to an external port, holding `clips`.
fn session(tempo: &TempoMap, clips: Vec<Clip>) -> (Session, TrackId) {
    session_at(tempo, Session::default().sample_rate, clips)
}

/// As [`session`], at the sample rate `sr`.
fn session_at(tempo: &TempoMap, sr: SampleRate, clips: Vec<Clip>) -> (Session, TrackId) {
    let mut s = Session { tempo: tempo.clone(), sample_rate: sr, ..Session::default() };
    let t = s.add_track(TrackKind::Midi, transit_model::ChannelFormat::Mono, None);
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.extend(clips);
    track.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    (s, t)
}

/// The built takes as clips.
fn clips(s: &mut Session, built: &[Built]) -> Vec<Clip> {
    built.iter().map(|b| Clip::midi(s.new_clip_id(), "take", b.range.start, b.range.len(), b.sequence.clone())).collect()
}

/// Every message the track plays in `from..to`, as (session sample, bytes), in blocks of 512.
pub(super) fn played_in(s: &Session, t: TrackId, from: Samples, to: Samples) -> Vec<(Samples, Vec<u8>)> {
    let mut got = Vec::new();
    let mut pos = from;
    while pos < to {
        transit_mix::external_midi_events(s, s.track(t).unwrap(), pos, 512, false, |e| {
            got.push((pos + i64::try_from(e.offset).unwrap(), e.message().to_vec()))
        });
        pos += 512;
    }
    got
}

/// What the built takes play, over their whole extent and a bar after.
pub(super) fn played(tempo: &TempoMap, built: &[Built]) -> Vec<(Samples, Vec<u8>)> {
    let mut s = Session::default();
    let cs = clips(&mut s, built);
    let (s, t) = session(tempo, cs);
    let from = built.iter().map(|b| b.range.start).min().unwrap_or(0) - 512;
    let to = built.iter().map(|b| b.range.end).max().unwrap_or(0) + 96_000;
    played_in(&s, t, from, to)
}

/// As [`played`], at the sample rate `sr`.
pub(super) fn played_at(tempo: &TempoMap, sr: SampleRate, built: &[Built]) -> Vec<(Samples, Vec<u8>)> {
    let mut s = Session::default();
    let cs = clips(&mut s, built);
    let (s, t) = session_at(tempo, sr, cs);
    let from = built.iter().map(|b| b.range.start).min().unwrap_or(0) - 512;
    let to = built.iter().map(|b| b.range.end).max().unwrap_or(0) + 96_000;
    played_in(&s, t, from, to)
}

/// The samples `pitch` sounds on and off at (each must occur exactly once).
pub(super) fn spans(got: &[(Samples, Vec<u8>)], pitch: u8) -> Vec<(Samples, Samples)> {
    let ons: Vec<Samples> = got.iter().filter(|(_, m)| m[0] & 0xF0 == 0x90 && m[1] == pitch && m[2] > 0).map(|g| g.0).collect();
    let offs: Vec<Samples> =
        got.iter().filter(|(_, m)| (m[0] & 0xF0 == 0x80 || (m[0] & 0xF0 == 0x90 && m[2] == 0)) && m[1] == pitch).map(|g| g.0).collect();
    ons.iter().zip(offs.iter()).map(|(a, b)| (*a, *b)).chain(ons.iter().skip(offs.len()).map(|a| (*a, Samples::MAX))).collect()
}

/// The samples modulation `value` is sent at.
pub(super) fn ccs(got: &[(Samples, Vec<u8>)], value: u8) -> Vec<Samples> {
    got.iter().filter(|(_, m)| m[0] & 0xF0 == 0xB0 && m[1] == 1 && m[2] == value).map(|g| g.0).collect()
}

/// The sample the session's tick grid puts `sample` on, and the next tick's.
fn grid(tempo: &TempoMap, sr: SampleRate, sample: Samples) -> (Samples, Samples) {
    let tick = tempo.samples_to_ticks(sample, sr);
    (tempo.tick_to_samples(tick, sr), tempo.tick_to_samples(tick + 1, sr))
}

/// Every one of the 25 sample phases of a tick at 120 bpm / 48 kHz: a lone note-on, or a lone
/// controller, stamped on the last sample of a pass whose Stop lags it (the lookahead's shape),
/// plays: the note on its tick and off one tick later, the controller on its tick. The clip ends at
/// the next tick (ruling N-1 (a)); the pass's end stays one past the event.
#[test]
fn every_sample_phase_of_a_last_attack_or_controller_plays() {
    let (tempo, sr) = tempo();
    let mut silent = Vec::new();
    for p in 0..25 {
        let e = 48_000 + p;
        let (at, next) = grid(&tempo, sr, e);
        let (built, _) = build_laps(&tempo, sr, &[on(e, 60)], &cut(0, e - 64), None, e + 1);
        let got = played(&tempo, &built);
        if spans(&got, 60) != vec![(at, next)] || built[0].range != Range::new(0, next.max(e + 1)) {
            silent.push(format!("note phase {p}: clip {:?}, played {:?}", built[0].range, spans(&got, 60)));
        }
        let (built, _) = build_laps(&tempo, sr, &[cc(e, 33)], &cut(0, e - 64), None, e + 1);
        let got = played(&tempo, &built);
        if ccs(&got, 33) != vec![at] || built[0].range != Range::new(0, next.max(e + 1)) {
            silent.push(format!("controller phase {p}: clip {:?}, played {:?}", built[0].range, ccs(&got, 33)));
        }
    }
    assert!(silent.is_empty(), "{} of 50 did not play as recorded: {silent:#?}", silent.len());
}

/// A pitch bend or channel pressure captured last plays too (every controller kind a take keeps).
#[test]
fn a_last_pitch_bend_or_pressure_plays() {
    let (tempo, sr) = tempo();
    for (msg, status) in
        [(Msg::PitchBend { value: 8192 + 100 }, 0xE0), (Msg::ChannelPressure { value: 9 }, 0xD0), (Msg::Program { program: 3 }, 0xC0)]
    {
        let (built, _) = build_laps(&tempo, sr, &[ev(48_000, msg)], &cut(0, 47_936), None, 48_001);
        let got = played(&tempo, &built);
        let at: Vec<Samples> = got.iter().filter(|(_, m)| m[0] & 0xF0 == status).map(|g| g.0).collect();
        assert_eq!(at, vec![48_000], "{msg:?}: {got:?}");
    }
}

/// A note-on just before an off-grid Stop, still held (it is not past Stop): its tick is the one the
/// Stop's rounding leaves outside the clip, so the clip ends at the next tick and the note plays.
#[test]
fn a_note_held_just_before_an_off_grid_stop_plays() {
    let (tempo, sr) = tempo();
    let built = build(&tempo, sr, &[on(1_000, 50), off(2_000, 50), on(48_005, 60)], &cut(0, 48_010));
    assert_eq!(built[0].range, Range::new(0, 48_025));
    let got = played(&tempo, &built);
    assert_eq!(spans(&got, 60), vec![(48_000, 48_025)], "{got:?}");
}

/// A release alone at the edge needs no tick of its own (it may end its note on the clip's end):
/// one on Stop, and one just before an off-grid Stop whose tick the Stop rounds onto, add no
/// extent; a stray release past Stop adds none beyond what it reaches today.
#[test]
fn a_release_alone_at_the_edge_does_not_extend_the_clip() {
    let (tempo, sr) = tempo();
    let built = build(&tempo, sr, &[on(1_000, 50), off(48_000, 50)], &cut(0, 48_000));
    assert_eq!(built[0].range, Range::new(0, 48_000));
    assert_eq!(spans(&played(&tempo, &built), 50), vec![(1_000, 48_000)]);
    let built = build(&tempo, sr, &[on(1_000, 50), off(47_990, 50)], &cut(0, 48_000));
    assert_eq!(built[0].range, Range::new(0, 48_000), "the release's tick (1,920) is the clip's grid end: no extent for it");
    assert_eq!(spans(&played(&tempo, &built), 50), vec![(1_000, 48_000)]);
    let built = build(&tempo, sr, &[on(1_000, 50), off(2_000, 50), off(48_010, 61)], &cut(0, 48_000));
    assert_eq!(built[0].range, Range::new(0, 48_010));
}

/// The extension plays the last event; it does not prolong a note held at Stop, which still ends
/// where the recording ended.
#[test]
fn the_extension_does_not_prolong_a_note_held_at_stop() {
    let (tempo, sr) = tempo();
    let (built, _) = build_laps(&tempo, sr, &[on(1_000, 50), cc(48_000, 7)], &cut(0, 47_936), None, 48_001);
    assert_eq!(built[0].range, Range::new(0, 48_025));
    assert_eq!(built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>(), vec![(50, 40, 1_880)]);
    let got = played(&tempo, &built);
    assert_eq!(spans(&got, 50), vec![(1_000, 48_000)], "{got:?}");
    assert_eq!(ccs(&got, 7), vec![48_000]);
}

/// The edge rule itself is unchanged (ADR 0052 decision 17.1): a note a clip's end was trimmed to
/// (its attack on the clip's grid end) stays hidden; only the recorder's extent changed.
#[test]
fn a_note_trimmed_to_its_attack_tick_stays_hidden() {
    let (tempo, _) = tempo();
    let mut s = Session::default();
    let seq = Sequence {
        notes: vec![Note { pitch: 60, velocity: 90, release_velocity: 64, channel: 0, start: 1_920, length: 1 }].into(),
        ctrls: Vec::new(),
    };
    let c = Clip::midi(s.new_clip_id(), "trimmed", 0, 48_000, seq);
    let (s, t) = session(&tempo, vec![c]);
    assert_eq!(spans(&played_in(&s, t, 0, 96_000), 60), Vec::new());
}

/// A pass that ends at the cycle end without wrapping (the laps cut leaves it whole): the extension
/// never crosses the cycle end and never opens a lap. With room before the cycle end it plays; at
/// the cycle end, a fixed boundary, the attack its tick rounds onto plays one tick early (ADR 0026
/// amendment 2026-12-13, decided: "One tick early").
#[test]
fn a_pass_that_ends_at_the_cycle_end_is_not_extended_across_it() {
    let (tempo, sr) = tempo();
    let (built, _) = build_laps(&tempo, sr, &[on(48_000, 60)], &cut(0, 47_936), Some(Range::new(0, 48_010)), 48_001);
    assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, Range::new(0, 48_010))]);
    assert_eq!(spans(&played(&tempo, &built), 60), vec![(47_975, 48_000)]);
    let (built, _) = build_laps(&tempo, sr, &[on(48_000, 60)], &cut(0, 47_936), Some(Range::new(0, 48_030)), 48_001);
    assert_eq!(built.iter().map(|b| (b.pass, b.range)).collect::<Vec<_>>(), vec![(0, Range::new(0, 48_025))]);
    assert_eq!(spans(&played(&tempo, &built), 60), vec![(48_000, 48_025)]);
}

/// A fixed boundary: a punch-out the last attack's tick rounds onto (48,005 rounds to tick 1,920,
/// the grid end of a clip ending at 48,010). The maintainer decided (ADR 0026 amendment
/// 2026-12-13): "One tick early. Preserve the performance rather than silently dropping the note.
/// This applies only to events genuinely performed before the boundary." It is stored on tick
/// 1,919 and plays from 47,975 to 48,000.
#[test]
fn a_last_attack_rounding_onto_a_punch_out_plays_one_tick_early() {
    let (tempo, sr) = tempo();
    let c = Cut { punch: Some(Range::new(0, 48_010)), ..cut(0, 47_936) };
    let (built, _) = build_laps(&tempo, sr, &[on(1_000, 50), off(2_000, 50), on(48_005, 60)], &c, None, 48_006);
    assert_eq!(built[0].range, Range::new(0, 48_010));
    assert_eq!(built[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>(), vec![(50, 40, 40), (60, 1_919, 1)]);
    assert_eq!(spans(&played(&tempo, &built), 60), vec![(47_975, 48_000)]);
}

/// Placement on a track (prepare and commit): what is already on the track bounds the extension.
mod placed {
    use super::*;
    use crate::Engine;
    use serde_json::json;

    fn midi_engine() -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let t = e.session().tracks[0].id;
        (e, t)
    }
    fn plan(end: Samples) -> Recording {
        Recording { end: Some(end), count_in: Some(0), rate: 48_000, ..Recording::new(0) }
    }
    fn existing(e: &mut Engine, t: TrackId, start: Samples, len: Samples, notes: Vec<Note>) -> ClipId {
        let s = e.session_mut();
        let id = s.new_clip_id();
        assert!(crate::edit::place_clip(s, t, Clip::midi(id, "old", start, len, Sequence { notes: notes.into(), ctrls: Vec::new() })));
        id
    }
    fn note(pitch: u8, start: i64) -> Note {
        Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start, length: 1 }
    }
    fn at(e: &Engine, t: TrackId) -> Vec<(Samples, Samples)> {
        e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect()
    }
    fn on_track(t: TrackId, events: &[RecEvent]) -> Vec<RecEvent> {
        events.iter().map(|e| RecEvent { track: t, ..*e }).collect()
    }
    /// What `t` plays over three seconds, sent to an external port.
    fn played_on(e: &Engine, t: TrackId) -> Vec<(Samples, Vec<u8>)> {
        let mut copy = e.session().clone();
        copy.track_mut(t).unwrap().midi_output =
            MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
        played_in(&copy, t, 0, 144_000)
    }

    /// A clip that starts inside the extension, which the recording itself leaves untouched, is a
    /// fixed boundary: the take is not merged into it, does not clear it and ends at its start,
    /// where its last attack plays one tick early (decided, ADR 0026 amendment 2026-12-13). One
    /// that starts after the extension changes nothing: the take ends at the next tick.
    #[test]
    fn a_following_clip_bounds_the_extension_and_is_left_untouched() {
        for (next, want, sounds) in [(48_010, 48_010, (47_975, 48_000)), (48_030, 48_025, (48_000, 48_025))] {
            let (mut e, t) = midi_engine();
            let old = existing(&mut e, t, next, 48_000, vec![note(72, 0)]);
            let ids = place_midi_recording_wrapping(&mut e, &plan(48_001), &on_track(t, &[on(48_000, 60)]), 47_936, None);
            assert_eq!(ids.len(), 1);
            assert_ne!(ids[0], old, "not merged into the following clip");
            let tr = e.session().track(t).unwrap();
            assert_eq!(tr.playlists.len(), 1, "no playlist copied");
            assert_eq!(at(&e, t), vec![(0, want), (next, next + 48_000)], "next {next}");
            let got = played_on(&e, t);
            assert_eq!(spans(&got, 60), vec![sounds], "next {next}");
            assert_eq!(spans(&got, 72).len(), 1, "the following clip's note plays once, next {next}");
        }
    }

    /// An overdub that would reveal the destination's right-hidden material to make room for the
    /// last tick does not: the destination's edge stays where the recording needs it, and its hidden
    /// note and controller stay hidden; the new attack, its tick excluded by that edge, plays one
    /// tick early (decided, ADR 0026 amendment 2026-12-13). Without hidden material in the way, the
    /// merged clip ends at the next tick.
    #[test]
    fn an_overdub_does_not_reveal_hidden_material_for_the_extension() {
        for (hidden, want) in [(true, 48_010), (false, 48_025)] {
            let (mut e, t) = midi_engine();
            let notes = if hidden { vec![note(40, 10), note(72, 1_920)] } else { vec![note(40, 10)] };
            let old = existing(&mut e, t, 0, 48_010, notes);
            if hidden {
                let ctrl = transit_midi::CtrlEvent { tick: 1_920, channel: 0, kind: transit_midi::CtrlKind::Cc(1), value: 99 };
                let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(old).unwrap().content else { panic!() };
                sequence.ctrls.push(ctrl);
            }
            let ids = place_midi_recording_wrapping(&mut e, &plan(48_006), &on_track(t, &[on(48_005, 60)]), 47_936, None);
            assert_eq!(ids, vec![old], "an overdub");
            assert_eq!(at(&e, t), vec![(0, want)], "hidden {hidden}");
            let got = played_on(&e, t);
            assert_eq!(spans(&got, 72), Vec::new(), "the hidden note stays hidden");
            assert_eq!(ccs(&got, 99), Vec::<Samples>::new(), "the hidden controller stays hidden");
            assert_eq!(spans(&got, 60), if hidden { vec![(47_975, 48_000)] } else { vec![(48_000, 48_025)] }, "hidden {hidden}");
        }
    }

    /// The take with its extension is one Record step: undo restores the track, redo places the
    /// same clip again.
    #[test]
    fn the_extended_take_is_one_undo_step() {
        let (mut e, t) = midi_engine();
        let before = e.session().track(t).unwrap().clone();
        place_midi_recording_wrapping(&mut e, &plan(48_001), &on_track(t, &[on(48_000, 60), cc(48_000, 5)]), 47_936, None);
        let placed = e.session().track(t).unwrap().clone();
        assert_eq!(at(&e, t), vec![(0, 48_025)]);
        assert!(e.undo());
        assert_eq!(e.session().track(t).unwrap(), &before);
        assert!(e.redo());
        assert_eq!(e.session().track(t).unwrap(), &placed);
    }
}
