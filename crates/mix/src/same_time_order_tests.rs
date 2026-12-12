//! ADR 0071 installment 1: the same-time order (C1) and the clip-end release compared per
//! destination channel. At one sample: note-offs and clip-end releases, then controllers (bank
//! select CC 0, then CC 32, then program, then the rest in stored order), then note-ons; a note
//! whose on and off round to one sample keeps on-then-off. The instrument is a fake that logs
//! every message with its frame; the external destination is the external message stream.
#![allow(clippy::unwrap_used)]

use super::*;
use crate::tests::PlanRig;
use std::sync::Mutex;
use transit_midi::{CtrlEvent, Note, Sequence};
use transit_model::{Insert, MidiEffectSlot, MidiOutChannel, MidiOutPort, MidiOutput};

/// What the fake instrument heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    On(u8),
    Off(u8),
    Msg([u8; 3]),
}

type Log = Arc<Mutex<Vec<(u64, Heard)>>>;

/// An instrument that logs every note and message at its frame (frames rendered before its block
/// plus the offset), sorted stably by offset within a block, as hosts sort.
struct Ears {
    inner: Box<dyn Plugin>,
    log: Log,
    pending: Vec<(usize, Heard)>,
    rendered: u64,
}

impl Ears {
    fn new(log: &Log) -> Self {
        Ears { inner: transit_dsp::create("gain").unwrap(), log: Arc::clone(log), pending: Vec::with_capacity(4096), rendered: 0 }
    }
}

impl Plugin for Ears {
    fn info(&self) -> &'static transit_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.inner.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.pending.sort_by_key(|(o, _)| *o);
        let mut log = self.log.lock().unwrap();
        for (o, h) in self.pending.drain(..) {
            log.push((self.rendered + o as u64, h));
        }
        self.rendered += frames as u64;
        self.inner.process(io, frames);
    }
    fn note_on(&mut self, offset: usize, note: u8, _velocity: u8) {
        self.pending.push((offset, Heard::On(note)));
    }
    fn note_off(&mut self, offset: usize, note: u8) {
        self.pending.push((offset, Heard::Off(note)));
    }
    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        self.pending.push((offset, Heard::Msg(msg)));
    }
}

const TICK: i64 = 25; // samples per tick at 120 BPM and 48 kHz (960 ticks a quarter)

fn note(pitch: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }
}

fn ctrl(tick: i64, kind: CtrlKind, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind, value }
}

fn instrument_session() -> (Session, TrackId) {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(t).unwrap().instrument = Some(Insert::new("clap:test.ears"));
    (s, t)
}

fn add_clip(s: &mut Session, t: TrackId, start: i64, length: i64, seq: Sequence) {
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "m", start, length, seq));
}

/// Plays `s` from 0 to at least `total` in blocks of `block`: every message the instrument heard
/// with its frame, without the first block's reset-all-controllers.
fn play(s: &Session, t: TrackId, block: usize, total: i64) -> Vec<(u64, Heard)> {
    let log: Log = Arc::default();
    let mut rig = PlanRig::new(block).fake(t, INSTRUMENT_SLOT, Ears::new(&log));
    rig.publish(s);
    let mut pos = 0;
    while pos < total {
        rig.render(pos);
        pos += block as i64;
    }
    let got = log.lock().unwrap().clone();
    got.into_iter().filter(|(_, h)| *h != Heard::Msg([0xB0, 121, 0])).collect()
}

/// What the instrument heard at frame `at`, in order.
fn at(heard: &[(u64, Heard)], at: u64) -> Vec<Heard> {
    heard.iter().filter(|(f, _)| *f == at).map(|(_, h)| *h).collect()
}

#[test]
fn controllers_precede_note_ons_at_one_sample() {
    // A modulation value and a pitch bend on the note's own tick (40: sample 1000).
    let (mut s, t) = instrument_session();
    let seq = Sequence { notes: vec![note(60, 40, 10)].into(), ctrls: vec![ctrl(40, CtrlKind::Cc(1), 64), ctrl(40, CtrlKind::PitchBend, 100)] };
    add_clip(&mut s, t, 0, 48_000, seq);
    let heard = play(&s, t, 512, 2048);
    // Bend +100 is 8292: LSB 100, MSB 64.
    assert_eq!(at(&heard, 1000), [Heard::Msg([0xB0, 1, 64]), Heard::Msg([0xE0, 100, 64]), Heard::On(60)]);
}

#[test]
fn a_pitch_bend_on_a_notes_own_tick_applies_before_the_note() {
    let (mut s, t) = instrument_session();
    let seq = Sequence { notes: vec![note(64, 0, 20)].into(), ctrls: vec![ctrl(0, CtrlKind::PitchBend, -8192)] };
    add_clip(&mut s, t, 0, 48_000, seq);
    let heard = play(&s, t, 512, 1024);
    assert_eq!(at(&heard, 0), [Heard::Msg([0xE0, 0, 0]), Heard::On(64)]);
}

#[test]
fn a_pedal_down_and_a_note_at_one_tick_press_the_pedal_first() {
    let (mut s, t) = instrument_session();
    let seq = Sequence { notes: vec![note(48, 8, 20)].into(), ctrls: vec![ctrl(8, CtrlKind::Cc(64), 127)] };
    add_clip(&mut s, t, 0, 48_000, seq);
    let heard = play(&s, t, 512, 1024);
    assert_eq!(at(&heard, 8 * TICK as u64), [Heard::Msg([0xB0, 64, 127]), Heard::On(48)]);
}

#[test]
fn poly_pressure_on_a_notes_own_tick_follows_the_note_on() {
    // Polyphonic key pressure belongs to a sounding note: at its note's tick it comes after the
    // note-on (a synth drops pressure for a key that is not sounding), the other controllers before.
    let (mut s, t) = instrument_session();
    let seq = Sequence { notes: vec![note(60, 40, 10)].into(), ctrls: vec![ctrl(40, CtrlKind::PolyPressure(60), 50), ctrl(40, CtrlKind::Cc(1), 64)] };
    add_clip(&mut s, t, 0, 48_000, seq);
    let heard = play(&s, t, 512, 2048);
    assert_eq!(at(&heard, 1000), [Heard::Msg([0xB0, 1, 64]), Heard::On(60), Heard::Msg([0xA0, 60, 50])]);
}

#[test]
fn bank_select_then_program_then_other_controllers_at_one_sample() {
    // Two clips sounding at tick 20 (sample 500). A stores volume, then program 5; B stores
    // modulation, then CC 32, then CC 0. The order is bank (B's CC 0, then CC 32), program (A),
    // then the rest in track and stored order (A's volume, B's modulation), then the note-ons.
    let (mut s, t) = instrument_session();
    let a = Sequence { notes: vec![note(60, 20, 10)].into(), ctrls: vec![ctrl(20, CtrlKind::Cc(7), 100), ctrl(20, CtrlKind::Program, 5)] };
    let b = Sequence {
        notes: vec![note(64, 20, 10)].into(),
        ctrls: vec![ctrl(20, CtrlKind::Cc(1), 64), ctrl(20, CtrlKind::Cc(32), 1), ctrl(20, CtrlKind::Cc(0), 2)],
    };
    add_clip(&mut s, t, 0, 48_000, a);
    add_clip(&mut s, t, 0, 48_000, b);
    let heard = play(&s, t, 512, 1024);
    assert_eq!(
        at(&heard, 500),
        [
            Heard::Msg([0xB0, 0, 2]),
            Heard::Msg([0xB0, 32, 1]),
            Heard::Msg([0xC0, 5, 0]),
            Heard::Msg([0xB0, 7, 100]),
            Heard::Msg([0xB0, 1, 64]),
            Heard::On(60),
            Heard::On(64),
        ]
    );
}

#[test]
fn a_program_change_at_a_clip_start_applies_to_its_first_note() {
    // The imported-file case: program 30 and a note on tick 0 of a clip at beat 2.
    let (mut s, t) = instrument_session();
    let seq = Sequence { notes: vec![note(60, 0, 480)].into(), ctrls: vec![ctrl(0, CtrlKind::Program, 30)] };
    add_clip(&mut s, t, 24_000, 24_000, seq);
    let heard = play(&s, t, 512, 25_000);
    assert_eq!(at(&heard, 24_000), [Heard::Msg([0xC0, 30, 0]), Heard::On(60)]);
}

#[test]
fn note_offs_and_clip_end_releases_still_come_first() {
    // A holds the pedal and a note to its end at 1000; B starts there with a pedal-down,
    // modulation and the same pitch on its tick 0.
    let (mut s, t) = instrument_session();
    let a = Sequence { notes: vec![note(60, 0, 200)].into(), ctrls: vec![ctrl(0, CtrlKind::Cc(64), 127)] };
    let b = Sequence { notes: vec![note(60, 0, 10)].into(), ctrls: vec![ctrl(0, CtrlKind::Cc(64), 127), ctrl(0, CtrlKind::Cc(1), 64)] };
    add_clip(&mut s, t, 0, 1000, a);
    add_clip(&mut s, t, 1000, 1000, b);
    let heard = play(&s, t, 512, 2048);
    assert_eq!(at(&heard, 1000), [Heard::Off(60), Heard::Msg([0xB0, 64, 0]), Heard::Msg([0xB0, 64, 127]), Heard::Msg([0xB0, 1, 64]), Heard::On(60)]);
}

#[test]
fn a_note_whose_on_and_off_share_a_sample_keeps_on_then_off_after_the_controllers() {
    // 900 BPM at 8 kHz: 0.5556 samples a tick. Tick 1 and tick 2 both round to sample 1, so a
    // one-tick note on tick 1 starts and ends there. At sample 1: the earlier note's off (tick 0
    // to 1), the controller, then the zero-sample note on and its off, in that order.
    let mut s = Session {
        sample_rate: transit_time::SampleRate::new(8_000).unwrap(),
        tempo: transit_time::TempoMap::new(900.0, 4, 4).unwrap(),
        ..Session::default()
    };
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    assert_eq!((s.tempo.tick_to_samples(1, s.sample_rate), s.tempo.tick_to_samples(2, s.sample_rate)), (1, 1));
    let seq = Sequence { notes: vec![note(60, 0, 1), note(62, 1, 1)].into(), ctrls: vec![ctrl(1, CtrlKind::Cc(1), 9)] };
    add_clip(&mut s, t, 0, 100, seq);
    let mut got = Vec::new();
    sorted_clip_events(&s, s.track(t).unwrap(), 0, 64, |at, e| {
        let what = match e {
            ClipEvent::On(k, _, _, _) => Heard::On(k),
            ClipEvent::Off(k, _, _) => Heard::Off(k),
            ClipEvent::Control(m, _) => Heard::Msg(m),
        };
        got.push((at as u64, what));
    });
    assert_eq!(at(&got, 1), [Heard::Off(60), Heard::Msg([0xB0, 1, 9]), Heard::On(62), Heard::Off(62)]);
}

/// The clip events of `t` in `0..frames` in delivery order, with their offsets.
fn delivered(s: &Session, t: TrackId, frames: usize) -> Vec<(u64, Heard)> {
    let mut got = Vec::new();
    sorted_clip_events(s, s.track(t).unwrap(), 0, frames, |at, e| {
        let what = match e {
            ClipEvent::On(k, _, _, _) => Heard::On(k),
            ClipEvent::Off(k, _, _) => Heard::Off(k),
            ClipEvent::Control(m, _) => Heard::Msg(m),
        };
        got.push((at as u64, what));
    });
    got
}

#[test]
fn a_sample_with_more_events_than_the_scratch_keeps_the_same_time_order() {
    // At tick 20 (sample 500): a note's off, `ons` note-ons stored before the controllers, and
    // modulation, program, CC 32 and CC 0 stored in that order. 3 ons fit the 256-slot scratch;
    // 300 ons overflow it at one sample, which is then streamed rank by rank. Both deliver the
    // same rule: the off, CC 0, CC 32, program, modulation, then the ons in stored order.
    for ons in [3usize, 300] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let mut notes = vec![note(50, 0, 20)];
        notes.extend((0..ons).map(|i| note(60 + (i % 8) as u8, 20, 5)));
        let ctrls = vec![ctrl(20, CtrlKind::Cc(1), 64), ctrl(20, CtrlKind::Program, 5), ctrl(20, CtrlKind::Cc(32), 1), ctrl(20, CtrlKind::Cc(0), 2)];
        add_clip(&mut s, t, 0, 48_000, Sequence { notes: notes.into(), ctrls });
        let mut want = vec![Heard::Off(50), Heard::Msg([0xB0, 0, 2]), Heard::Msg([0xB0, 32, 1]), Heard::Msg([0xC0, 5, 0]), Heard::Msg([0xB0, 1, 64])];
        want.extend((0..ons).map(|i| Heard::On(60 + (i % 8) as u8)));
        let got = delivered(&s, t, 1024);
        assert_eq!(at(&got, 500), want, "{ons} note-ons at one sample");
        assert_eq!(at(&got, 0), [Heard::On(50)]);
        assert_eq!(got.len(), want.len() + 1 + ons, "and every off at 625: {ons}");
    }
}

/// A session with every same-time case, within 2,600 samples: a clip end with a held pedal and
/// note, butted against a clip that opens with bank, program, bend, pedal and the same pitch, and
/// a controller stored before a bank select on a later note's tick.
fn collisions() -> (Session, TrackId) {
    let (mut s, t) = instrument_session();
    let a = Sequence {
        notes: vec![note(60, 0, 100), note(64, 25, 10)].into(),
        ctrls: vec![ctrl(0, CtrlKind::Cc(64), 127), ctrl(25, CtrlKind::Cc(7), 90), ctrl(25, CtrlKind::Cc(0), 3)],
    };
    let b = Sequence {
        notes: vec![note(60, 0, 20), note(62, 20, 10)].into(),
        ctrls: vec![
            ctrl(0, CtrlKind::PitchBend, 100),
            ctrl(0, CtrlKind::Cc(64), 127),
            ctrl(0, CtrlKind::Program, 9),
            ctrl(0, CtrlKind::Cc(32), 2),
            ctrl(0, CtrlKind::Cc(0), 1),
            ctrl(20, CtrlKind::ChannelPressure, 40),
        ],
    };
    add_clip(&mut s, t, 0, 1250, a);
    add_clip(&mut s, t, 1250, 1250, b);
    (s, t)
}

/// What [`collisions`] sends at its clip boundary (sample 1250): A's note-off and pedal release,
/// B's bank (CC 0, CC 32) and program, B's other controllers in stored order, B's note-on.
fn order_at_the_clip_boundary() -> Vec<Heard> {
    vec![
        Heard::Off(60),
        Heard::Msg([0xB0, 64, 0]),
        Heard::Msg([0xB0, 0, 1]),
        Heard::Msg([0xB0, 32, 2]),
        Heard::Msg([0xC0, 9, 0]),
        Heard::Msg([0xE0, 100, 64]),
        Heard::Msg([0xB0, 64, 127]),
        Heard::On(60),
    ]
}

#[test]
fn same_sample_order_is_identical_at_block_sizes_1_32_97_512_1024() {
    let (s, t) = collisions();
    let want = play(&s, t, 1024, 2600);
    assert_eq!(at(&want, 1250), order_at_the_clip_boundary());
    assert_eq!(at(&want, 625), [Heard::Msg([0xB0, 0, 3]), Heard::Msg([0xB0, 7, 90]), Heard::On(64)]);
    assert_eq!(at(&want, 1750), [Heard::Off(60), Heard::Msg([0xD0, 40, 0]), Heard::On(62)]);
    for block in [1, 32, 97, 512] {
        assert_eq!(play(&s, t, block, 2600), want, "block {block}");
    }
}

#[test]
fn bounce_keeps_the_same_sample_order() {
    let (s, t) = collisions();
    let live = play(&s, t, 512, 2600);
    let log: Log = Arc::default();
    let mut ears = Some(Ears::new(&log));
    let mut make = |spec: &InstanceSpec, _: SlotGen| -> Option<NewInstance> {
        if spec.track == t
            && spec.slot == INSTRUMENT_SLOT
            && let Some(e) = ears.take()
        {
            return Some(NewInstance { plugin: Box::new(e), refused_state: false });
        }
        create_instance(&spec.id, spec.state.as_deref(), 48_000.0, 512, spec.ch)
    };
    let mut r = RangeRender::build_with(&s, None, Range::new(0, 3000), 512, None, &mut make).unwrap();
    while r.next_block().is_some() {}
    drop(r);
    let bounced: Vec<(u64, Heard)> = log.lock().unwrap().iter().copied().filter(|(_, h)| *h != Heard::Msg([0xB0, 121, 0])).collect();
    // The bounce's instrument may have rendered a run-in first: frames are compared from each
    // render's first event (the pedal-down and note on sample 0).
    let from = |v: &[(u64, Heard)]| -> Vec<(u64, Heard)> {
        let first = v.first().map_or(0, |(f, _)| *f);
        v.iter().map(|(f, h)| (f - first, *h)).collect()
    };
    let bounced = from(&bounced);
    // The bounce itself plays the same-time order (it is not only equal to live play).
    assert_eq!(at(&bounced, 1250), order_at_the_clip_boundary());
    assert_eq!(bounced, from(&live));
}

#[test]
fn midi_effects_receive_the_reordered_stream() {
    // A transpose effect between the clips and the instrument: the controller still precedes the
    // (transposed) note-on, so the effect was given controllers first and kept their order.
    let (mut s, t) = instrument_session();
    s.track_mut(t).unwrap().midi_effects.push({
        let mut fx = MidiEffectSlot::new("midi_transpose");
        fx.params.insert("semitones".into(), 12.0);
        fx
    });
    let seq = Sequence { notes: vec![note(60, 40, 10)].into(), ctrls: vec![ctrl(40, CtrlKind::Cc(1), 64), ctrl(40, CtrlKind::Program, 7)] };
    add_clip(&mut s, t, 0, 48_000, seq);
    let heard = play(&s, t, 512, 2048);
    assert_eq!(at(&heard, 1000), [Heard::Msg([0xC0, 7, 0]), Heard::Msg([0xB0, 1, 64]), Heard::On(72)]);
}

/// CC 64 values the instrument heard, with their frames.
fn pedals(heard: &[(u64, Heard)]) -> Vec<(u64, u8)> {
    heard.iter().filter_map(|(f, h)| if let Heard::Msg([0xB0, 64, v]) = h { Some((*f, *v)) } else { None }).collect()
}

/// Clip A (0 to 48,000) presses sustain on recorded channel `a`; clip B (24,000 to 72,000)
/// presses it later on recorded channel `b`.
fn two_pedal_clips(s: &mut Session, t: TrackId, a: u8, b: u8) {
    let pedal = |channel| Sequence { ctrls: vec![CtrlEvent { tick: 0, channel, kind: CtrlKind::Cc(64), value: 127 }], ..Default::default() };
    add_clip(s, t, 0, 48_000, pedal(a));
    add_clip(s, t, 24_000, 48_000, pedal(b));
}

#[test]
fn a_clip_end_release_is_superseded_by_a_later_write_on_another_recorded_channel_on_an_internal_instrument() {
    // The instrument hears both channels as one: B's press is the last write there, so A's end
    // does not release it; B's end does.
    let (mut s, t) = instrument_session();
    two_pedal_clips(&mut s, t, 0, 1);
    let heard = play(&s, t, 512, 80_000);
    assert_eq!(pedals(&heard), [(0, 127), (72_000, 0)]);
}

#[test]
fn a_clip_end_release_compares_resolved_channels_on_an_external_destination() {
    let run = |channel: MidiOutChannel| {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        two_pedal_clips(&mut s, t, 0, 1);
        s.track_mut(t).unwrap().midi_output = MidiOutput::External { port: MidiOutPort::default(), channel, offset_ms: 0.0 };
        let mut got = Vec::new();
        external_midi_events(&s, s.track(t).unwrap(), 0, 80_000, false, |e| got.push((e.offset, e.message().to_vec())));
        got
    };
    // As recorded: two destination channels, two pedals, each released at its own clip's end.
    assert_eq!(
        run(MidiOutChannel::AsRecorded),
        [(0, vec![0xB0, 64, 127]), (24_000, vec![0xB1, 64, 127]), (48_000, vec![0xB0, 64, 0]), (72_000, vec![0xB1, 64, 0])]
    );
    // Both forced to channel 4: one pedal there, released once, at the end of the clip that
    // wrote it last.
    assert_eq!(run(MidiOutChannel::Channel(3)), [(0, vec![0xB3, 64, 127]), (24_000, vec![0xB3, 64, 127]), (72_000, vec![0xB3, 64, 0])]);
}

#[test]
fn a_program_change_at_a_clip_start_applies_to_its_first_note_on_an_external_destination() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
    let seq = Sequence { notes: vec![note(60, 0, 480)].into(), ctrls: vec![ctrl(0, CtrlKind::Program, 30)] };
    add_clip(&mut s, t, 24_000, 24_000, seq);
    s.track_mut(t).unwrap().midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
    let mut got = Vec::new();
    external_midi_events(&s, s.track(t).unwrap(), 23_808, 512, false, |e| got.push((e.offset, e.message().to_vec())));
    assert_eq!(got, [(192, vec![0xC0, 30]), (192, vec![0x90, 60, 100])]);
}
