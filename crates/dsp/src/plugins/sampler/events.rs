//! The core path's event queue under ADR 0059 (installment R1-b): the host's events, admitted by
//! the built-ins' ownership ledger ([`Queue`], [`Channels::Notes`]: the core keeps each note's
//! channel but has one sustain pedal, and its All Notes Off, All Sound Off and Reset All
//! Controllers act on every voice; every note-on and sustain press owns its release
//! until the core is handed it, a start is refused only at a full ledger and another event only at
//! a full ordinary allowance, a refusal returns `false` for the mix to count), converted to the
//! core's [`Event`]s. Every note the core gets carries its ledger entry's native id, so the core
//! pairs a note-off with the note-on the ledger matched (the oldest anonymous one of its channel
//! and key, or the one of its own voice id). At the block the queue, kept in time order with
//! arrival order at one offset, is copied into one span and lent to the core; everything in it is
//! handed in that call. Nothing allocates after construction.

use transit_sampler_core::event::{Control, Event, EventKind};

use crate::event::{CC_ALL_NOTES_OFF, CC_ALL_SOUND_OFF, CC_RESET_CONTROLLERS, CC_SUSTAIN, Message, PluginEvent};
use crate::plugins::instrument_queue::builtin::{Channels, QUEUE, Queue};
use crate::plugins::instrument_queue::ledger::Owner;

fn unit7(v: u8) -> f32 {
    f32::from(v.min(127)) / 127.0
}

fn bend(value: u16) -> f32 {
    (f32::from(value.min(16383)) - 8192.0) / 8192.0
}

fn from_cc(cc: u8, value: u8) -> Option<EventKind> {
    Some(match cc {
        1 => EventKind::Control(Control::ModWheel(unit7(value))),
        CC_SUSTAIN => EventKind::Control(Control::Sustain(value >= 64)),
        CC_ALL_SOUND_OFF => EventKind::AllSoundOff,
        CC_ALL_NOTES_OFF => EventKind::AllNotesOff,
        // At its own frame: the pedal lifts, the wheel, bend, channel and note pressure rest.
        CC_RESET_CONTROLLERS => EventKind::ResetControllers,
        _ => return None,
    })
}

/// The core path's reading of a plug-in event: notes with their channel, `id` (the native id of
/// the ledger entry the note starts or releases) and release velocity, the sustain pedal, the mod
/// wheel (7- or 14-bit), pitch bend, channel and poly pressure, All Sound Off, All Notes Off and
/// Reset All Controllers. Anything else is `None`.
pub(super) fn from_event(ev: &PluginEvent, id: i32) -> Option<EventKind> {
    let channel = ev.channel & 0x0F;
    Some(match ev.message {
        Message::NoteOn { key, velocity, .. } => EventKind::NoteOn { channel, key: key.min(127), velocity: velocity.min(127), id },
        Message::NoteOff { key, velocity, .. } => EventKind::NoteOff { channel, key: key.min(127), velocity: velocity.min(127), id },
        Message::PolyPressure { key, value, .. } => EventKind::Control(Control::PolyAftertouch { key: key.min(127), value: unit7(value) }),
        Message::ChannelPressure { value } => EventKind::Control(Control::Aftertouch(unit7(value))),
        Message::Control { cc, value } => from_cc(cc, value)?,
        Message::Control14 { msb: 1, value } => EventKind::Control(Control::ModWheel(f32::from(value.min(16383)) / 16383.0)),
        Message::PitchBend { value } => EventKind::Control(Control::PitchBend(bend(value))),
        _ => return None,
    })
}

/// The fixed queue of core events.
pub(super) struct CoreQueue {
    queue: Queue<EventKind>,
    /// The block's events as one span for the core.
    span: Vec<Event>,
}

impl CoreQueue {
    /// Allocates the queue and the span (off the audio thread).
    pub(super) fn new() -> CoreQueue {
        CoreQueue { queue: Queue::new(Channels::Notes), span: Vec::with_capacity(QUEUE) }
    }

    /// Admits a host event at `offset`; `false` when refused (a note-on at a full ledger, another
    /// event at a full ordinary allowance). Never logs or allocates.
    pub(super) fn admit(&mut self, offset: usize, ev: &PluginEvent) -> bool {
        self.queue.admit(offset, ev, from_event)
    }

    /// The All MIDI Notes Off action (ADR 0059, Decision 4): queued starts cancelled with their
    /// releases, every other note's and pedal's release owed. The core's All Notes Off releases
    /// every voice but leaves the pedal down, so an owed pedal release goes to the core as its own
    /// event.
    pub(super) fn all_notes_off(&mut self) {
        self.queue.panic(EventKind::AllNotesOff, |e| match e.owner {
            Owner::Pedal { .. } => Some(EventKind::Control(Control::Sustain(false))),
            Owner::Note { .. } => None,
        });
    }

    /// The queued events in time order as one span (frames past the block are the core's to clamp).
    pub(super) fn sorted(&mut self) -> &[Event] {
        self.span.clear();
        for it in self.queue.items() {
            if let Some(kind) = it.kind {
                self.span.push(Event::new(u32::try_from(it.offset).unwrap_or(u32::MAX), kind));
            }
        }
        &self.span
    }

    /// The core was handed every queued event in one call: their ledger bookkeeping, then nothing
    /// is queued.
    pub(super) fn handed(&mut self, frames: usize) {
        self.queue.hand_all(frames);
        self.span.clear();
    }

    /// Test seam (feature `testing`): the queue, to observe what the core is handed.
    #[cfg(feature = "testing")]
    pub(super) fn queue_mut(&mut self) -> &mut Queue<EventKind> {
        &mut self.queue
    }

    /// A proven reset (the core's power-on reset): nothing queued, nothing owned.
    pub(super) fn clear(&mut self) {
        self.queue.clear();
        self.span.clear();
    }

    /// The queue (ledger included), for the record and the tests.
    #[cfg(any(test, feature = "testing"))]
    pub(super) fn queue(&self) -> &Queue<EventKind> {
        &self.queue
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.queue.len()
    }

    #[cfg(test)]
    pub(super) fn span_capacity(&self) -> usize {
        self.span.capacity()
    }
}

/// Test seam (feature `testing`): a queued core event's kind in the Sampler's fingerprint, the
/// variant's position, then its fields.
#[cfg(feature = "testing")]
pub(super) fn kind_record(kind: &EventKind, w: &mut transit_state_record::Writer<'_>) {
    let note = |w: &mut transit_state_record::Writer<'_>, tag: u8, channel: u8, key: u8, velocity: u8, id: i32| {
        w.u8(tag);
        w.u8(channel);
        w.u8(key);
        w.u8(velocity);
        w.i32(id);
    };
    match *kind {
        EventKind::NoteOn { channel, key, velocity, id } => note(w, 0, channel, key, velocity, id),
        EventKind::NoteOff { channel, key, velocity, id } => note(w, 1, channel, key, velocity, id),
        EventKind::PadPress { pad, velocity } => {
            w.u8(2);
            w.u8(pad);
            w.u8(velocity);
        }
        EventKind::PadRelease { pad } => {
            w.u8(3);
            w.u8(pad);
        }
        EventKind::Control(c) => {
            w.u8(4);
            match c {
                Control::Sustain(down) => {
                    w.u8(0);
                    w.bool(down);
                }
                Control::ModWheel(x) => {
                    w.u8(1);
                    w.f32(x);
                }
                Control::PitchBend(x) => {
                    w.u8(2);
                    w.f32(x);
                }
                Control::Aftertouch(x) => {
                    w.u8(3);
                    w.f32(x);
                }
                Control::PolyAftertouch { key, value } => {
                    w.u8(4);
                    w.u8(key);
                    w.f32(value);
                }
                Control::Macro { index, value } => {
                    w.u8(5);
                    w.u8(index);
                    w.f32(value);
                }
            }
        }
        EventKind::AllNotesOff => w.u8(5),
        EventKind::AllSoundOff => w.u8(6),
        EventKind::ResetControllers => w.u8(7),
        EventKind::Stop => w.u8(8),
        EventKind::Reset => w.u8(9),
    }
}

/// The delivery log's encoding of the core's events (feature `testing`): notes by their raw MIDI
/// integers with the channel and the ledger entry's native id; pitch bend as the 14-bit value it
/// was read from (`round(x * 8192 + 8192)`); the mod wheel and the macros on the 14-bit scale
/// (`round(x * 16383)`); channel and poly pressure as the 7-bit value they were read from
/// (`round(x * 127)`); the sustain pedal as down or up; the rest by name.
impl crate::plugins::instrument_queue::builtin::Logged for EventKind {
    #[cfg(feature = "testing")]
    fn logged(&self) -> String {
        let n14 = |x: f32| (x * 16383.0).round() as i32;
        let n7 = |x: f32| (x * 127.0).round() as i32;
        match *self {
            EventKind::NoteOn { channel, key, velocity, id } => format!("note-on ch={channel} key={key} vel={velocity} id={id}"),
            EventKind::NoteOff { channel, key, velocity, id } => format!("note-off ch={channel} key={key} vel={velocity} id={id}"),
            EventKind::PadPress { pad, velocity } => format!("pad-press pad={pad} vel={velocity}"),
            EventKind::PadRelease { pad } => format!("pad-release pad={pad}"),
            EventKind::Control(Control::Sustain(down)) => format!("sustain {}", if down { "down" } else { "up" }),
            EventKind::Control(Control::ModWheel(x)) => format!("wheel value14={}", n14(x)),
            EventKind::Control(Control::PitchBend(x)) => format!("bend value={}", (x * 8192.0 + 8192.0).round() as i32),
            EventKind::Control(Control::Aftertouch(x)) => format!("pressure value={}", n7(x)),
            EventKind::Control(Control::PolyAftertouch { key, value }) => format!("poly-pressure key={key} value={}", n7(value)),
            EventKind::Control(Control::Macro { index, value }) => format!("macro index={index} value14={}", n14(value)),
            EventKind::AllNotesOff => "all-notes-off".to_string(),
            EventKind::AllSoundOff => "all-sound-off".to_string(),
            EventKind::ResetControllers => "reset-controllers".to_string(),
            EventKind::Stop => "stop".to_string(),
            EventKind::Reset => "reset".to_string(),
        }
    }
}
