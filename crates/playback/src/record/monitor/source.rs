//! Whether the input a ring carries is heard at all, where it may carry the computer's own
//! playback ([`crate::input_source`]). What [`super::system`] does for the System Audio pair, for
//! every channel of the input: the take, the input's history and the armed track's meter get the
//! real samples, and the plan's render moves them out of the mix's input while they are not heard
//! ([`InputRing::withheld_channels`]).
//!
//! The state is one atomic, written on the control thread and read once per block on the audio
//! thread. An input is not heard from the moment its source is set until an output has judged it,
//! and every code but the two for heard reads as not heard. The codes are the pair's
//! ([`super::system`]), and one more for an input the user turned on.
//!
//! What the user turns on belongs to one connection: each hand-over of the input to an output, and
//! each close of either side, starts another one ([`InputRing::connect_input`]), and a choice made
//! for an earlier one is refused.

use super::InputRing;
use super::system::{HEARD, NOT_CHECKED, answer, code};
use crate::input_source::{InputMonitoring, InputSource};
use crate::system_audio::{Monitoring, RenderEndpoint};
use std::sync::atomic::{AtomicU64, Ordering};

/// Heard because the user turned it on for this connection; no other code of the pair's.
const CHOSEN: u8 = 0x40;

/// The connections made in this process; each number is used once, whatever the ring.
static CONNECTIONS: AtomicU64 = AtomicU64::new(0);

impl InputRing {
    /// Control thread, once, before the ring is shared: what the input records. Unless its system's
    /// inputs are plain devices it is not heard until an output has judged it.
    pub(crate) fn set_source(&self, source: InputSource) {
        if source != InputSource::Device {
            self.input_state.store(NOT_CHECKED, Ordering::Release);
        }
        let _ = self.source.set(source);
    }

    /// Control thread: a new connection of this input to an output that opened `output`, or (`None`)
    /// to none. What the user turned on for the one before is gone before anything else can happen
    /// to the input.
    pub(crate) fn connect_input(&self, output: Option<&RenderEndpoint>) {
        let Some(source) = self.source.get().filter(|s| **s != InputSource::Device) else { return };
        self.input_state.store(code(crate::input_source::judge(source, output)), Ordering::Release);
        self.connection.store(CONNECTIONS.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Release);
    }

    /// What the input is heard as and for which connection ([`Monitoring::NotChecked`] until an
    /// output has judged it); `None` for an input that is always heard as the tracks ask.
    pub fn input_monitoring(&self) -> Option<InputMonitoring> {
        self.source.get().filter(|s| s.may_be_withheld())?;
        let state = match self.input_state.load(Ordering::Acquire) {
            CHOSEN => Monitoring::Heard,
            other => answer(other),
        };
        Some(InputMonitoring { state, connection: self.connection.load(Ordering::Acquire) })
    }

    /// Control thread: the user turns monitoring of this input on or off for `connection`. Refused
    /// (`false`, nothing changes) for another connection than the present one, before the first,
    /// and for an input that is not the user's to turn on.
    pub(crate) fn choose_input_monitoring(&self, connection: u64, on: bool) -> bool {
        let ours = self.source.get().is_some_and(InputSource::may_be_withheld);
        if !ours || connection == 0 || connection != self.connection.load(Ordering::Acquire) {
            return false;
        }
        let unknown = code(Monitoring::Unknown);
        let (from, to) = if on { (unknown, CHOSEN) } else { (CHOSEN, unknown) };
        let now = self.input_state.load(Ordering::Acquire);
        if now != from {
            return now == to;
        }
        self.input_state.store(to, Ordering::Release);
        true
    }

    /// Channels of this input that can be withheld from the mix while a plan reads it: what the
    /// meter needs storage for.
    pub(crate) fn withholdable_channels(&self) -> usize {
        if self.source.get().is_some_and(InputSource::may_be_withheld) { self.ch } else { self.system_channel().map_or(0, |_| super::system::PAIR) }
    }

    /// Audio thread, once per block: the channels the mix must not play, as (first, count): the
    /// whole input while it is not heard, else the System Audio pair while that is not
    /// ([`Self::withheld_system_channels`]). At most three atomic loads.
    pub fn withheld_channels(&self) -> Option<(usize, usize)> {
        match self.input_state.load(Ordering::Acquire) {
            HEARD | CHOSEN => self.withheld_system_channels(),
            _ => Some((0, self.ch)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring(source: InputSource) -> std::sync::Arc<InputRing> {
        let ring = InputRing::new(4, 48_000);
        ring.set_source(source);
        ring
    }

    fn state(ring: &InputRing) -> Monitoring {
        ring.input_monitoring().unwrap().state
    }

    #[test]
    fn an_input_is_withheld_whole_until_an_output_has_judged_it() {
        for source in [InputSource::Managed, InputSource::MonitorOf("Speakers".into()), InputSource::Hardware] {
            let ring = ring(source.clone());
            assert_eq!(ring.withheld_channels(), Some((0, 4)), "{source:?}: before any judgment");
            let said = ring.input_monitoring().map(|now| now.state);
            assert_eq!(said, (source != InputSource::Hardware).then_some(Monitoring::NotChecked), "{source:?}: and it says so");
            ring.connect_input(None);
            assert_eq!(ring.withheld_channels(), (source != InputSource::Hardware).then_some((0, 4)), "{source:?}: judged");
        }
        let device = ring(InputSource::Device);
        assert_eq!((device.withheld_channels(), device.input_monitoring()), (None, None));
        device.set_system_channel(2);
        assert_eq!(device.withheld_channels(), Some((2, 2)), "the pair keeps its own rule");
    }

    #[test]
    fn a_choice_holds_for_its_connection_only() {
        let ring = ring(InputSource::Managed);
        assert!(!ring.choose_input_monitoring(0, true), "no output has judged it");
        ring.connect_input(None);
        let first = ring.input_monitoring().unwrap().connection;
        assert!(ring.choose_input_monitoring(first, true));
        assert_eq!((state(&ring), ring.withheld_channels()), (Monitoring::Heard, None));
        assert!(ring.choose_input_monitoring(first, true), "again changes nothing");
        assert!(ring.choose_input_monitoring(first, false));
        assert_eq!((state(&ring), ring.withheld_channels()), (Monitoring::Unknown, Some((0, 4))));
        assert!(ring.choose_input_monitoring(first, true));
        ring.connect_input(None);
        let second = ring.input_monitoring().unwrap().connection;
        assert_eq!((state(&ring), ring.withheld_channels()), (Monitoring::Unknown, Some((0, 4))), "a new connection");
        assert!(!ring.choose_input_monitoring(first, true), "made for the connection before");
        assert_eq!(ring.withheld_channels(), Some((0, 4)));
        assert!(ring.choose_input_monitoring(second, true));
        assert!(!ring.choose_input_monitoring(first, false), "an old untick changes nothing either");
        assert_eq!(state(&ring), Monitoring::Heard);
        // Two rings never share a connection number.
        let other = self::ring(InputSource::Managed);
        other.connect_input(None);
        assert!(!other.choose_input_monitoring(second, true));
    }

    #[test]
    fn the_monitor_of_the_sessions_own_output_is_never_turned_on() {
        let ring = ring(InputSource::MonitorOf("Speakers".into()));
        ring.connect_input(None);
        let before = ring.input_monitoring().unwrap().connection;
        assert!(ring.choose_input_monitoring(before, true), "another output's monitor is the user's choice");
        ring.connect_input(Some(&RenderEndpoint::new("JACK", "Speakers")));
        let now = ring.input_monitoring().unwrap();
        assert_eq!(now.state, Monitoring::OwnOutput, "an earlier choice does not survive it");
        assert!(!ring.choose_input_monitoring(now.connection, true));
        assert_eq!((state(&ring), ring.withheld_channels()), (Monitoring::OwnOutput, Some((0, 4))));
    }

    #[test]
    fn a_code_no_state_names_is_not_heard() {
        let ring = ring(InputSource::Managed);
        for stray in [6u8, 0x41, 0x80, u8::MAX] {
            ring.input_state.store(stray, Ordering::Release);
            assert_eq!((state(&ring), ring.withheld_channels()), (Monitoring::Unknown, Some((0, 4))), "code {stray}");
        }
        // Nor is any reason the pair's codes name, each read back as itself.
        for reason in [Monitoring::NotChecked, Monitoring::OwnOutput, Monitoring::Unknown, Monitoring::AsioSession, Monitoring::NoOutput] {
            ring.input_state.store(code(reason), Ordering::Release);
            assert_eq!((state(&ring), ring.withheld_channels()), (reason, Some((0, 4))), "{reason:?}");
        }
    }

    /// All of a wide input is withheld, and the meter has room for all of it.
    #[test]
    fn every_channel_of_a_wide_input_is_withheld() {
        let wide = InputRing::new(8, 48_000);
        wide.set_source(InputSource::Managed);
        wide.connect_input(None);
        assert_eq!((wide.withheld_channels(), wide.withholdable_channels()), (Some((0, 8)), 8));
    }

    #[test]
    fn a_hardware_input_has_no_choice_to_make() {
        let ring = ring(InputSource::Hardware);
        ring.connect_input(None);
        assert_eq!(ring.input_monitoring(), None);
        let connection = ring.connection.load(Ordering::Acquire);
        assert!(!ring.choose_input_monitoring(connection, false) && ring.withheld_channels().is_none());
    }
}
