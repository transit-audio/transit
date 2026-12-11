//! A VST3 instrument's extra output buses (ADR 0068, installment M3).
//!
//! - **Description** ([`Plugin::outputs`]): every audio output bus after the main one (bus 0) that
//!   gets buffers (the first 64, #298), in bus order, keyed by its bus index (VST3 has no stable
//!   bus id), with its declared name and the width the negotiation left it (mono, stereo or wider:
//!   transit never asks for another width, `Instance::configure`). Read at every activation, on
//!   the main thread, so a layout the plug-in changed (`kIoChanged`) is described as it now plays.
//! - **Activation follows the route** (decision 4.1): the mix hands the routed set to the instance
//!   every block ([`Plugin::route_outputs`], audio thread, one atomic swap). A changed set raises a
//!   request the main thread services like a `kIoChanged` (decision 4.2): it holds the instance,
//!   deactivates it, activates the main bus, the sidechain bus and exactly the routed output buses,
//!   and reactivates it, its state kept; the audio side meanwhile skips its blocks, so the main
//!   output and every taken output fade to silence and fade back in after. The set handed before the
//!   first `prepare` (the instance spec, decision 4.5) is simply in force for it: no request.
//! - **Processing**: one `process` call writes the main bus and every bus; each taken output is
//!   copied from its bus channel for channel. A tap reads silence where the bus is not active (not
//!   routed, refused by the plug-in, or gone after a layout change), past the bus's channels, or
//!   where the plug-in set the channel's output `silenceFlags` bit. Active buses nobody reads this
//!   block (a frozen receiver's) keep their own buffers here, as VST3 requires.

use super::*;
use crate::ffi::Layout;
use transit_dsp::{OutputDesc, OutputSet, OutputTap};

/// The extra outputs a configuration declares (see the module docs).
pub(super) fn descriptions(layout: &Layout) -> Vec<OutputDesc> {
    layout
        .outputs
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, &channels)| OutputDesc {
            index: u32::try_from(i).unwrap_or(u32::MAX),
            id: None,
            name: layout.output_names.get(i).cloned().unwrap_or_default(),
            channels: u16::try_from(channels).unwrap_or(u16::MAX),
        })
        .collect()
}

impl Shared {
    /// The audio side's routed set: a change asks the main thread to re-prepare (no allocation).
    pub(super) fn route(&self, outputs: OutputSet) {
        if self.routed.swap(outputs.bits(), Ordering::AcqRel) != outputs.bits() {
            self.outputs_changed.store(true, Ordering::Release);
        }
    }
}

impl Vst3Plugin {
    /// Copies `n` frames of each taken output from its bus into `tap.buf[c][start..start + n]`
    /// (see the module docs for when a tap reads silence). Allocation-free.
    pub(super) fn write_taps(core: &Core, taps: &mut [OutputTap], start: usize, n: usize) {
        for tap in taps.iter_mut() {
            let bus = tap.index as usize;
            let active = bus > 0 && core.active_outputs & 1u64.checked_shl(tap.index).unwrap_or(0) != 0;
            let bc = if active { core.outputs.channels(bus) } else { 0 };
            let silent = core.outputs.silence_of(bus);
            for (c, dst) in tap.buf.iter_mut().enumerate() {
                let Some(dst) = dst.get_mut(start..start + n) else { continue };
                let quiet = c >= bc || u32::try_from(c).ok().and_then(|c| 1u64.checked_shl(c)).is_some_and(|b| silent & b != 0);
                match core.outputs.channel(bus, c).and_then(|s| s.get(..n)).filter(|_| !quiet) {
                    Some(src) => dst.copy_from_slice(src),
                    None => dst.fill(0.0),
                }
            }
        }
    }

    /// Zeroes `start..frames` of every taken output (a processing error: the rest of the block).
    pub(super) fn silence_taps_from(taps: &mut [OutputTap], start: usize, frames: usize) {
        for dst in taps.iter_mut().flat_map(|t| t.buf.iter_mut()) {
            if let Some(dst) = dst.get_mut(start..frames) {
                dst.fill(0.0);
            }
        }
    }

    /// A block the plug-in is not called for, on the taken outputs: each fades out from its last
    /// sample as the main output does ([`Gate`], same length and curve); one without a gate (a bus
    /// declared only after a layout change since the last `prepare`) is silent.
    pub(super) fn skip_taps(&mut self, taps: &mut [OutputTap], frames: usize) {
        for tap in taps.iter_mut() {
            match self.tap_gates.get_mut(tap.index as usize) {
                Some(g) => {
                    let ch = tap.buf.len();
                    g.skip(&mut tap.buf, ch, frames);
                }
                None => transit_dsp::silence_taps(std::slice::from_mut(tap), frames),
            }
        }
    }

    /// A processed block on the taken outputs: the fade back in after skipped blocks.
    pub(super) fn taps_processed(&mut self, taps: &mut [OutputTap], frames: usize) {
        for tap in taps.iter_mut() {
            if let Some(g) = self.tap_gates.get_mut(tap.index as usize) {
                let ch = tap.buf.len();
                g.processed(&mut tap.buf, ch, frames);
            }
        }
    }

    /// One gate per output bus (index 0 unused), at the rate `prepare` set (main thread).
    pub(super) fn size_tap_gates(&mut self, buses: usize, sample_rate: f64) {
        self.tap_gates.resize_with(buses, Gate::new);
        self.tap_gates.iter_mut().for_each(|g| g.set_rate(sample_rate));
    }
}
