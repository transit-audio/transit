//! MIDI effects: devices that transform a track's instrument events before the instrument
//! (#201, ADR 0036). Ableton's MIDI effects sit before the instrument in the device chain; Logic's
//! MIDI FX slots sit above the instrument slot. Both run them in order, each bypassable, and so
//! does transit.
//!
//! A MIDI effect gets the events of one block, sorted by sample offset, and writes what the
//! instrument (or the next effect) should get into a fixed-capacity [`MidiOut`]. It may move, add,
//! remove or rewrite events and keep state across blocks; an event it writes at an offset at or
//! past the block's length is due in a later block, and the host carries it there. It never
//! allocates, locks or blocks: its state is sized when it is made.
//!
//! The contract an effect keeps:
//!
//! - **Pairing.** Every note-on it lets through gets its note-off: an effect that changes a key
//!   remembers what it did to each sounding note (by voice id, else by channel and key), so a
//!   parameter change while the note sounds cannot leave it hanging.
//! - **Unknown releases pass.** A note-off for a note it never saw (one that started before the
//!   effect was added) goes through unchanged.
//! - **Velocity 1..=127.** A note-on it writes has a velocity of at least 1 (0 would be an off).
//! - **No time passes between blocks.** An event the host sends between blocks (a locate's or a
//!   Stop's releases, a pedal-up at Stop) comes through [`MidiEffect::process_between`]: the
//!   effect writes that event's own consequences and moves no clock, starts no step and checks no
//!   transport jump (ADR 0057, decision 4).
//!
//! The built-ins are values ([`Builtin`]), so the audio thread can make one in place without
//! allocating. Transpose and Velocity rewrite events; the Random Sequencer (#202) generates notes on
//! the transport clock. A hosted MIDI effect (a CLAP note effect) can occupy a slot later through the same
//! [`MidiEffect`] trait, made off the audio thread like any hosted plug-in.

/// A test-only effect that delays every event (feature `testing`): it proves the carry.
#[cfg(feature = "testing")]
pub mod delay;
/// A test-only gated generator (feature `testing`): a host slices' fixture (ADR 0057, P3a).
#[cfg(feature = "testing")]
pub mod gated;
/// A test-only generator and latch (feature `testing`): the host slices' fixture (ADR 0057, P2).
#[cfg(feature = "testing")]
pub mod generator;
/// A test-only latent effect (feature `testing`): the latency slice's fixture (ADR 0057, P4).
#[cfg(feature = "testing")]
pub mod latent;
/// The test-only fixtures' input ledger (feature `testing`; ADR 0057, decision 11).
#[cfg(feature = "testing")]
mod ledger;
/// A test-only owning pass-through (feature `testing`): a host slices' fixture (ADR 0057, P3a, P3b).
#[cfg(feature = "testing")]
pub mod owning;
pub mod random_sequencer;
/// A test-only owning stacker (feature `testing`): a host slices' fixture (ADR 0057, P3b).
#[cfg(feature = "testing")]
pub mod stacker;
pub mod transpose;
pub mod velocity;

use crate::event::PluginEvent;
use crate::{PluginInfo, Transport};

/// One event of a block: its sample offset from the block start and the event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimedEvent {
    pub offset: u32,
    pub event: PluginEvent,
}

impl TimedEvent {
    /// A placeholder for fixed storage.
    pub const EMPTY: TimedEvent = TimedEvent {
        offset: 0,
        event: PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message: crate::event::Message::Program { program: 0 } },
    };
}

/// Where a MIDI effect writes its events: a fixed buffer or the host's bounded sink policy.
/// Refusals ([`MidiOut::push`] returns false) are counted in either mode.
pub struct MidiOut<'a> {
    buf: &'a mut [TimedEvent],
    sink: Option<&'a mut dyn FnMut(TimedEvent) -> bool>,
    len: usize,
    refused: u32,
    refused_ons: u32,
}

impl<'a> MidiOut<'a> {
    /// An empty output over `buf` (its capacity is `buf.len()`).
    pub fn new(buf: &'a mut [TimedEvent]) -> Self {
        MidiOut { buf, sink: None, len: 0, refused: 0, refused_ons: 0 }
    }

    /// Host-owned bounded output policy. The sink must not allocate, lock, or block.
    /// Its storage, rather than `events()`, holds accepted events.
    pub fn with_sink(sink: &'a mut dyn FnMut(TimedEvent) -> bool) -> Self {
        MidiOut { buf: &mut [], sink: Some(sink), len: 0, refused: 0, refused_ons: 0 }
    }

    /// Writes `event`; false (counted) when the buffer or sink refuses it.
    pub fn push(&mut self, event: TimedEvent) -> bool {
        if let Some(sink) = self.sink.as_mut() {
            let accepted = sink(event);
            if accepted {
                self.len = self.len.saturating_add(1);
            } else {
                self.refuse(event);
            }
            return accepted;
        }
        match self.buf.get_mut(self.len) {
            Some(slot) => {
                *slot = event;
                self.len += 1;
                true
            }
            None => {
                self.refuse(event);
                false
            }
        }
    }

    fn refuse(&mut self, event: TimedEvent) {
        self.refused = self.refused.saturating_add(1);
        if matches!(event.event.message, crate::event::Message::NoteOn { .. }) {
            self.refused_ons = self.refused_ons.saturating_add(1);
        }
    }

    /// Note-ons refused either by the output policy or the effect's own schedule.
    #[must_use]
    pub fn refused_ons(&self) -> u32 {
        self.refused_ons
    }

    /// Counts note-ons refused by an effect's own bounded schedule.
    pub fn add_refused_ons(&mut self, n: u32) {
        self.add_refused(n);
        self.refused_ons = self.refused_ons.saturating_add(n);
    }

    /// The events written to a slice so far, in write order; empty for a host-owned sink.
    #[must_use]
    pub fn events(&self) -> &[TimedEvent] {
        self.buf.get(..self.len).unwrap_or_default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Counts `n` events the effect itself refused for want of room (the Random Sequencer's full
    /// schedule), so they show in the chain's overflow figure.
    pub fn add_refused(&mut self, n: u32) {
        self.refused = self.refused.saturating_add(n);
    }

    /// Events refused for want of room.
    #[must_use]
    pub fn refused(&self) -> u32 {
        self.refused
    }
}

/// A MIDI effect (see the module documentation for the contract).
pub trait MidiEffect: Send {
    /// Its description: id, name and parameters (`is_instrument` false, never in the insert menu).
    fn info(&self) -> &'static PluginInfo;
    /// Forgets every sounding note and any state (Stop, or the chain changed).
    fn reset(&mut self);
    /// Sets a parameter (clamped into range; NaN becomes the default). `false` if `id` is unknown.
    fn set_param(&mut self, id: &str, value: f32) -> bool;
    fn param(&self, id: &str) -> Option<f32>;
    /// The transport for the next block, given before `process` (generators follow the tempo).
    fn set_transport(&mut self, _transport: &Transport) {}
    /// The session's sample rate, given before `process` with the transport (generators turn beats
    /// into sample offsets).
    fn set_sample_rate(&mut self, _sample_rate: f64) {}
    /// Transforms one block: `input` is sorted by offset, each below `frames`. Writes to `out`;
    /// an offset at or past `frames` is due in a later block.
    fn process(&mut self, input: &[TimedEvent], out: &mut MidiOut<'_>, frames: u32);
    /// Events sent between blocks, in a call in which no time passes (ADR 0057, decision 4;
    /// #559): every input event is at offset 0. The effect applies each event's own consequences,
    /// written at offset 0 (an offset past 0 is due that many frames after the next block's
    /// start), and moves no clock, starts no step, emits nothing scheduled for later and checks
    /// no transport jump; the transport and parameters are still the last block's. An effect
    /// with no clock or schedule may run its `process` over one frame.
    fn process_between(&mut self, input: &[TimedEvent], out: &mut MidiOut<'_>);
    /// The latency it asks for, in samples at the sample rate last given (ADR 0057, decision 7):
    /// how much earlier than its input it may place a note, which delay compensation then gives
    /// the track. A function of its parameters and the sample rate, defined once both are set,
    /// before the first `process`. The default reports none.
    fn latency(&self) -> usize {
        0
    }
    /// The latency the adopted plan compensates for this effect, given by the host after its
    /// parameters and the sample rate and before `process` (ADR 0057, decision 7: deferred
    /// activation). An effect whose timing depends on its latency plays with this figure, never
    /// with one no plan has compensated yet. The default does nothing.
    fn set_provisioned_latency(&mut self, _samples: usize) {}
    /// Test seam (feature `testing`; ADR 0029, amendment for #742, section 12): the effect's state
    /// record, as [`crate::Plugin::fingerprint`]. The default writes no state.
    #[cfg(feature = "testing")]
    fn fingerprint(&self, _w: &mut transit_state_record::Writer<'_>) {}
    /// Test seam (feature `testing`, #742): the entry declares its record complete, as
    /// [`crate::Plugin::print_complete`]. The default: not complete.
    #[cfg(feature = "testing")]
    fn print_complete(&self) -> bool {
        false
    }
    /// Test seam (feature `testing`, #742): sets the state from a record, as
    /// [`crate::Plugin::restore_print`]. The default: refused.
    #[cfg(feature = "testing")]
    fn restore_print(&mut self, _r: &mut transit_state_record::Reader<'_>) -> bool {
        false
    }
}

/// The built-in MIDI effects, in menu order.
pub static REGISTRY: &[&PluginInfo] = &[&transpose::TRANSPOSE_INFO, &velocity::VELOCITY_INFO, &random_sequencer::RANDOM_SEQUENCER_INFO];

/// The description of built-in MIDI effect `id`.
#[must_use]
pub fn info(id: &str) -> Option<&'static PluginInfo> {
    REGISTRY.iter().copied().find(|i| i.id == id)
}

/// A built-in MIDI effect by value: made in place on the audio thread without allocating.
// Boxing the large variant would allocate on the audio thread when a chain edit makes one; every
// slot is sized for the largest effect on purpose.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug)]
pub enum Builtin {
    Transpose(transpose::Transpose),
    Velocity(velocity::Velocity),
    RandomSequencer(random_sequencer::RandomSequencer),
    #[cfg(feature = "testing")]
    Delay(delay::Delay),
    #[cfg(feature = "testing")]
    Generator(generator::Generator),
    #[cfg(feature = "testing")]
    Owning(owning::Owning),
    #[cfg(feature = "testing")]
    Gated(gated::Gated),
    #[cfg(feature = "testing")]
    Stacker(stacker::Stacker),
    #[cfg(feature = "testing")]
    Latent(latent::Latent),
}

impl Builtin {
    /// The built-in with registry id `id`, at its defaults.
    #[must_use]
    pub fn new(id: &str) -> Option<Self> {
        if id == transpose::TRANSPOSE_INFO.id {
            Some(Builtin::Transpose(transpose::Transpose::new()))
        } else if id == velocity::VELOCITY_INFO.id {
            Some(Builtin::Velocity(velocity::Velocity::new()))
        } else if id == random_sequencer::RANDOM_SEQUENCER_INFO.id {
            Some(Builtin::RandomSequencer(random_sequencer::RandomSequencer::new()))
        } else {
            #[cfg(feature = "testing")]
            if id == delay::DELAY_INFO.id {
                return Some(Builtin::Delay(delay::Delay::default()));
            }
            #[cfg(feature = "testing")]
            if id == generator::GENERATOR_INFO.id {
                return Some(Builtin::Generator(generator::Generator::default()));
            }
            #[cfg(feature = "testing")]
            if id == owning::OWNING_INFO.id {
                return Some(Builtin::Owning(owning::Owning::default()));
            }
            #[cfg(feature = "testing")]
            if id == gated::GATED_INFO.id {
                return Some(Builtin::Gated(gated::Gated::default()));
            }
            #[cfg(feature = "testing")]
            if id == stacker::STACKER_INFO.id {
                return Some(Builtin::Stacker(stacker::Stacker::default()));
            }
            #[cfg(feature = "testing")]
            if id == latent::LATENT_INFO.id {
                return Some(Builtin::Latent(latent::Latent::default()));
            }
            None
        }
    }

    pub fn effect(&mut self) -> &mut dyn MidiEffect {
        match self {
            Builtin::Transpose(x) => x,
            Builtin::Velocity(x) => x,
            Builtin::RandomSequencer(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Delay(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Generator(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Owning(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Gated(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Stacker(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Latent(x) => x,
        }
    }

    #[must_use]
    pub fn effect_ref(&self) -> &dyn MidiEffect {
        match self {
            Builtin::Transpose(x) => x,
            Builtin::Velocity(x) => x,
            Builtin::RandomSequencer(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Delay(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Generator(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Owning(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Gated(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Stacker(x) => x,
            #[cfg(feature = "testing")]
            Builtin::Latent(x) => x,
        }
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;
    use crate::event::{Message, NoteId};

    pub(crate) fn on(offset: u32, voice: i32, key: u8, velocity: u8) -> TimedEvent {
        TimedEvent { offset, event: PluginEvent { channel: 0, note_id: voice, message: Message::NoteOn { key, velocity, id: NoteId::NONE } } }
    }

    pub(crate) fn off(offset: u32, voice: i32, key: u8) -> TimedEvent {
        TimedEvent { offset, event: PluginEvent { channel: 0, note_id: voice, message: Message::NoteOff { key, velocity: 0, id: NoteId::NONE } } }
    }

    pub(crate) fn run(fx: &mut dyn MidiEffect, input: &[TimedEvent]) -> Vec<TimedEvent> {
        let mut buf = [TimedEvent::EMPTY; 256];
        let mut out = MidiOut::new(&mut buf);
        fx.process(input, &mut out, 256);
        out.events().to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_makes_every_built_in() {
        for info in REGISTRY {
            let mut b = Builtin::new(info.id).unwrap();
            assert_eq!(b.effect().info().id, info.id);
            assert!(!info.is_instrument);
            for p in info.params {
                assert_eq!(b.effect_ref().param(p.id), Some(p.default), "{} {}", info.id, p.id);
                assert!(b.effect().set_param(p.id, f32::NAN));
                assert_eq!(b.effect_ref().param(p.id), Some(p.default), "NaN is the default");
                assert!(b.effect().set_param(p.id, f32::INFINITY));
                assert_eq!(b.effect_ref().param(p.id), Some(p.max));
            }
            assert!(!b.effect().set_param("nope", 1.0));
        }
        assert!(Builtin::new("eq7").is_none());
        assert!(REGISTRY.iter().all(|i| crate::plugins::REGISTRY.iter().all(|p| p.id != i.id)), "MIDI effect ids are their own");
    }

    #[test]
    fn a_full_output_refuses_and_counts() {
        let mut buf = [TimedEvent::EMPTY; 2];
        let mut out = MidiOut::new(&mut buf);
        let e = test_util::on(0, 1, 60, 100);
        assert!(out.push(e) && out.push(e));
        assert!(!out.push(e));
        assert_eq!((out.len(), out.refused()), (2, 1));
    }
}
