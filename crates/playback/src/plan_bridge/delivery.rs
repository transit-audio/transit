//! One immutable bank per plan: its generation and slot keys never change.
use std::sync::atomic::{AtomicU8, Ordering};
use transit_mix::{INSTRUMENT_SLOT, MixEngine, ParameterDelivery, PlanGeneration};
use transit_model::{Session, TrackId};

pub(super) struct Bank {
    generation: PlanGeneration,
    slots: Vec<((TrackId, usize), AtomicU8)>,
}

impl Bank {
    pub(super) fn bytes(session: &Session) -> usize {
        session
            .tracks
            .iter()
            .map(|t| t.mixer.inserts.len() + usize::from(t.instrument.is_some()) + t.midi_effects.iter().filter(|fx| fx.is_hosted()).count())
            .sum::<usize>()
            .saturating_mul(size_of::<((TrackId, usize), AtomicU8)>())
    }

    pub(super) fn new(session: &Session, generation: PlanGeneration) -> Self {
        let mut slots = Vec::with_capacity(Self::bytes(session) / size_of::<((TrackId, usize), AtomicU8)>());
        for t in &session.tracks {
            for (i, ins) in t.mixer.inserts.iter().enumerate() {
                if ins.as_ref().is_some_and(|ins| ins.hardware.is_none()) {
                    slots.push(((t.id, i), AtomicU8::new(0)));
                }
            }
            if t.instrument.is_some() {
                slots.push(((t.id, INSTRUMENT_SLOT), AtomicU8::new(0)));
            }
        }
        // The hosted MIDI effect stages that make an instance (ADR 0064 8.2), by their slot keys: a
        // live state job on one waits for its own acknowledgment, as for an insert.
        if session.tracks.iter().any(|t| t.midi_effects.iter().any(transit_model::MidiEffectSlot::is_hosted)) {
            for (track, slot, _, _) in transit_mix::hosted_instance_keys(session) {
                if transit_mix::midi_fx_of_slot(slot).is_some() {
                    slots.push(((track, slot), AtomicU8::new(0)));
                }
            }
        }
        slots.sort_unstable_by_key(|(key, _)| *key);
        Self { generation, slots }
    }

    pub(super) fn publish(&self, mix: &MixEngine) {
        for ((track, slot), value) in &self.slots {
            let state = match mix.parameter_delivery(*track, *slot) {
                ParameterDelivery::Pending => 0,
                ParameterDelivery::Ready => 1,
                ParameterDelivery::Failed => 2,
            };
            value.store(state, Ordering::Release);
        }
    }

    pub(super) fn get(&self, generation: PlanGeneration, track: TrackId, slot: usize) -> ParameterDelivery {
        if generation == PlanGeneration::EMPTY || generation != self.generation {
            return ParameterDelivery::Pending;
        }
        let value = self
            .slots
            .binary_search_by_key(&(track, slot), |(key, _)| *key)
            .ok()
            .and_then(|i| self.slots.get(i))
            .map_or(0, |(_, value)| value.load(Ordering::Acquire));
        match value {
            1 => ParameterDelivery::Ready,
            2 => ParameterDelivery::Failed,
            _ => ParameterDelivery::Pending,
        }
    }

    pub(super) fn all(&self, generation: PlanGeneration) -> bool {
        generation != PlanGeneration::EMPTY && generation == self.generation && self.slots.iter().all(|(_, value)| value.load(Ordering::Acquire) == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use transit_model::{ChannelFormat, Insert, MidiEffectSlot, TrackKind};

    fn keys(bank: &Bank) -> Vec<(TrackId, usize)> {
        bank.slots.iter().map(|(key, _)| *key).collect()
    }

    /// ADR 0064 HM5: the bank lists a hosted MIDI effect stage that makes an instance by its slot
    /// key, so a live state job on it can wait for its acknowledgment; a session without one lists
    /// exactly the inserts and instruments it listed before, and a stage that makes no instance (a
    /// built-in; a hosted one on a track with no instrument, hand-edited) is not listed.
    #[test]
    fn the_bank_lists_hosted_midi_stages_that_make_an_instance_and_nothing_else_changes() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.instrument = Some(Insert::new("macro_oscillator"));
        tr.mixer.inserts[1] = Some(Insert::new("gain"));
        tr.midi_effects.push(MidiEffectSlot::new("midi_velocity"));
        let audio = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.track_mut(audio).unwrap().midi_effects.push(MidiEffectSlot::new("clap:test.no.instrument"));
        let before = vec![(t, 1), (t, INSTRUMENT_SLOT)];
        let bank = Bank::new(&s, PlanGeneration::EMPTY.checked_next().unwrap());
        assert_eq!(keys(&bank), before, "no hosted stage that makes an instance: the slots as before");
        s.track_mut(t).unwrap().midi_effects.push(MidiEffectSlot::new("clap:test.stage"));
        let bank = Bank::new(&s, PlanGeneration::EMPTY.checked_next().unwrap());
        let stage = transit_mix::midi_fx_slot(1).unwrap();
        assert_eq!(keys(&bank), vec![(t, 1), (t, stage), (t, INSTRUMENT_SLOT)], "the stage at chain position 1, by its key");
        assert!(Bank::bytes(&s) >= bank.slots.len() * size_of::<((TrackId, usize), AtomicU8)>(), "the estimate covers it");
    }
}
