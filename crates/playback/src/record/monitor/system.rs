//! The System Audio pair of a live input: where it sits, which render endpoint it records, and
//! whether it is heard ([`crate::system_audio::monitoring`]).
//!
//! The pair is recorded and metered whatever the answer: the capture callback feeds the take, the
//! input's history and this ring with it as with any channel. Only what the mix may play differs.
//! A pair that is not heard is withheld where the live input enters the mix (the plan's render
//! asks [`InputRing::withheld_system_channels`] after every read and moves the pair's samples out
//! of the mix's input), so nothing routed from that input can carry it.
//!
//! The state is one atomic, written on the control thread by the output the ring is handed to
//! and read once per block on the audio thread. It starts as not heard, and every code but the
//! one for heard reads as not heard: a ring nobody judged is never played.

use super::InputRing;
use crate::system_audio::{Monitoring, RenderEndpoint};
use std::sync::atomic::Ordering;

/// The channels of the pair.
pub(crate) const PAIR: usize = 2;

/// The state of a ring no output has judged. The codes after `HEARD` are further reasons the
/// pair is not heard; the audio thread tells only `HEARD` from the rest.
pub(super) const NOT_CHECKED: u8 = 0;
const OWN_OUTPUT: u8 = 1;
pub(super) const HEARD: u8 = 2;
const UNKNOWN: u8 = 3;
const ASIO_SESSION: u8 = 4;
const NO_OUTPUT: u8 = 5;

/// The code of an answer, for the pair and for the whole input ([`super::source`]).
pub(super) fn code(monitoring: Monitoring) -> u8 {
    match monitoring {
        Monitoring::NotChecked => NOT_CHECKED,
        Monitoring::Unknown => UNKNOWN,
        Monitoring::AsioSession => ASIO_SESSION,
        Monitoring::NoOutput => NO_OUTPUT,
        Monitoring::OwnOutput => OWN_OUTPUT,
        Monitoring::Heard => HEARD,
    }
}

/// The answer a code stands for.
pub(super) fn answer(code: u8) -> Monitoring {
    match code {
        NOT_CHECKED => Monitoring::NotChecked,
        OWN_OUTPUT => Monitoring::OwnOutput,
        HEARD => Monitoring::Heard,
        ASIO_SESSION => Monitoring::AsioSession,
        NO_OUTPUT => Monitoring::NoOutput,
        // `UNKNOWN`, and any code no state names.
        _ => Monitoring::Unknown,
    }
}

impl InputRing {
    /// The first channel of the System Audio pair this input carries, if it does.
    pub fn system_channel(&self) -> Option<usize> {
        let c = self.system_channel.load(Ordering::Relaxed);
        (c != usize::MAX).then_some(c)
    }

    /// Control thread, before the ring is shared: the input carries System Audio from `channel`.
    pub(crate) fn set_system_channel(&self, channel: usize) {
        self.system_channel.store(channel, Ordering::Relaxed);
    }

    /// Control thread, once, when the loopback capture is attached: the render endpoint it
    /// records (`None`: its stream did not say). Whether the pair is heard is asked again by the
    /// output the ring feeds; until then it is not.
    pub(crate) fn set_system_capture(&self, captured: Option<RenderEndpoint>) {
        self.system_monitoring.store(NOT_CHECKED, Ordering::Release);
        if let Some(captured) = captured {
            let _ = self.system_capture.set(captured);
        }
    }

    /// The render endpoint the pair's capture records, when it is attached and said which.
    pub fn system_capture(&self) -> Option<&RenderEndpoint> {
        self.system_capture.get()
    }

    /// Control thread: what the output this ring feeds made of the pair.
    pub(crate) fn set_system_monitoring(&self, monitoring: Monitoring) {
        self.system_monitoring.store(code(monitoring), Ordering::Release);
    }

    /// Whether the pair is heard, and why not.
    pub fn system_monitoring(&self) -> Monitoring {
        answer(self.system_monitoring.load(Ordering::Acquire))
    }

    /// Audio thread, once per block: the channels of the pair, as (first, count), when the mix
    /// must not play them (the input carries the pair and it is not heard). Two atomic loads.
    pub fn withheld_system_channels(&self) -> Option<(usize, usize)> {
        let first = self.system_channel()?;
        (self.system_monitoring.load(Ordering::Acquire) != HEARD).then_some((first, PAIR))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pair_nobody_judged_is_withheld_and_only_heard_is_not() {
        let ring = InputRing::new(4, 48_000);
        assert_eq!(ring.withheld_system_channels(), None, "an input without the pair withholds nothing");
        ring.set_system_channel(2);
        assert_eq!((ring.system_monitoring(), ring.withheld_system_channels()), (Monitoring::NotChecked, Some((2, 2))), "before any answer");
        ring.set_system_monitoring(Monitoring::Heard);
        assert_eq!((ring.system_monitoring(), ring.withheld_system_channels()), (Monitoring::Heard, None));
        ring.set_system_monitoring(Monitoring::OwnOutput);
        assert_eq!((ring.system_monitoring(), ring.withheld_system_channels()), (Monitoring::OwnOutput, Some((2, 2))));
        // Every reason it is not heard reads back as itself and is withheld.
        for reason in [Monitoring::Unknown, Monitoring::AsioSession, Monitoring::NoOutput, Monitoring::NotChecked] {
            ring.set_system_monitoring(Monitoring::Heard);
            ring.set_system_monitoring(reason);
            assert_eq!((ring.system_monitoring(), ring.withheld_system_channels()), (reason, Some((2, 2))));
        }
        // A code no state names is not heard.
        for stray in [6u8, 0x80, u8::MAX] {
            ring.system_monitoring.store(stray, Ordering::Release);
            assert_eq!((ring.system_monitoring(), ring.withheld_system_channels()), (Monitoring::Unknown, Some((2, 2))), "code {stray}");
        }
    }

    #[test]
    fn attaching_a_capture_asks_for_a_new_answer() {
        let ring = InputRing::new(4, 48_000);
        ring.set_system_channel(2);
        ring.set_system_monitoring(Monitoring::Heard);
        ring.set_system_capture(Some(RenderEndpoint::new("WASAPI", "speakers")));
        assert_eq!(ring.system_capture(), Some(&RenderEndpoint::new("WASAPI", "speakers")));
        assert_eq!(ring.withheld_system_channels(), Some((2, 2)), "an answer made before the capture was known does not stand");
        assert_eq!(ring.system_monitoring(), Monitoring::NotChecked, "it waits for an output to judge it");
    }
}
