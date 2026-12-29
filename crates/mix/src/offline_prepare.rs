//! An offline render prepared before it is built (ADR 0018, amendment 2026-12-09, sections E.1 and
//! E.3): the hosted instances it needs are listed first, made elsewhere (the plug-in main thread,
//! through the caller's jobs), and handed to [`RenderBuilder::build`]; built-ins are made in the
//! compile, as for [`RangeRender::try_new`]. This crate does not reach the plug-in host, so the
//! polling of those jobs is the caller's (`transit_engine`'s offline render).
//!
//! Between two slices the caller asks [`RangeRender::main_thread_requests_pending`] whether any
//! instance of the render's plan asked for main-thread work (a restart, a callback, a parameter
//! rescan); while one has, it renders nothing more until the plug-in main thread serviced them.

use super::*;
use std::collections::HashMap;

/// An offline render whose hosted instances are not made yet ([`RangeRender::prepare`],
/// [`RangeRender::prepare_paths`], [`prepare_track_pre_fader`]). [`RenderBuilder::hosted`] lists
/// what to make; [`RenderBuilder::build`] compiles the render from what was made.
pub struct RenderBuilder {
    session: Session,
    bus: Option<BusId>,
    range: Range,
    block: usize,
    io: Option<IoMap>,
    hosted: Vec<InstanceSpec>,
    sample_rate: f32,
    max_block: usize,
    /// A track print of a mono track: its left channel is the print.
    mono: bool,
}

impl RangeRender {
    /// [`RangeRender::try_new`] in two steps: the hosted instances to make first, the render
    /// built from them ([`RenderBuilder::build`]).
    #[must_use]
    pub fn prepare(s: &Session, bus: Option<BusId>, range: Range, block: usize) -> RenderBuilder {
        RenderBuilder::new(s.clone(), bus, range, block, None, false)
    }

    /// [`RangeRender::try_new_paths`] in two steps (see [`RangeRender::prepare`]).
    #[must_use]
    pub fn prepare_paths(s: &Session, range: Range, block: usize, io: &IoMap) -> RenderBuilder {
        RenderBuilder::new(s.clone(), None, range, block, Some(io.clone()), false)
    }

    /// Whether an instance of the render's plan (an insert, an instrument, a clip module or a hosted
    /// MIDI effect stage) asked for main-thread work its main thread has not answered yet
    /// ([`Plugin::main_thread_requests_pending`]). Read between two blocks; allocates nothing.
    #[must_use]
    pub fn main_thread_requests_pending(&self) -> bool {
        self.eng.main_thread_requests_pending()
    }

    /// Blocks processed so far, run-in blocks ([`RangeRender::run_in_block`]) included: a caller
    /// that serviced its instances renders a slice before it asks for another service (ADR 0018
    /// E.3).
    #[must_use]
    pub fn slices_rendered(&self) -> usize {
        self.slices
    }

    /// The render's initial latency in samples (the freeze metadata), known after the first block.
    #[must_use]
    pub fn initial_latency(&self) -> usize {
        self.latency
    }

    /// The hosted inserts and instruments of the render's plan that reported a processing error
    /// (ADR 0064, 7.4) at some point: (track, slot) with [`INSTRUMENT_SLOT`] for the instrument.
    /// Read after the last block. Hosted MIDI effect stages report through
    /// [`RangeRender::silent_midi_effects`].
    #[must_use]
    pub fn failed_hosted_slots(&self) -> Vec<(TrackId, usize)> {
        self.eng.failed_hosted_slots()
    }

    /// The plug-ins of the render's plan, built-in or hosted, that put out NaN or infinity and were
    /// taken out: each silenced its strip from its slot to the end of the render (an offline render
    /// never resets the engine). Read after the last block.
    #[must_use]
    pub fn taken_out(&self) -> Vec<TakenOut> {
        self.eng.taken_out()
    }
}

/// A plug-in an offline render took out for putting out NaN or infinity ([`RangeRender::taken_out`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TakenOut {
    pub track: TrackId,
    /// The insert slot, or [`INSTRUMENT_SLOT`].
    pub slot: usize,
    /// The render position of the first such sample (before the render's latency is taken off).
    pub at: Samples,
    /// The signal it was handed was already out of range ([`INPUT_RANGE`]): it is not the cause.
    pub input: bool,
}

/// [`render_track_pre_fader_timed`] in two steps (see [`RangeRender::prepare`]). The render's
/// blocks carry the main mix of the track's print session; [`RenderBuilder::mono`] says when only
/// the left channel is the print.
#[must_use]
pub fn prepare_track_pre_fader(s: &Session, track: TrackId, range: Range) -> RenderBuilder {
    let solo = track_solo_session(s, track);
    // The in-memory ceiling of `render_in_memory_timed`.
    let nch = source_channels(&solo, None);
    let len = usize::try_from(range.len().max(0)).unwrap_or(0).min(MAX_RENDER_SAMPLES / nch.max(1));
    let range = Range::new(range.start, range.start + len as i64);
    RenderBuilder::new(solo, None, range, TRACK_PRINT_BLOCK, None, track_print_is_mono(s, track))
}

impl RenderBuilder {
    fn new(session: Session, bus: Option<BusId>, range: Range, block: usize, io: Option<IoMap>, mono: bool) -> RenderBuilder {
        let target = RangeRender::target_for(&session, block, io.as_ref().map_or(0, |m| m.outputs));
        let hosted = crate::compile::compiled_instance_specs(&session, true).into_iter().filter(|x| is_third_party(&x.id)).collect();
        RenderBuilder { sample_rate: target.sample_rate as f32, max_block: target.block(), session, bus, range, block, io, hosted, mono }
    }

    /// The hosted instances the render needs, each to be created, restored and prepared with
    /// [`RenderBuilder::sample_rate`], [`RenderBuilder::max_block`] and its spec's channel count
    /// (as [`create_instance_for`] does). Empty for a session with no hosted plug-in.
    #[must_use]
    pub fn hosted(&self) -> &[InstanceSpec] {
        &self.hosted
    }

    #[must_use]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    #[must_use]
    pub fn max_block(&self) -> usize {
        self.max_block
    }

    /// The session the render compiles (a track print's own session for [`prepare_track_pre_fader`]).
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The output paths the built render fills after Main's channels ([`RangeRender::sinks`]):
    /// empty unless prepared with [`RangeRender::prepare_paths`].
    #[must_use]
    pub fn sinks(&self) -> Vec<SinkSpec> {
        self.io.as_ref().map(|io| offline_sinks(&self.session, self.block, io)).unwrap_or_default()
    }

    /// A print of a mono track: keep the left channel of each block.
    #[must_use]
    pub fn mono(&self) -> bool {
        self.mono
    }

    /// The range the render covers (a track print's range is capped at [`MAX_RENDER_SAMPLES`]).
    #[must_use]
    pub fn range(&self) -> Range {
        self.range
    }

    /// Compiles the render with `made`: one entry per spec of [`RenderBuilder::hosted`], `None`
    /// for one that could not be made (its slot renders silent). Built-ins are made here. A hosted
    /// slot the compile asks for that `made` does not hold renders silent and is logged: a hosted
    /// plug-in is never created on the calling thread.
    pub fn build(self, made: Vec<(InstanceSpec, Option<NewInstance>)>) -> Result<RangeRender, CompileError> {
        let mut made: HashMap<(TrackId, usize), Option<NewInstance>> = made.into_iter().map(|(spec, inst)| ((spec.track, spec.slot), inst)).collect();
        let (sr, max_block) = (self.sample_rate, self.max_block);
        let mut make = |spec: &InstanceSpec, _: SlotGen| {
            if !is_third_party(&spec.id) {
                return crate::create_instance_for(spec, sr, max_block, || {});
            }
            made.remove(&(spec.track, spec.slot)).unwrap_or_else(|| {
                log::error!("offline render: {} on slot {} was not prepared; its slot renders silent", spec.id, spec.slot);
                None
            })
        };
        RangeRender::build_with(&self.session, self.bus, self.range, self.block, self.io.as_ref(), &mut make)
        // What the compile did not take is dropped here: a hosted instance goes back to its thread.
    }
}

impl MixEngine {
    /// See [`RangeRender::main_thread_requests_pending`]. Clip modules are built-ins and ask for
    /// nothing.
    pub(crate) fn main_thread_requests_pending(&self) -> bool {
        let Some(p) = self.plan.as_deref() else { return false };
        let pending = |slot: &Option<crate::PluginSlot>| slot.as_ref().is_some_and(|s| s.plugin.main_thread_requests_pending());
        p.tables.strips.iter().any(|st| st.plugins.iter().any(pending) || pending(&st.instrument) || st.midi_fx.iter().any(pending))
    }

    /// See [`RangeRender::taken_out`].
    pub(crate) fn taken_out(&self) -> Vec<TakenOut> {
        let mut out = Vec::new();
        let Some(p) = self.plan.as_deref() else { return out };
        for st in &p.tables.strips {
            let slots = st.plugins.iter().enumerate().chain(std::iter::once((INSTRUMENT_SLOT, &st.instrument)));
            for (slot, cell) in slots {
                if let Some(x) = cell.as_ref().and_then(|s| s.invalid) {
                    out.push(TakenOut { track: st.id, slot, at: x.at, input: x.input });
                }
            }
        }
        out
    }

    /// See [`RangeRender::failed_hosted_slots`].
    pub(crate) fn failed_hosted_slots(&self) -> Vec<(TrackId, usize)> {
        let mut out = Vec::new();
        let Some(p) = self.plan.as_deref() else { return out };
        // A plug-in out for NaN or infinity is reported by `taken_out`, with where it happened.
        let failed = |s: &Option<crate::PluginSlot>| s.as_ref().is_some_and(|s| (s.failed && s.invalid.is_none()) || s.plugin.process_errors() > 0);
        for st in &p.tables.strips {
            let Some(t) = p.session.track(st.id) else { continue };
            for (i, slot) in st.plugins.iter().enumerate() {
                let hosted = t.mixer.inserts.get(i).and_then(Option::as_ref).is_some_and(|ins| is_third_party(&ins.plugin));
                if hosted && failed(slot) {
                    out.push((st.id, i));
                }
            }
            if t.instrument.as_ref().is_some_and(|ins| is_third_party(&ins.plugin)) && failed(&st.instrument) {
                out.push((st.id, INSTRUMENT_SLOT));
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "offline_prepare_tests.rs"]
mod tests;
