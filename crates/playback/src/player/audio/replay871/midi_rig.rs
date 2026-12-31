//! Live MIDI into the DAW's callback for the replay: a registered source, the MIDI action lane the
//! callback services (`Audio::service_midi`, `player/audio.rs` around 878-960: the packet's host
//! arrival mapped to an output frame by the snapshot's map, else the consumed ordinal, marked
//! approximate) and the capture a recording pass keeps. Set up as the MIDI tests' rig sets it up
//! (`player/audio/midi/tests.rs`, `Rig::new`).
use super::super::tests::fill;
use super::super::*;
use super::{Event, Replay};
use crate::device_clock::service::replay871::opt;
use crate::player::ingress::Packet;
use transit_mix::{EngineEpoch, Message, NoteId, SlotBinding, Source};

pub(super) struct MidiRig {
    _registry: sources::Control,
    lane: action_lane::Control<Packet, ActionResult>,
    token: sources::Token,
    target: Option<SlotBinding>,
    capture: crate::midi_capture::Capture,
    /// Captured events already printed.
    printed: usize,
}

impl MidiRig {
    pub(super) fn new(control: &mut Control<Command, ActionResult>, audio: &mut Audio) -> Self {
        let (mut registry, sources) = sources::pair(&control.sessions.bridge).unwrap();
        let token = registry.register(4).unwrap();
        audio.sources = sources;
        let (lane, midi) = action_lane::pair_with_result(&control.sessions.bridge);
        audio.set_midi(midi);
        // Zero frames: the plan is requested and adopted, no frame is consumed.
        fill(audio, &mut []);
        control.service(&mut super::super::tests::make);
        let (capture, sink) = crate::midi_capture::pair(crate::midi_capture::CAPACITY);
        audio.set_midi_capture(sink);
        Self { _registry: registry, lane, token, target: None, capture, printed: 0 }
    }
}

impl Replay {
    /// `daw.midi host=H key=K on=0|1 seq=N lookahead=L`: a note arriving at host time H, sent on the
    /// MIDI lane; the next render services it.
    pub(super) fn midi(&mut self, e: &Event) {
        let daw = self.daw.as_mut().expect("a DAW");
        let target = daw.control.sessions.active_bindings()[0];
        let rig = daw.midi.as_mut().expect("a session with an instrument");
        rig.target = Some(target);
        let key = u8::try_from(e.u64("key")).unwrap();
        let on = e.get("on") == "1";
        let packet = Packet {
            engine: EngineEpoch(1),
            target,
            source: Source { port: rig.token.port(), generation: rig.token.generation(), channel: 0 },
            message: if on {
                Message::NoteOn { key, velocity: 100, id: NoteId::NONE }
            } else {
                Message::NoteOff { key, velocity: 0, id: NoteId::NONE }
            },
            raw: transit_midi_io::InputEvent {
                host_arrival_ns: e.u64("host"),
                backend_time_us: 0,
                seq: e.u64("seq"),
                bytes: [if on { 0x90 } else { 0x80 }, key, if on { 100 } else { 0 }],
                len: 3,
            },
            stream: crate::live_controllers::Stream { slot: 0, id: 1 },
            lookahead: u32::try_from(e.u64("lookahead")).unwrap(),
            deliver: true,
        };
        rig.lane.send_note(packet, if on { action_lane::NoteKind::On } else { action_lane::NoteKind::Off }).unwrap();
        self.out.push(format!("{} daw.midi sent", e.seq));
    }

    /// After a render: each MIDI packet's result, and each newly captured event.
    pub(super) fn midi_lines(&mut self, seq: u64) {
        let Some(rig) = self.daw.as_mut().and_then(|d| d.midi.as_mut()) else { return };
        while let Some(receipt) = rig.lane.reclaim() {
            self.out.push(format!("{seq} daw.midi-result {:?}", receipt.handler_result));
        }
        rig.capture.poll();
        let events = rig.capture.events();
        for e in &events[rig.printed..] {
            self.out.push(format!("{seq} daw.midi-captured {}", captured(e)));
        }
        rig.printed = events.len();
    }

    /// At a check: every captured event as it stands (a refit never moves one).
    pub(super) fn midi_check(&mut self, seq: u64) {
        let Some(rig) = self.daw.as_mut().and_then(|d| d.midi.as_mut()) else { return };
        rig.capture.poll();
        for e in rig.capture.events() {
            self.out.push(format!("{seq} daw.midi-take {}", captured(e)));
        }
    }
}

fn captured(e: &crate::midi_capture::CapturedEvent) -> String {
    let message = match e.message {
        Message::NoteOn { key, .. } => format!("on:{key}"),
        Message::NoteOff { key, .. } => format!("off:{key}"),
        other => format!("{other:?}"),
    };
    format!(
        "frame={} message={message} approximate={} unmapped={} lead={} press={} ticket={}",
        e.frame,
        e.approximate,
        e.unmapped,
        e.lead,
        e.press,
        opt((e.ticket != 0).then_some(u64::from(e.ticket)))
    )
}
