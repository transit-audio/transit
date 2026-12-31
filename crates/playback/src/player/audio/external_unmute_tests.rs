//! A hardware track that goes from silent to heard while playing (#888): whatever opened it (its own
//! Mute, a Solo released elsewhere, a group's or a VCA's Mute, a start or a loop wrap made while it
//! was silent), the instrument has the state in force at the playhead before the track's next note.
//! The playback path runs end to end: `External`, the ring, and the real output worker on a fake port
//! passing at host times the test chooses ([`Wire`]); what is asserted is what left for the port.
#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use crate::player::midi_out::{Destination, wire::Wire};
use transit_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use transit_model::{AutoParam, AutomationLane, AutomationPoint, ChannelFormat, Clip, MidiOutChannel, MidiOutPort, TrackId, TrackKind};

/// Host time of the first rendered sample, and a whole number of nanoseconds per sample.
pub(super) const H0: u64 = 1_000_000_000;
pub(super) const NS: u64 = 1_000;
/// Samples per tick at 120 BPM and 48 kHz, and per bar of 4/4.
pub(super) const TICK: i64 = 25;
pub(super) const BAR: i64 = 4 * 960 * TICK;
/// Ticks per bar.
pub(super) const BAR_T: i64 = 4 * 960;

pub(super) fn ctrl(tick: i64, channel: u8, kind: CtrlKind, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel, kind, value }
}

pub(super) fn note(pitch: u8, channel: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel, start, length }
}

pub(super) fn port(name: &str) -> MidiOutPort {
    MidiOutPort { backend: "fake".into(), name: name.into(), ordinal: 0, id: String::new() }
}

/// A MIDI track on `port`, its output on `channel`, one 40-bar clip at 0 holding `ctrls` and `notes`.
pub(super) fn add_track(s: &mut Session, port: &MidiOutPort, channel: MidiOutChannel, ctrls: Vec<CtrlEvent>, notes: Vec<Note>) -> TrackId {
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let cid = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", 0, 40 * BAR, Sequence { notes: notes.into(), ctrls }));
    track.midi_output = MidiOutput::External { port: port.clone(), channel, offset_ms: 0.0 };
    t
}

/// What a device holds: every controller, the bend and pressure, the program and the bank latched
/// when it was selected. `None`: never sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Device {
    pub(super) cc: Vec<Option<u8>>,
    pub(super) bend: Option<[u8; 2]>,
    pub(super) pressure: Option<u8>,
    pub(super) program: Option<u8>,
    pub(super) bank: [Option<u8>; 2],
}

impl Default for Device {
    fn default() -> Self {
        Self { cc: vec![None; 128], bend: None, pressure: None, program: None, bank: [None; 2] }
    }
}

/// Every note-on `received` holds on zero-based `channel`, with the device's state as it arrived.
pub(super) fn attacks(received: &[Vec<u8>], channel: u8) -> Vec<(u8, Device)> {
    let mut d = Device::default();
    let mut out = Vec::new();
    for m in received.iter().filter(|m| m[0] & 0x0F == channel) {
        match (m[0] & 0xF0, &m[1..]) {
            (0xB0, [n, v]) => d.cc[usize::from(*n)] = Some(*v),
            (0xE0, [a, b]) => d.bend = Some([*a, *b]),
            (0xD0, [v]) => d.pressure = Some(*v),
            (0xC0, [p]) => (d.program, d.bank) = (Some(*p), [d.cc[0], d.cc[32]]),
            (0x90, [key, v]) if *v > 0 => out.push((*key, d.clone())),
            _ => {}
        }
    }
    out
}

/// Playback of a session that is edited while it plays: the audio side and the real worker, a block
/// at a time, host time running on with the frames rendered.
pub(super) struct Rig {
    pub(super) s: Session,
    pub(super) external: External,
    pub(super) wire: Wire,
    pub(super) block: usize,
    pub(super) plan: u64,
    pub(super) rendered: u64,
    pub(super) pos: i64,
    /// Samples each block is rendered ahead of its presentation.
    pub(super) ahead: u64,
    /// Control issues each plan with its session's destinations ([`Rig::planned`]).
    pub(super) planned: bool,
}

impl Rig {
    /// The session's hardware tracks on the one port `Synth`.
    pub(super) fn new(s: Session, block: usize) -> Self {
        let destinations: Vec<(u64, MidiOutChannel, i64)> = s
            .tracks
            .iter()
            .filter_map(|t| match &t.midi_output {
                MidiOutput::External { channel, .. } => Some((t.id.0, *channel, 0)),
                MidiOutput::Internal => None,
            })
            .collect();
        let (wire, out) = Wire::new("Synth", &destinations);
        Self { s, external: External::new(out), wire, block, plan: 1, rendered: 0, pos: 0, ahead: 0, planned: false }
    }

    /// [`Self::new`], the output's destinations as control hands them over: requested with the
    /// session ([`Wire::request`]) and issued with each plan ([`Wire::issue`]), which is adopted later.
    pub(super) fn planned(s: Session, block: usize) -> Self {
        let mut rig = Self { planned: true, ..Self::new(s, block) };
        let destinations = Destination::of_session(&rig.s, rig.pos);
        rig.external.announce_plans();
        rig.wire.issue(PlanGeneration::from_raw(rig.plan), destinations.clone());
        rig.wire.request(destinations);
        rig
    }

    /// An edit adopted at the next block: another plan.
    pub(super) fn edit(&mut self, edit: impl FnOnce(&mut Session)) {
        edit(&mut self.s);
        self.plan += 1;
        if self.planned {
            self.wire.issue(PlanGeneration::from_raw(self.plan), Destination::of_session(&self.s, 0));
        }
    }

    /// Plays on from where playback stands to `until` (the last block shortened to end there).
    pub(super) fn play(&mut self, until: i64) {
        while self.pos < until {
            let frames = self.block.min(usize::try_from(until - self.pos).unwrap());
            let block = Block {
                playing: true,
                position: self.pos,
                frames,
                host_ns: Some(H0 + (self.rendered + self.ahead) * NS),
                delay_ns: 0,
                ns_per_frame: NS as f64,
                plan: PlanGeneration::from_raw(self.plan),
            };
            self.external.callback(Some(H0 + self.rendered * NS), self.rendered);
            self.external.block(&self.s, block);
            self.wire.pass(H0 + self.rendered * NS);
            self.pos += frames as i64;
            self.rendered += frames as u64;
        }
    }

    /// A block of the stopped transport.
    pub(super) fn stop(&mut self) {
        let block = Block {
            playing: false,
            position: self.pos,
            frames: self.block,
            host_ns: Some(H0 + (self.rendered + self.ahead) * NS),
            delay_ns: 0,
            ns_per_frame: NS as f64,
            plan: PlanGeneration::from_raw(self.plan),
        };
        self.external.callback(Some(H0 + self.rendered * NS), self.rendered);
        self.external.block(&self.s, block);
        self.rendered += self.block as u64;
        self.wire.pass(H0 + self.rendered * NS);
    }

    /// The loop wraps from `end`, where playback stands, to `start`.
    pub(super) fn wrap(&mut self, start: i64, end: i64) {
        assert_eq!(self.pos, end, "a wrap is made at the loop's end");
        self.external.mark_wrap(end);
        self.pos = start;
    }

    /// Everything the port received by now, the blocks played so far all due.
    pub(super) fn received(&mut self) -> Vec<Vec<u8>> {
        self.wire.pass(H0 + (self.rendered + self.ahead) * NS);
        self.wire.received()
    }
}

/// The tracks of the sequences: the hardware track (channel 1), another track, the group and the VCA
/// the hardware track is on, and a VCA the group is on.
#[derive(Clone, Copy)]
pub(super) struct On {
    pub(super) hardware: TrackId,
    pub(super) other: TrackId,
    pub(super) group: TrackId,
    pub(super) vca: TrackId,
    pub(super) group_vca: TrackId,
}

type Edit = fn(&mut Session, On, bool);

pub(super) fn mute(s: &mut Session, t: TrackId, on: bool) {
    s.track_mut(t).unwrap().mixer.mute = on;
}

/// Gives `t` a Mute lane, muted over each of `spans` (from, to; samples, in order, apart).
pub(super) fn mute_lane(s: &mut Session, t: TrackId, spans: &[(i64, i64)]) {
    assert!(spans.iter().all(|(a, b)| a < b) && spans.windows(2).all(|w| w[0].1 < w[1].0), "spans in order, apart: {spans:?}");
    let mut lane = AutomationLane::new(AutoParam::Mute);
    // Open before the first span: a lane has its first point's value before it.
    lane.points.push(AutomationPoint { at: -1, value: 0.0 });
    lane.points.extend(spans.iter().flat_map(|&(a, b)| [AutomationPoint { at: a, value: 1.0 }, AutomationPoint { at: b, value: 0.0 }]));
    s.track_mut(t).unwrap().automation.push(lane);
}

/// The issue's clip: program 5 (bank 0/0, mod wheel 10, bend centered) at bar 1, program 9 on bank
/// 1/2 with a bend, mod wheel 90, pressure 40 and filter 33 at bar 3, notes at bars 1 and 5; and
/// `extra` notes.
pub(super) fn sequences(extra: Vec<Note>) -> (Session, On) {
    let mut s = Session::default();
    let first = [(CtrlKind::Cc(0), 0), (CtrlKind::Cc(32), 0), (CtrlKind::Program, 5), (CtrlKind::Cc(1), 10), (CtrlKind::PitchBend, 0)];
    let third = [
        (CtrlKind::Cc(0), 1),
        (CtrlKind::Cc(32), 2),
        (CtrlKind::Program, 9),
        (CtrlKind::PitchBend, -8192),
        (CtrlKind::Cc(1), 90),
        (CtrlKind::ChannelPressure, 40),
        (CtrlKind::Cc(74), 33),
    ];
    let at = |tick: i64, list: &[(CtrlKind, i32)]| list.iter().map(|&(k, v)| ctrl(tick, 0, k, v)).collect::<Vec<_>>();
    let ctrls = [at(0, &first), at(2 * BAR_T, &third)].concat();
    let mut notes = vec![note(60, 0, 0, 480), note(64, 0, 4 * BAR_T, 480)];
    notes.extend(extra);
    notes.sort_by_key(|n| n.start);
    let hardware = add_track(&mut s, &port("Synth"), MidiOutChannel::Channel(0), ctrls, notes);
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Other"));
    let group = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Group"));
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("VCA"));
    let group_vca = s.add_track(TrackKind::Vca, ChannelFormat::Stereo, Some("Group VCA"));
    s.track_mut(hardware).unwrap().folder = Some(group);
    s.track_mut(hardware).unwrap().mixer.vca = Some(vca.0);
    s.track_mut(group).unwrap().mixer.vca = Some(group_vca.0);
    (s, On { hardware, other, group, vca, group_vca })
}

/// The state the clip has in force from bar 3 on.
pub(super) fn from_bar_3(d: &Device) {
    assert_eq!((d.program, d.bank), (Some(9), [Some(1), Some(2)]), "program 9 on its bank: {d:?}");
    assert_eq!((d.bend, d.pressure), (Some([0, 0]), Some(40)), "bend and pressure: {d:?}");
    assert_eq!((d.cc[1], d.cc[74]), (Some(90), Some(33)), "mod wheel and filter: {d:?}");
}

/// Sequence A of the issue: silenced at bar 2, heard again at bar 4; the note at bar 5 plays on the
/// state written at bar 3.
fn sequence_a(silence: Edit) {
    for block in [97, 512] {
        let (s, on) = sequences(Vec::new());
        let mut rig = Rig::new(s, block);
        rig.play(BAR);
        rig.edit(|s| silence(s, on, true));
        rig.play(3 * BAR);
        assert!(!rig.received().iter().any(|m| m[..] == [0xC0, 9]), "silent at bar 3: program 9 is held back");
        rig.edit(|s| silence(s, on, false));
        rig.play(4 * BAR + BAR / 4);
        let got = attacks(&rig.received(), 0);
        assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [60, 64], "block {block}: both notes play once");
        from_bar_3(&got[1].1);
    }
}

#[test]
fn a_released_mute_restores_the_state_before_the_next_note() {
    sequence_a(|s, on, silent| mute(s, on.hardware, silent));
}

#[test]
fn a_solo_released_on_another_track_restores_the_state_before_the_next_note() {
    sequence_a(|s, on, silent| s.track_mut(on.other).unwrap().mixer.solo = silent);
}

#[test]
fn a_released_group_mute_restores_the_state_before_the_next_note() {
    sequence_a(|s, on, silent| mute(s, on.group, silent));
}

#[test]
fn a_released_vca_mute_restores_the_state_before_the_next_note() {
    sequence_a(|s, on, silent| mute(s, on.vca, silent));
}

#[test]
fn a_released_mute_of_the_groups_vca_restores_the_state_before_the_next_note() {
    sequence_a(|s, on, silent| mute(s, on.group_vca, silent));
}

/// Sequence B: Play pressed at bar 4 while the track is muted, then unmuted.
#[test]
fn a_track_muted_at_play_gets_its_state_when_it_is_unmuted() {
    for block in [97, 512] {
        let (mut s, on) = sequences(Vec::new());
        mute(&mut s, on.hardware, true);
        let mut rig = Rig::new(s, block);
        rig.pos = 3 * BAR;
        rig.play(3 * BAR + BAR / 2);
        assert_eq!(rig.received(), [] as [Vec<u8>; 0], "silent: Play sends the track nothing");
        rig.edit(|s| mute(s, on.hardware, false));
        rig.play(4 * BAR + BAR / 4);
        let got = attacks(&rig.received(), 0);
        assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [64], "block {block}");
        from_bar_3(&got[0].1);
    }
}

/// Sequence B at a loop wrap: bars 2 and 3 loop; the first lap leaves the device on program 9; the
/// track is muted across the wrap and unmuted in bar 2, where program 5 is in force.
#[test]
fn a_track_muted_across_a_loop_wrap_gets_its_state_when_it_is_unmuted() {
    for block in [97, 512] {
        let (s, on) = sequences(vec![note(62, 0, BAR_T + 3 * 960, 480)]);
        let mut rig = Rig::new(s, block);
        rig.pos = BAR;
        rig.play(2 * BAR + BAR / 2);
        rig.edit(|s| mute(s, on.hardware, true));
        rig.play(3 * BAR);
        rig.wrap(BAR, 3 * BAR);
        rig.play(BAR + BAR / 4);
        rig.edit(|s| mute(s, on.hardware, false));
        rig.play(2 * BAR);
        let got = attacks(&rig.received(), 0);
        assert_eq!(got.iter().map(|a| a.0).collect::<Vec<_>>(), [62, 62], "block {block}: once a lap");
        let d = &got[1].1;
        assert_eq!((d.program, d.bank), (Some(5), [Some(0), Some(0)]), "block {block}: the patch in force at bar 2");
        assert_eq!((d.bend, d.cc[1]), (Some([0, 64]), Some(10)), "block {block}: bend and mod wheel in force at bar 2");
    }
}
