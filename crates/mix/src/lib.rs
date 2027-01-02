//! The transit mix engine.
//!
//! [`MixEngine::render_active`] produces one block of the main output for a compiled session at a
//! timeline position: clips (with clip gain and fades) → trim/phase → inserts → pre-fader sends → fader and
//! mute (with automation) → pan → post-fader sends → busses → aux inputs → main → master faders.
//! The same code drives realtime playback and offline bounces, so what you hear is what you get.
//! Steady-state rendering does not allocate.
//!
//! ## Surround
//! The main mix has the format of the session's main output path ([`Session::main_format`]:
//! stereo by default, up to 16 channels such as 7.1.4 or 9.1.6) and every bus has its own format.
//! Channels are in SMPTE / WAV order (L R C LFE Ls Rs …, see
//! [`ChannelFormat::speakers`](transit_model::ChannelFormat::speakers)). Routing a strip into a
//! destination builds a gain matrix per block:
//! - mono/stereo sources into a stereo destination use the stereo pan exactly as before;
//! - into a multichannel destination they use the track's [`SurroundPan`] (pairwise
//!   constant-power panner over the speaker layout, see `transit_dsp::pan::surround_gains`),
//!   or go to L/R with the stereo pan when the track has no surround pan;
//! - sources whose format equals the destination's pass straight through, channel for channel;
//! - other multichannel sources fold to stereo with ITU-R BS.775 coefficients (C and surrounds at
//!   -3 dB, LFE dropped), or map speaker by speaker into other multichannel layouts.
//!
//! ## Plugin instances and threads
//! Hosted third-party plugins (`clap:` / `vst3:` ids, see [`is_third_party`]) are expensive and
//! have main-thread rules; built-in plugins only allocate, but allocating is not allowed on the
//! audio thread either. So every instance is made off the audio thread, by the control thread
//! with [`create_instance`] from [`realtime_instance_specs`] (restoring each hosted insert's
//! stored [`Insert::state`] and calling `prepare` there), or by the [`PlanCompiler`]. Every
//! instance a plan replaces or removes goes back to the control thread in the envelope
//! ([`Retired`]), so plugin destruction never runs on the audio thread either.
//!
//! An instance starts from its stored state; the insert's parameter values are then applied on
//! top before the first block (the session's values are kept in step with the plugin, including
//! edits made in its own editor, so both agree; the state carries everything else). A host reads
//! states back for saving through each instance's [`Plugin::state_reader`], on its UI thread.
//!
//! A built-in instrument's parameter values are applied the same way. The Sampler's kit takes
//! its sources' decoded audio straight from the session's pool, shared and never copied
//! (`sampler_link`).
//!
//! ## Prepared plans
//! An engine made with [`MixEngine::realtime`] never discovers structure on the audio thread.
//! A [`PlanCompiler`] on the control thread turns each Session into a [`PlanEnvelope`] whose
//! tables (strips, plug-in slots, clip effects, busses, main mix, delay lines, parameter
//! storage) are sized and bounded by [`PlanLimits`]. [`MixEngine::adopt_plan`] validates it
//! without changing anything, then only swaps: reused cells (a strip's running state, plug-in
//! slots) move into the new tables, and everything the old plan owned goes back in the same
//! envelope, to be dropped on the control thread at [`PlanCompiler::reclaim`].
//! [`PlanCompiler::compile`] preserves matching instances for edits and Save snapshots within
//! one document. Opening/replacing a document or explicitly restoring its saved state requires
//! [`PlanCompiler::compile_with_mode`] with [`CompileMode::NewDocument`]: every slot is prepared
//! afresh with the incoming state and a new [`SlotGen`]. The render target stays unchanged;
//! playback must preserve this restore intent through coalescing until adoption is confirmed.
//! [`MixEngine::render_active`] renders the active plan, for realtime playback and for offline
//! renders ([`render_range`], [`RangeRender`]) alike.
//!
//! [`Insert::state`]: transit_model::Insert::state
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::ops::Bound;
use std::sync::Arc;
use transit_dsp::event::{CC_HOLD2, CC_SOFT, CC_SOSTENUTO, CC_SUSTAIN};
use transit_dsp::pan::{PanLaw, SpeakerPos, SurroundParams, gains};
use transit_dsp::{Plugin, ProcessStatus, SampleSource, Transport, db_to_gain};
use transit_midi::CtrlKind;
use transit_model::{
    AutoParam, BusId, ChannelFormat, Clip, ClipContent, ClipLoop, IoMap, Route, RouteCycle, RouteScratch, SEND_SLOTS, Session, SourceAudio, Speaker,
    SurroundPan, Track, TrackId, TrackKind,
};
use transit_time::{Range, Samples, TICKS_PER_QUARTER};

mod active;
#[cfg(test)]
mod audit_1212_tests;
mod automation;
/// The external output's controller chase (ADR 0071 C2): what must be in force at a position.
mod chase;
/// Metronome: a short synthesized blip on every beat of the tempo map, accented on beat 1 of
/// each bar. Settings come from `setup.click_countoff` (`click.*` values).
mod click;
#[cfg(test)]
mod click_latency_tests;
#[cfg(test)]
mod clip_direct_tests;
/// The clip gain path per sample (ADR 0058, slice G3).
#[cfg(test)]
mod clip_gain_tests;
#[cfg(test)]
mod clip_loop_tests;
mod clips;
mod compile;
mod containment;
mod continuation;
pub use containment::{Contained, ContainedCause, INPUT_RANGE};
pub use continuation::continuation_overflow_total;
mod delay_line;
#[cfg(test)]
mod disk_tests;
mod events;
mod external;
mod external_midi;
mod external_mute;
/// The fader stage per sample (ADR 0058, slice G1).
mod fader;
#[cfg(test)]
mod fader_tests;
/// Test seam (issue #210): strip state fingerprints.
#[cfg(feature = "testing")]
mod fingerprint;
#[cfg(test)]
mod fm_loop_wrap_tests;
#[cfg(test)]
mod follow_automation_tests;
mod follow_clips;
#[cfg(test)]
mod follow_clips_tests;
#[cfg(test)]
mod follow_midi_tests;
#[cfg(test)]
mod follow_plugin_tests;
#[cfg(test)]
mod frozen_state_tests;
mod gate;
#[cfg(test)]
mod gate_tests;
#[cfg(test)]
mod grab_adoption_tests;
mod graph;
#[cfg(test)]
mod grid_end_tests;
mod hand;
mod hardware;
mod heard;
#[cfg(test)]
mod heard_tests;
mod input_meter;
#[cfg(test)]
mod input_meter_tests;
mod instance;
mod key;
#[cfg(test)]
mod loop_content_tests;
#[cfg(test)]
mod loop_wrap_tests;
mod low_latency;
#[cfg(test)]
mod membership_mute_tests;
#[cfg(test)]
mod mute_lane_tests;
mod pace;
#[cfg(test)]
mod pan_tests;
mod render_path;
#[cfg(test)]
mod send_tests;
#[cfg(test)]
mod solo_group_tests;
#[cfg(test)]
mod solo_safe_tests;
#[cfg(test)]
mod solo_tests;
#[cfg(test)]
mod solo_vca_tests;
#[cfg(test)]
mod vca_control_tests;
pub use low_latency::{SlotLatencies, low_latency_bypass, low_latency_frames};
mod matrix;
mod meter_rms;
#[cfg(test)]
mod meter_rms_tests;
#[cfg(test)]
mod monitor_armed_tests;
mod monitor_gate;
#[cfg(test)]
mod monitor_ramp_tests;
pub use meter_rms::RMS_WINDOW_MS;
use meter_rms::RmsWindow;
use monitor_gate::{MonitorGate, switch_samples};
mod midi;
mod midi_entry;
mod midi_fx;
mod midi_own;
mod mute_causes;
mod note_delay;
mod note_view;
mod offline;
mod parameter_delivery;
pub use parameter_delivery::ParameterDelivery;
#[cfg(test)]
mod device_pages_tests;
#[cfg(test)]
mod midi_latency_tests;
/// #808: a receiving track moved between same-width outputs plays the new one.
#[cfg(test)]
mod output_switch_tests;
/// ADR 0068 installment M1 with sidechain keys: a taken output keys a compressor on an FX channel.
#[cfg(test)]
mod outputs_key_tests;
/// ADR 0068 installment M1: taken instrument outputs in the mix.
#[cfg(test)]
mod outputs_tests;
#[cfg(test)]
mod parameter_delivery_tests;
mod plan;
#[cfg(test)]
mod plan_fault_tests;
#[cfg(test)]
mod plan_instrument_tests;
#[cfg(test)]
mod plan_latency_tests;
#[cfg(test)]
mod plan_ownership_tests;
#[cfg(test)]
mod plan_render_tests;
#[cfg(test)]
mod plan_tests;
mod rack;
mod read_pos;
mod render_pool;
/// ADR 0068 installment M3: the routed outputs handed to the instrument.
#[cfg(test)]
mod route_outputs_tests;
mod routing;
#[cfg(test)]
mod same_time_order_tests;
mod sample_tap;
mod sampler_link;
#[cfg(test)]
mod sampler_link_tests;
mod summing;
#[cfg(test)]
mod synth_level_tests;
pub use sampler_link::{check_sampler_patch, silent_sampler_zones};
/// Test seams (issue #210): muted serial blocks, the deterministic deadline, block views.
#[cfg(feature = "testing")]
mod sched_seam;
mod scope;
mod sink;
mod stamp_ord;
mod strip;
mod strip_pool;
mod tail;
mod tempo_split;
#[cfg(test)]
mod tests;
mod touch;
#[cfg(test)]
mod touch_tests;
mod withheld_input;
#[cfg(test)]
mod withheld_input_tests;
mod write_observe;
#[cfg(test)]
mod write_observe_tests;
/// The independent write oracle (#614, design j.1): reachable only with the `oracle` feature, for
/// the interface's real-writer property; not an API.
#[cfg(any(test, feature = "oracle"))]
#[doc(hidden)]
pub mod write_oracle;
mod write_paths;
mod write_stamp;

use automation::apply_params;
#[cfg(test)]
use automation::transport_at;
pub use chase::{
    BankProgram, BankProgramSent, CHANNEL_COST, CHASE_PER_BLOCK, CHASE_PORTS, CHASE_SCAN_PER_BLOCK, CHASE_TRACKS, ControllerKind, ExternalChase,
    GROUP_PLACES, HISTORY_LOOKS, Jump, PASSES_PER_UNIT, Restore, SCAN_COST, SentState, TRACK_COST, WithheldWhy, any_solo, external_silent, plays_on,
    port_key,
};
#[cfg(feature = "testing")]
pub use chase::{chase_history_clips, chase_passed_events, chase_scanned_events};

/// One clip into a strip buffer, as the plan renders it: reachable only with the `testing` feature,
/// for the tests and the clip-path bench (`examples/clip_path_bench.rs`, ADR 0056 decision 8.8, which
/// builds with the dev-dependency on this crate that turns `testing` on); not an API.
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub use clips::render_clip;
pub use clips::render_clips;
use clips::{clip_fx_params, render_audio_clips};
pub use compile::{CompileError, CompileMode, MIN_DELAY_CAPACITY, PlanCompiler, PlanLimits};
use delay_line::{DelayLine, EdgeTap};
pub use events::{
    Arrival, Due, EngineEpoch, EventLimits, EventOutcome, EventStatus, InstrumentEvent, MAX_OPEN, MAX_PEDALS, MAX_PORTS, Message, NoteId,
    PluginEvent, QUEUE_CAP, RenderFrame, Shed, ShedCounts, Source, TapRecord, TransportEpoch,
};
pub use external::{ExternalReport, ExternalState, external_report};
pub use external_midi::{
    ExternalMidi, external_midi_events, external_midi_events_owned, external_notes_across, external_notes_across_owned, external_notes_at,
};
pub use external_mute::{MuteLanesOf, external_silent_at};
#[cfg(feature = "testing")]
pub use fingerprint::{AudioFact, MidiFact, Nudge, Poison, PrintHasher, StripFacts, StripPrint};
#[cfg(feature = "testing")]
pub use graph::SwitchGuard;
pub use graph::TailWhy;
pub use hardware::{HardwareReport, HardwareState, hardware_report};
pub use heard::{EDGE_CROSSFADE, HeardBlock};
pub use instance::{
    InstanceSpec, NewInstance, create_instance, create_instance_for, create_instance_with, creating_instance, creation_line, hosted_instance_keys,
    instance_specs, realtime_instance_specs,
};
use key::{KeyBank, KeyEnd, KeyIn, KeySpec};
use matrix::{PanSpec, apply_matrix, build_matrix, identity_matrix};
pub use matrix::{fold_down_stereo, itu_stereo_fold};
use midi::{ClipEvent, chase_controllers, notes_across, notes_at, release_edited_clip_notes, schedule_notes};
#[cfg(test)]
use midi::{GRID_ENDS, PEDAL_SCANS, midi_loop_frame, sorted_clip_events, visit_clip_events};
pub use midi::{LoopFrame, clip_as_played, clip_note_ons, loop_frame, loop_frame_in, playback_content_end, sequence_as_played, unroll_midi_loop};
pub use midi::{first_tick, last_tick, left_edge_hides, left_hidden};
pub use midi_fx::{
    MIDI_FX_BLOCK, MIDI_FX_CARRY, MIDI_FX_NOTES, MIDI_FX_RETRY, MidiFxCounts, Silence as StageSilence, SilentStage, note_view_dropped_total,
};
pub use midi_own::{ExternalOwnership, MidiOwnership};
pub use mute_causes::{MutedBy, muted_throughout_by};
pub use offline::{
    MAX_RENDER_SAMPLES, RUN_IN_SECONDS, RangeRender, RenderBuilder, TakenOut, prepare_track_pre_fader, render_bus, render_range,
    render_track_pre_fader, render_track_pre_fader_timed, source_channels,
};
pub use plan::{
    Adoption, DeviceGeneration, EnvelopeState, PlanEnvelope, PlanGeneration, PlanIdentity, PlanStatus, PreparedPlan, RejectReason, Rejected,
    RenderTarget, Retired, SlotBinding, SlotGen,
};
pub use rack::{RACK_SLOT, rack_binding};
pub use render_path::render_path_text;
#[cfg(test)]
use render_pool::flag_value;
use render_pool::{FORCE_SERIAL, PARALLEL_STRIPS, guarded, init_render_switch, run_strips};
pub use render_pool::{
    MAX_RENDER_WORKERS, POOL_HISTOGRAM_BUCKETS, POOL_HISTOGRAM_LIMITS_NS, RENDER_NO_PRIORITY_ENV, RENDER_POOL_ENV, SMALL_PERIOD_MICROS,
    STRIP_DEADLINE_PERCENT_ENV, STRIP_DEADLINE_PERCENT_RANGE, StripFaults, StripFigure, TOP_STRIPS, default_strip_deadline_percent,
    mark_audio_thread, on_audio_thread, resolve_strip_deadline_percent, strip_deadline_override, strip_deadline_share, strip_deadline_text,
    unmark_audio_thread,
};
use routing::{
    MixOut, PdcWalk, is_aux, live, log_loops, main_need, path_need, pdc_visit, processing_order, route_into, strip_channels, strip_format,
};
pub use sample_tap::{READ_MARGIN, SAMPLE_FRAMES, SampleTap};
#[cfg(feature = "testing")]
pub use sched_seam::Mute;
pub use scope::{INSTRUMENT_UID, LiveReading, SCOPE_FRAMES, ScopeHub, ScopeTap};
use sink::Sink;
pub use sink::{MAX_SINK_CHANNELS, SinkPlan, SinkSpec, plan_sinks, unresolved_routes};
pub use stamp_ord::{AppliedOrd, OutputOrd, SourceOrd};
use strip::{LiveInput, StripRender, head_latency, note_insert_latency, process_master, process_strip};
pub use strip_pool::{HELD_SECS, StripFaultsReader};
pub use touch::TOUCH_RETURN_S;
use touch::TouchRamps;
pub use withheld_input::WithheldInput;
pub use write_stamp::{AppId, EvRef, Stage, StampKind, StampLane, WRITE_STAMPS, WriteOmissions, WriteStamp, WriteStamps};

/// Default (stereo) main mix width. The actual width is [`main_channels`].
pub const MAIN_CHANNELS: usize = 2;

/// Widest strip, bus or main mix (9.1.6 / 3rd-order Ambisonics). Wider formats are truncated.
pub const MAX_CHANNELS: usize = 16;

/// Number of channels of a session's main mix.
pub fn main_channels(s: &Session) -> usize {
    s.main_format().channels().clamp(MAIN_CHANNELS, MAX_CHANNELS)
}

/// Slot index used for a track's instrument plugin in [`InstanceSpec`]
/// (insert slots use their index).
pub const INSTRUMENT_SLOT: usize = usize::MAX;

/// First slot index of a track's hosted MIDI effect stages in [`InstanceSpec`] (ADR 0064, 8.2):
/// chain position `i` of the track's own MIDI effects is `MIDI_FX_SLOT + i`, for the
/// [`transit_model::MAX_MIDI_EFFECTS`] positions. The range has its top bit clear, so it is no
/// clip-effect slot, and it is far above every insert index and below [`INSTRUMENT_SLOT`] and
/// [`RACK_SLOT`].
pub const MIDI_FX_SLOT: usize = 1 << (usize::BITS - 2);

/// The key of a track's MIDI effect chain in the plan build's raw latencies
/// ([`SlotLatencies`]): the chain's requested latency (ADR 0057, decision 7), which Low Latency
/// counts on the track's path and never bypasses. Just below [`MIDI_FX_SLOT`], so it is no insert
/// index, no clip-effect slot and no stage's slot.
pub(crate) const MIDI_CHAIN_SLOT: usize = MIDI_FX_SLOT - 1;

/// The slot index of the hosted MIDI effect stage at chain position `index` of a track's own
/// chain ([`MIDI_FX_SLOT`]); `None` past [`transit_model::MAX_MIDI_EFFECTS`].
#[must_use]
pub fn midi_fx_slot(index: usize) -> Option<usize> {
    (index < transit_model::MAX_MIDI_EFFECTS).then_some(MIDI_FX_SLOT + index)
}

/// The chain position a hosted MIDI effect stage's slot index names ([`midi_fx_slot`]).
#[must_use]
pub fn midi_fx_of_slot(slot: usize) -> Option<usize> {
    slot.checked_sub(MIDI_FX_SLOT).filter(|i| *i < transit_model::MAX_MIDI_EFFECTS)
}

/// Hosted third-party plugin ids (CLAP or VST3): created off the audio thread in realtime use.
pub fn is_third_party(id: &str) -> bool {
    id.starts_with(transit_clap_host::ID_PREFIX) || id.starts_with(transit_vst3_host::ID_PREFIX) || id.starts_with(transit_au_host::ID_PREFIX)
}

/// Top bit of a clip-effect slot index (see [`clip_fx_slot`]). Insert slots are small, and
/// [`INSTRUMENT_SLOT`] is never a clip-effect slot.
const CLIP_FX_BIT: usize = 1 << (usize::BITS - 1);
/// Built-in plugins a clip's effect chain is made of (Clip Effects).
const CLIP_EQ: &str = transit_dsp::plugins::eq::EQ7_INFO.id;
const CLIP_COMP: &str = transit_dsp::plugins::dynamics::COMP_INFO.id;

/// The modules of a clip's effect chain with the prefix their parameters carry in the session's
/// `clip_fx.<clip>.` values (`eq.`, `comp.`) and the table each one has. A module runs while any
/// of its parameters is stored; a device stores every value (#753).
#[must_use]
pub fn clip_fx_tables() -> [(&'static str, &'static transit_dsp::PluginInfo); 2] {
    [("eq.", &transit_dsp::plugins::eq::EQ7_INFO), ("comp.", &transit_dsp::plugins::dynamics::COMP_INFO)]
}

/// Slot index of a clip's effect module in [`InstanceSpec`]: its EQ
/// (`comp` false) or its compressor. `None` for a clip id too large to encode (not made by
/// [`Session::new_clip_id`] in practice); such a clip plays without its effects in realtime.
#[must_use]
pub fn clip_fx_slot(clip: u64, comp: bool) -> Option<usize> {
    let clip = usize::try_from(clip).ok().filter(|c| *c < (1 << (usize::BITS - 2)) - 1)?;
    Some(CLIP_FX_BIT | (clip << 1) | usize::from(comp))
}

/// The clip and module ([`clip_fx_slot`]) a slot index names, if it is a clip-effect slot.
fn clip_fx_of_slot(slot: usize) -> Option<(u64, bool)> {
    if slot == INSTRUMENT_SLOT || slot & CLIP_FX_BIT == 0 {
        return None;
    }
    Some((((slot & !CLIP_FX_BIT) >> 1) as u64, slot & 1 == 1))
}

/// Which clip-effect modules (EQ, compressor) a clip's current parameters need.
fn clip_fx_modules(s: &Session, clip: u64) -> (bool, bool) {
    clip_fx_params(s, clip).map_or((false, false), |p| (p.clone().any(|(k, _)| k.starts_with("eq.")), p.clone().any(|(k, _)| k.starts_with("comp."))))
}

/// Meter values for one strip (linear, per channel): the peak, max over the last block, and the
/// RMS over the last [`RMS_WINDOW_MS`], measured from the same blocks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StripMeter {
    /// First two channels (mono strips repeat channel 0), for stereo meters.
    pub peak: [f32; 2],
    /// Every channel of the strip (or of the main mix).
    pub peaks: Vec<f32>,
    /// RMS of the first two channels (mono strips repeat channel 0), like `peak`.
    pub rms: [f32; 2],
    /// RMS of every channel, like `peaks`: the running mean square over [`RMS_WINDOW_MS`] as of
    /// the last block, its square root taken (the reader converts it to dBFS).
    pub rms_channels: Vec<f32>,
    /// Gain reduction of the first dynamics insert, dB.
    pub gain_reduction_db: f32,
    pub plugin_failures: PluginFailures,
    /// The strip is silent because this plug-in was taken out, until the next reset
    /// ([`MixEngine::reset`]) or until a plan without the plug-in is adopted. Kept through
    /// [`StripMeter::zero`].
    pub contained: Option<Contained>,
    /// Render-clock origin of the host block whose sub-block peaks are being accumulated.
    host_frame: Option<u64>,
    /// Each channel's running mean square, prepared with the plan (empty in a reader's copy).
    rms_window: Vec<RmsWindow>,
}

/// How often a strip's plugins were taken out of the signal path for putting out NaN or infinity
/// (`count`, `last`, `last_input`); each stays out, and the strip is silent from its slot on, until
/// the engine is next reset ([`MixEngine::reset`]: playback is stopped or ends).
/// And how often a hosted plug-in newly reported that it failed processing (`errors`,
/// `error_slot`, [`Plugin::process_errors`], #284): its host puts the failed audio out as
/// silence. An effect insert stays in the signal path, so its output returns when the error ends;
/// an instrument is taken out until the next reset, like one that puts out NaN (ADR 0059,
/// Decision 2).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PluginFailures {
    /// It only grows.
    pub count: u32,
    /// The slot of the latest: an insert index or [`INSTRUMENT_SLOT`].
    pub last: usize,
    /// The latest was handed a signal that was already NaN, infinite or far out of range
    /// ([`INPUT_RANGE`]), so it is not the cause. Known for a master's insert and for an insert of
    /// an aux or a group, whose input the mix still holds when the insert fails; false otherwise.
    pub last_input: bool,
    /// Blocks in which a plug-in reported new processing errors. It only grows.
    pub errors: u32,
    /// The slot of the latest error: an insert index or [`INSTRUMENT_SLOT`].
    pub error_slot: usize,
}

impl PluginFailures {
    fn record(&mut self, slot: usize, input: bool) {
        self.count = self.count.wrapping_add(1);
        self.last = slot;
        self.last_input = input;
    }

    /// Records slot `i` when its plug-in reported processing errors since the last look.
    fn note_errors(&mut self, plugin_slot: &mut PluginSlot, i: usize) {
        let errors = plugin_slot.plugin.process_errors();
        if errors != plugin_slot.errors_seen {
            plugin_slot.errors_seen = errors;
            self.errors = self.errors.wrapping_add(1);
            self.error_slot = i;
        }
    }
}

impl StripMeter {
    /// Prepared storage per channel: the peak, the RMS and the running mean square.
    pub(crate) const CHANNEL_BYTES: usize = 2 * size_of::<f32>() + size_of::<RmsWindow>();

    /// A meter of `ch` channels for a plan at `sample_rate`, all storage prepared.
    pub(crate) fn prepared(ch: usize, sample_rate: u32) -> Self {
        StripMeter { peaks: vec![0.0; ch], rms_channels: vec![0.0; ch], rms_window: vec![RmsWindow::new(sample_rate); ch], ..StripMeter::default() }
    }

    /// Zeroes every reading in place, the RMS windows included (fixed storage, nothing freed).
    fn zero(&mut self) {
        self.peak = [0.0; 2];
        self.peaks.fill(0.0);
        self.rms = [0.0; 2];
        self.rms_channels.fill(0.0);
        self.rms_window.iter_mut().for_each(RmsWindow::reset);
        self.gain_reduction_db = 0.0;
        self.plugin_failures = PluginFailures::default();
    }

    fn measure(&mut self, bufs: &[Vec<f32>], frames: usize, gr: f32, host_frame: u64) {
        self.measure_slices(bufs.iter().map(|b| b.get(..frames).unwrap_or(&[])), 0, gr, host_frame);
    }

    /// [`Self::measure`] over one slice per channel (the block's frames of each), so a reading can
    /// come from buffers other than the strip's own (#730, `input_meter`). A channel shorter than
    /// `block` frames (none to read) counts the rest as silence, so its RMS window still moves.
    /// Allocation-free.
    fn measure_slices<'a>(&mut self, chans: impl Iterator<Item = &'a [f32]> + Clone, block: usize, gr: f32, host_frame: u64) {
        let append = self.host_frame == Some(host_frame);
        self.host_frame = Some(host_frame);
        for (p, b) in self.peaks.iter_mut().zip(chans.clone()) {
            let value = peak(b);
            *p = if append { p.max(value) } else { value };
        }
        // Every sub-block is new frames, so each one goes into the window (no append rule).
        for ((r, w), b) in self.rms_channels.iter_mut().zip(self.rms_window.iter_mut()).zip(chans) {
            w.push(b);
            w.push_silence(block.saturating_sub(b.len()));
            *r = w.rms();
        }
        let last = self.peaks.len().saturating_sub(1);
        self.peak = [self.peaks.first().copied().unwrap_or(0.0), self.peaks.get(1.min(last)).copied().unwrap_or(0.0)];
        let last = self.rms_channels.len().saturating_sub(1);
        self.rms = [self.rms_channels.first().copied().unwrap_or(0.0), self.rms_channels.get(1.min(last)).copied().unwrap_or(0.0)];
        self.gain_reduction_db = if append { self.gain_reduction_db.max(gr) } else { gr };
    }
}

/// A bus: its format and one buffer per channel.
struct BusBuf {
    fmt: ChannelFormat,
    buf: Vec<Vec<f32>>,
    /// Complete host block, assembled from tempo-map sub-blocks for bus exports.
    host_buf: Vec<Vec<f32>>,
    /// Delay compensation, this block: the latency every signal summed onto the bus is aligned
    /// to (the slowest path into it), so what reads the bus starts at this latency.
    arrival: usize,
    /// Render position of the first strip that reads the bus this block (`usize::MAX`: none).
    /// A strip at or after it writing here is a routing loop's feedback edge: it is dropped.
    reader: usize,
}

impl BusBuf {
    fn new(fmt: ChannelFormat, buf: Vec<Vec<f32>>) -> Self {
        BusBuf { fmt, host_buf: buf.clone(), buf, arrival: 0, reader: usize::MAX }
    }

    /// Silence the block and forget the last block's delay-compensation pass.
    fn clear(&mut self, frames: usize) {
        for c in self.buf.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        self.arrival = 0;
        self.reader = usize::MAX;
    }
}

/// The plan's busses, sorted by id.
#[derive(Default)]
struct BusTable(Vec<(BusId, BusBuf)>);

impl BusTable {
    fn bus(&self, id: BusId) -> Option<&BusBuf> {
        let i = self.0.binary_search_by_key(&id, |(b, _)| *b).ok()?;
        self.0.get(i).map(|(_, b)| b)
    }
    fn bus_mut(&mut self, id: BusId) -> Option<&mut BusBuf> {
        let i = self.0.binary_search_by_key(&id, |(b, _)| *b).ok()?;
        self.0.get_mut(i).map(|(_, b)| b)
    }
}

/// Parameter maps up to this long are tracked inline in a [`PluginSlot`] (every built-in's is; the
/// Texture Synth's, 131 with its matrix rows, #241, is the longest, then the Modal Voice's, 130 with
/// its matrix rows, #198, then the Macro Oscillator's 123).
const APPLIED_INLINE: usize = 136;

/// The parameter values last pushed to a plugin, in the insert's parameter-map order. Up to
/// [`APPLIED_INLINE`] values live inline, so a slot filled on the audio thread allocates nothing
/// for them; longer maps use heap storage prepared by the compiler.
struct Applied {
    len: usize,
    inline: [f32; APPLIED_INLINE],
    /// Plan mode: `heap` is prepared off the audio thread (see `Attach::Applied`) and never
    /// resized here. A map whose length does not match it pushes the values that fit.
    heap: Vec<f32>,
    /// How often a map did not match the prepared storage.
    mismatch: u32,
}

impl Applied {
    const fn new() -> Self {
        Applied { len: 0, inline: [f32::NAN; APPLIED_INLINE], heap: Vec::new(), mismatch: 0 }
    }

    /// Plan mode: `heap` is the prepared storage (empty for a map that fits inline).
    fn prepared(heap: Vec<f32>) -> Self {
        Applied { len: 0, inline: [f32::NAN; APPLIED_INLINE], heap, mismatch: 0 }
    }

    /// The `n` values, all NaN ("never pushed") when the map's length changed. In plan mode a
    /// long map whose length differs from the prepared storage gets `min(n, storage)` values.
    fn values(&mut self, n: usize) -> &mut [f32] {
        if n != self.len {
            self.len = n;
            if n <= APPLIED_INLINE {
                self.inline.fill(f32::NAN);
            } else {
                self.heap.fill(f32::NAN);
                if self.heap.len() != n {
                    self.mismatch = self.mismatch.saturating_add(1);
                }
            }
        }
        if n <= APPLIED_INLINE { self.inline.get_mut(..n).unwrap_or_default() } else { &mut self.heap }
    }
}

struct PluginSlot {
    raw_latency: Arc<std::sync::atomic::AtomicUsize>,
    /// Read only by the fingerprint test seam.
    #[cfg(feature = "testing")]
    id: String,
    /// Channel count the plugin was prepared for.
    ch: usize,
    plugin: Box<dyn Plugin>,
    /// Last values pushed to the plugin, in the insert's parameter-map order.
    applied: Applied,
    failed: bool,
    /// Where the plug-in put out NaN or infinity, when that is why it is `failed` (an offline
    /// render reports it). Cleared with `failed`.
    invalid: Option<containment::Invalid>,
    /// [`Plugin::process_errors`] when the strip last looked (see [`PluginFailures::note_errors`]).
    errors_seen: u64,
    /// A hosted plugin that has not had its first parameter pass yet (see `apply_values`).
    fresh: bool,
    /// A hosted (third-party) effect insert: it may be left unprocessed while its input is
    /// silent and its [`ProcessStatus`] allows it. Never set for instruments or built-ins.
    suspendable: bool,
    /// Samples of silent input the plugin has processed since its input was last not silent
    /// (how far into its tail it is).
    quiet: usize,
    /// The block the plugin last processed came out silent (true before the first). A plugin
    /// whose output still rings is not suspended.
    output_silent: bool,
    /// A parameter was sent to the plugin and has not reached it yet. Its next block is processed
    /// even while suspended, so the queued change reaches it; cleared only after a block the plugin
    /// ran with nothing left queued ([`Plugin::params_pending`], #78), not by a block its host
    /// skipped.
    woken: bool,
    /// This document has made its parameter pass (reset at every plan adoption).
    parameter_pass: bool,
    /// The slot's identity across plans.
    generation: SlotGen,
    /// The figure the strip's latency sum last counted for this slot (ADR 0072 definition 4 (c)),
    /// apart from `raw_latency`.
    counted: heard::Term,
    /// Plan mode: channel-format code of the strip it was prepared for.
    layout: u16,
    /// Plan mode, instruments: the event queue and the open notes and pedals (F10), prepared by
    /// the compiler. They travel with the instance and retire with it.
    events: Option<Box<events::InstrumentEvents>>,
    /// Fixed pending note storage for this reading insert, prepared on the control thread.
    note_delay: Option<note_delay::NoteDelay>,
    /// Plan mode, hosted MIDI effect stages (ADR 0064 HM2): the stage's scratch audio and ledger,
    /// prepared by the compiler. They travel with the instance and retire with it.
    midi_stage: Option<Box<midi_fx::HostedStore>>,
    /// Plan mode, inserts and instruments: the scope ring the panel reads (see [`ScopeTap`]).
    tap: Option<Arc<ScopeTap>>,
    /// Plan mode, inserts whose plug-in asks for it (`Plugin::wants_sample_tap`): the input ring a
    /// panel's analysis reads (see [`SampleTap`]).
    sample_tap: Option<Arc<SampleTap>>,
}

impl PluginSlot {
    /// A slot for a new instance in slot `slot` ([`INSTRUMENT_SLOT`], an insert index or a
    /// [`clip_fx_slot`]). Hosted plug-ins start `fresh`; hosted effect inserts are suspendable.
    fn new(plugin: Box<dyn Plugin>, id: String, ch: usize, slot: usize) -> Self {
        let third = is_third_party(&id);
        let stage = midi_fx_of_slot(slot).is_some();
        let note_delay = (slot != INSTRUMENT_SLOT && !stage && plugin.reads_track_notes()).then(note_delay::NoteDelay::new);
        PluginSlot {
            raw_latency: Arc::new(std::sync::atomic::AtomicUsize::new(plugin.latency())),
            #[cfg(feature = "testing")]
            id,
            ch,
            plugin,
            applied: Applied::new(),
            failed: false,
            invalid: None,
            errors_seen: 0,
            fresh: third,
            // A hosted MIDI effect stage is never suspended (ADR 0064, 4.5): a generator writes notes
            // with silent input.
            suspendable: third && slot != INSTRUMENT_SLOT && !stage && clip_fx_of_slot(slot).is_none(),
            quiet: 0,
            output_silent: true,
            woken: false,
            parameter_pass: false,
            generation: SlotGen::VACANT,
            counted: heard::Term::default(),
            layout: 0,
            events: None,
            note_delay,
            midi_stage: None,
            tap: None,
            sample_tap: None,
        }
    }
}

struct Strip {
    mode_bypass: Vec<bool>,
    buf: Vec<Vec<f32>>,
    /// Pre-fader copy for pre-fader sends (and pre-fader keys, [`Strip::key_pre`]).
    pre: Vec<Vec<f32>>,
    /// Plan mode: another strip's insert takes a pre-fader key from this one, so `pre` is filled.
    key_pre: bool,
    scratch: Vec<f32>,
    /// The fader stage's per-sample curves (ADR 0058, decision 16): its smoothed level and its gate, in
    /// `f64`, each the plan's largest block (allocated by the compiler, counted in `strip_bytes`).
    /// Scratch for one block: nothing in them carries over, so they stay with the strip shell.
    level: Vec<f64>,
    gate: Vec<f64>,
    plugins: Vec<Option<PluginSlot>>,
    instrument: Option<PluginSlot>,
    /// Plan mode, an instrument track: the instances of its hosted MIDI effect stages, by chain
    /// position of its own chain (ADR 0064, 8.2); empty when it has none.
    midi_fx: Vec<Option<PluginSlot>>,
    /// Plan mode: the latency the plan provisions for each stage of the track's MIDI effect chain
    /// that asks for one (ADR 0057, decision 7; [`midi_fx::latency`]); empty for every chain whose
    /// stages report none. Made by the compiler, never on the audio thread.
    midi_provision: midi_fx::latency::Figures,
    /// Plan mode: the first observation since the last adoption compared each running hosted
    /// MIDI effect stage's observed latency with what the adopted plan provisions for it
    /// (`low_latency::observe_raw`, ADR 0064 HM6). Cleared at every adoption.
    midi_checked: bool,
    /// The instrument's next block starts somewhere new: send it the controllers in effect there.
    chase: bool,
    /// An edit was adopted since the instrument's last block: its clip notes are checked against
    /// the new session ([`midi::release_edited_clip_notes`], #556).
    edited: bool,
    /// The instrument path's ownership of the track's clip events across a tempo re-anchor (ADR
    /// 0066 section 3): transport-scoped, one cursor slot per clip, taken from each adopted plan.
    own: MidiOwnership,
    /// The track's audio continuation across a tempo re-anchor (ADR 0066 sections 2 and 7):
    /// transport-scoped, its offset and clip entries moved with the strip, its suppression flags
    /// taken from each adopted plan.
    cont: continuation::Continuation,
    /// Clock follow: the audio clips sounding while following (transport-scoped, moved with the
    /// strip; cleared by a jump).
    follow: follow_clips::FollowClips,
    /// The gate's and the sends' live state (ADR 0058 G2: the hand gate counters, kept with the
    /// strip and moved with it), and this block's strip gate for its routing.
    gains: gate::StripGains,
    /// The hand ramps' live state (ADR 0058 G4, decision 7): one allocation made with the strip on the
    /// control thread (counted in `strip_bytes`), swapped into the strip that reuses this one.
    ramps: Box<hand::HandRamps>,
    /// Scratch for the summing stages' per-sample gains and pan rows (one chunk, allocated by the
    /// compiler and counted in `strip_bytes`; empty in a strip shell). Nothing in it carries over.
    chunk: Vec<matrix::Chunk>,
    gr: f32,
    /// Per-clip effect chains (Clip Effects) and a scratch buffer to render clips into.
    clip_fx: ClipFxTable,
    clipbuf: Vec<Vec<f32>>,
    /// Total latency of the MIDI effect chain (its provisioned figure), the instrument, the active
    /// inserts and the delays before keyed inserts (samples).
    latency: usize,
    /// Plan mode: the delay of this strip's own signal before each keyed insert (a key that
    /// arrives late, [`KeyBank::align`]).
    key_in: Vec<key::KeyIn>,
    /// Delay compensation (F05): the post-fader and the pre-fader signal, read back by each edge
    /// the strip feeds at that edge's own delay, so every path into a summing point arrives with
    /// the slowest one.
    tap: DelayLine,
    tap_pre: DelayLine,
    /// Scratch for one delayed edge (channels x block).
    outbuf: Vec<Vec<f32>>,
    /// Delay compensation, this block: the latency at the strip's output (the latency its input
    /// arrives with plus its own), and its place in the render order.
    pdc_out: usize,
    pdc_pos: usize,
    /// Each edge's read of the delay lines: 0 the output, 1 + i send i.
    edges: [EdgeTap; SEND_SLOTS + 1],
    /// What the strip's lines, taps and latency terms observed (ADR 0072 definition 4), gathered
    /// on the audio thread after each sub-block.
    heard: heard::StripHeard,
    /// The last counted figures of the strip's own latency terms: a frozen track's chain and the
    /// MIDI effect chain's provisioned latency (the slots, hardware inserts and the External
    /// Instrument keep their own).
    frozen_term: heard::Term,
    midi_term: heard::Term,
    /// Compiled sink indices for output and send edges.
    sink_routes: Vec<Option<usize>>,
    /// Plan mode: the device input channel each strip channel monitors for a named input route
    /// (`Route::Hardware`), resolved by the compiler against the machine's table
    /// ([`transit_model::resolve_input`]; every entry `None` when the route is unavailable). `None`
    /// for any other route. The audio thread reads these indices only: no name lookup, no table.
    input_route: Option<Vec<Option<u16>>>,
    failures: PluginFailures,
    /// The plug-in that silences the strip, while one does ([`containment::contained`]): kept on
    /// the strip, which a render worker may hold, and copied to its meter where the strip is mixed.
    contained: Option<Contained>,
    /// The strip's identity across plans. [`SlotGen::VACANT`] in a strip shell that waits for a
    /// move and in a strip whose state moved out.
    generation: SlotGen,
    /// Plan mode: index of the strip's track in the plan's session.
    track: u16,
    /// Plan mode: the track's id.
    id: TrackId,
    /// Plan mode: channel-format code of `buf`.
    layout: u16,
    /// The strip's meter.
    meter: StripMeter,
    /// Plan mode: the strip's hardware inserts (ADR 0015 section 5), made by the compiler.
    hw: Vec<hardware::HwSlot>,
    /// Plan mode: the External Instrument in the instrument slot (ADR 0020), made by the compiler.
    ext: Option<external::ExtSlot>,
    /// Plan mode: the instrument's taken outputs (ADR 0068 decision 2.2), one planar buffer of the
    /// receiving bus's width and the plan's largest block each, made by the compiler and counted in
    /// its storage measure. The instrument writes them in the same call as its main output; the
    /// strip's routing copies each into the bus in `out_busses` (same order) that its receiving
    /// track reads. Empty for every strip whose instrument feeds no track.
    outs: Vec<transit_dsp::OutputTap>,
    out_busses: Vec<BusId>,
    /// Plan mode: every output the session routes from its instrument (ADR 0068 decision 4.1), a
    /// superset of `outs`' indices (a frozen receiver's or a loop-cut route's output is routed but
    /// not read). Handed to the instrument at the start of every block it renders
    /// ([`Plugin::route_outputs`]), so a host that activates outputs follows a route made or cleared.
    out_set: transit_dsp::OutputSet,
    /// This block's latency at the instrument slot (its MIDI effect chain's provisioned figure and
    /// the instrument's own, ADR 0068 decision 2.5): the arrival of every taken output.
    head: usize,
    /// A panic out of this strip's processing in phase 1, caught by [`guarded`] on the thread that
    /// rendered the strip (moving the box allocates nothing). The render re-raises the first one to
    /// its caller; any other stays here until a later render re-raises it, or leaves with the
    /// strip for the control side (a plan's returned tables, [`MixEngine::into_retired`]). While
    /// it holds one the strip does not render, so nothing overwrites (drops) it.
    panic: Option<Box<dyn std::any::Any + Send>>,
    rendered: strip_pool::Stamp,
    /// Touch mode (#188): the parameters the track holds or returns to their lanes.
    touch: TouchRamps,
    /// An audio track's ramp between its live input and its clips (#730, [`monitor_gate`]).
    monitor: MonitorGate,
    /// A relative grab's origin on the fader stage (ADR 0058 P.8 and P.11, the grab rule).
    grab: crate::fader::GrabState,
    /// The write pass reports' run (ADR 0073 rule 3.10 as amended, item 5): carried across
    /// adoptions with the strip.
    stamp_run: write_stamp::StripRun,
    /// A master's inserts' latency this block as Main is delayed by them (its `latency` with delay
    /// compensation on, the chain's figure `M` counts with it off; ADR 0072 rule 2.16): the delay
    /// after the level stage of every master before it (#614, `D_after`). 0 for every other strip.
    master_chain: usize,
    /// What the strip's routing and its processing executed, for confirmed writes across paths
    /// (#614 design a.6, a.8): made with the strip on the control thread, written by the render,
    /// read by nothing that decides yet. The routing part stays in the table while the strip is
    /// away (with the lines and taps), the processing part moves with the strip.
    obs_route: Box<write_observe::RouteObs>,
    obs_proc: Box<write_observe::ProcObs>,
}

/// Most latency delay compensation handles: 2^20 samples, about 22 s at 48 kHz. A strip reports
/// at most this, whatever its plugins claim, so a bogus value can't stall offline renders.
const MAX_LATENCY: usize = 1 << 20;

/// Clip Effects: an EQ and a compressor per clip, configured from `edit.values`
/// (`clip_fx.<clip>.eq.<param>`, `clip_fx.<clip>.comp.<param>`, `clip_fx.<clip>.gain`).
struct ClipFx {
    eq: Option<ClipModule>,
    comp: Option<ClipModule>,
    /// The clip's parameters use the module this block. A plan keeps a module whose parameters
    /// went away (it is not dropped on the audio thread) until the next plan retires it.
    eq_on: bool,
    comp_on: bool,
    gain_db: f32,
    sr: f32,
    ch: usize,
    /// Consolidation: modules are made when a clip's parameters first need them and dropped when
    /// they no longer do. A plan's chains get their modules from the compiler.
    lazy: bool,
}

/// A clip-effect module, in a slot like an insert's: the plugin id it came with from the host
/// stays with it, so that string is not freed on the audio thread when the module arrives.
type ClipModule = PluginSlot;

/// A strip's clip-effect chains, sorted by clip id, so a lookup neither hashes nor allocates.
#[derive(Default)]
struct ClipFxTable(Vec<(u64, ClipFx)>);

impl ClipFxTable {
    fn get_mut(&mut self, clip: u64) -> Option<&mut ClipFx> {
        let i = self.0.binary_search_by_key(&clip, |(c, _)| *c).ok()?;
        self.0.get_mut(i).map(|(_, fx)| fx)
    }
}

impl Strip {
    fn new() -> Self {
        Strip {
            mode_bypass: Vec::new(),
            buf: Vec::new(),
            pre: Vec::new(),
            key_pre: false,
            scratch: Vec::new(),
            level: Vec::new(),
            gate: Vec::new(),
            plugins: Vec::new(),
            instrument: None,
            midi_fx: Vec::new(),
            midi_provision: Box::new([]),
            midi_checked: false,
            chase: true,
            edited: false,
            own: MidiOwnership::default(),
            cont: continuation::Continuation::default(),
            follow: follow_clips::FollowClips::default(),
            gains: gate::StripGains::default(),
            ramps: Box::default(),
            chunk: Vec::new(),
            gr: 0.0,
            clip_fx: ClipFxTable::default(),
            clipbuf: Vec::new(),
            latency: 0,
            key_in: Vec::new(),
            tap: DelayLine::default(),
            tap_pre: DelayLine::default(),
            outbuf: Vec::new(),
            pdc_out: 0,
            pdc_pos: 0,
            edges: [EdgeTap::default(); SEND_SLOTS + 1],
            heard: heard::StripHeard::default(),
            frozen_term: heard::Term::default(),
            midi_term: heard::Term::default(),
            sink_routes: Vec::new(),
            input_route: None,
            failures: PluginFailures::default(),
            contained: None,
            generation: SlotGen::VACANT,
            track: 0,
            id: TrackId(0),
            layout: 0,
            meter: StripMeter::default(),
            hw: Vec::new(),
            ext: None,
            outs: Vec::new(),
            out_busses: Vec::new(),
            out_set: transit_dsp::OutputSet::NONE,
            head: 0,
            panic: None,
            rendered: strip_pool::Stamp::default(),
            touch: TouchRamps::default(),
            monitor: MonitorGate::default(),
            grab: crate::fader::GrabState::default(),
            stamp_run: write_stamp::StripRun::default(),
            master_chain: 0,
            obs_route: Box::default(),
            obs_proc: Box::default(),
        }
    }
}

/// The click of a record count-in. The transport is parked at the record start while it runs, so
/// the beats come from this grid (project samples), not from the tempo map at the playhead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountInClick {
    /// Project samples of count-in already rendered before the block.
    pub elapsed: Samples,
    /// Samples per beat.
    pub beat: Samples,
    /// Beats per bar; the first beat of each bar is accented.
    pub per_bar: u32,
}

/// Renders sessions. Keep one per playback stream; plugin state persists across blocks.
pub struct MixEngine {
    max_block: usize,
    pub pan_law: PanLaw,
    /// Last rendered position end (to detect seeks).
    last_end: Samples,
    /// Current total compensation delay (samples) of the main mix: the slowest path into it
    /// (instruments, inserts, auxes and busses along the way), plus the master faders' inserts.
    pub latency: usize,
    /// The slowest path into the main mix (before the master faders), this block.
    main_arrival: usize,
    /// Live input for the next block (planar), set by the audio host for input monitoring.
    pub input: Vec<Vec<f32>>,
    /// The channels of `input` withheld from the mix this block: metered, never played
    /// ([`Self::withhold_input`]).
    withheld: WithheldInput,
    /// The live input of the next block was read aligned from the output converter's coordinates
    /// with the #709 converter term in force (ADR 0015, Amendment 2026-11-16, rules 3 and 5), set by
    /// the audio host with `input`: hardware inserts and External Instruments then report their term
    /// figures in that same block, so a latency and its alignment are adopted together.
    pub input_aligned: bool,
    /// Transport stopped: only monitored inputs sound (no clips).
    pub monitor_only: bool,
    /// Clock follow (slice 1 checkpoint 1b): the session samples the next block covers
    /// when the followed rate makes them differ from its frames. Click onsets and MIDI clip events
    /// are placed by musical position inside it; audio clips are silent; the block is not split at
    /// tempo changes. `None` (always outside following): the block covers its frames.
    pub follow_span: Option<i64>,
    /// Recording: record-armed tracks hear their input (auto input).
    pub recording: bool,
    /// Options > Monitor Armed Tracks (a per-machine preference, on by default): a record-armed audio
    /// track hears its live input while stopped and while recording. Off: only Input Monitoring
    /// does; recording is unchanged. Plain flag, set by the host each block.
    pub monitor_armed: bool,
    /// Never leave a hosted effect unprocessed for silent input: every active insert runs every
    /// block. The host sets this while any plug-in editor is open, so an editor never freezes.
    pub no_suspend: bool,
    /// Mix the metronome (Options > Click) into the output. Playback turns this on; offline renders
    /// (bounces, stems, exports) leave it off so the click is never printed into a file.
    pub metronome: bool,
    /// Linear trim on the click level (the transport's metronome control). Not part of the session.
    pub metronome_gain: f32,
    /// While following: whether the click wrote a blip since the start (`click::Follow`).
    click_follow: click::Follow,
    /// A record count-in in progress: the click sounds while the transport is parked (see
    /// [`CountInClick`]), whatever Options > Click says.
    pub count_in: Option<CountInClick>,
    /// Render every strip on the calling thread (tests compare it with the parallel render).
    serial: bool,
    /// The active plan [`MixEngine::render_active`] renders.
    plan: Option<Box<plan::ActivePlan>>,
    /// Instrument events (F10): the epoch, the render clock and the counters.
    events: events::EngineEvents,
    /// The callback's phase marker (#162): written with relaxed stores on the audio thread.
    marker: Option<std::sync::Arc<transit_rt::phase_marker::PhaseMarker>>,
    /// The render workers ([`MixEngine::start_render_workers`]; issue #124, ADR 0029).
    pool: Option<strip_pool::StripPool>,
    /// Overrides the strips' deadline share of the block period ([`MixEngine::set_strip_deadline`]).
    strip_deadline: Option<std::time::Duration>,
    /// The next block's strip deadline from the callback's entry ([`MixEngine::set_block_deadline`]);
    /// taken by the next `render_active`.
    block_deadline: Option<std::time::Instant>,
    /// The heard position's observation (ADR 0072): the sub-block counter and the host block's
    /// report ([`MixEngine::heard_block`]).
    heard: heard::EngineHeard,
    /// The render ordinal and the source positions' pieces (ADR 0058, amendment 2026-12-10, #614):
    /// where each stage reads its lanes behind the latency before it.
    history: read_pos::History,
    /// The write stamp ring's producer, once [`MixEngine::write_stamps`] made it (#614, P.8).
    stamps: Option<write_stamp::StampWriter>,
    /// Test seam (issue #210): the next serial block's muted strips ([`MixEngine::mute_next_block`]).
    #[cfg(feature = "testing")]
    mutes: sched_seam::Mutes,
}

impl MixEngine {
    /// Give the engine the phase marker its render writes (#162). Control thread, before the
    /// engine renders.
    pub fn set_phase_marker(&mut self, marker: std::sync::Arc<transit_rt::phase_marker::PhaseMarker>) {
        self.marker = Some(marker);
    }

    /// Force (or stop forcing) every engine in the process to render its audio-thread strips
    /// serially on the audio thread, never on its render workers. The workers are the default;
    /// `TRANSIT_RENDER_POOL=0` renders serially ([`RENDER_POOL_ENV`]). `force_serial(false)` hands the
    /// strips back to an engine's workers once it has them ([`MixEngine::start_render_workers`]). Takes effect at the next block (a
    /// strip a worker still holds comes back first). Offline renders are not affected.
    pub fn force_serial(on: bool) {
        FORCE_SERIAL.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// True while serial rendering is in effect: off by default (the render workers), on after
    /// [`MixEngine::force_serial`]`(true)` or with `TRANSIT_RENDER_POOL=0` ([`RENDER_POOL_ENV`]).
    #[must_use]
    pub fn serial_forced() -> bool {
        FORCE_SERIAL.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Also reads [`RENDER_POOL_ENV`] on first use (never from the audio thread).
    fn new(max_block: usize) -> Self {
        init_render_switch();
        MixEngine {
            max_block: max_block.clamp(16, 16_384),
            pan_law: PanLaw::Minus3,
            last_end: 0,
            latency: 0,
            main_arrival: 0,
            input: Vec::new(),
            withheld: WithheldInput::default(),
            input_aligned: false,
            monitor_only: false,
            follow_span: None,
            recording: false,
            monitor_armed: true,
            no_suspend: false,
            metronome: false,
            metronome_gain: 1.0,
            click_follow: click::Follow::default(),
            count_in: None,
            serial: false,
            marker: None,
            plan: None,
            events: events::EngineEvents::new(None, EventLimits::default()),
            pool: None,
            strip_deadline: None,
            block_deadline: None,
            heard: heard::EngineHeard::default(),
            history: read_pos::History::default(),
            stamps: None,
            #[cfg(feature = "testing")]
            mutes: sched_seam::Mutes::default(),
        }
    }

    /// Every strip of the active plan.
    fn plan_strips(&mut self) -> impl Iterator<Item = &mut Strip> {
        self.plan.iter_mut().flat_map(|p| p.tables.strips.iter_mut())
    }

    pub fn max_block(&self) -> usize {
        self.max_block
    }

    /// Format of the main mix of the active plan.
    pub fn main_format(&self) -> ChannelFormat {
        self.plan.as_deref().map_or(ChannelFormat::Stereo, |p| p.tables.main_fmt)
    }

    /// Main's block as it was before the metronome click joined it, when the last rendered block
    /// had a click (`None` otherwise: Main itself is the program). The live loudness reads this
    /// so the figure measures the program, as a render does (#399). Real-time safe.
    pub fn program_before_click(&self) -> Option<&[Vec<f32>]> {
        self.plan.as_deref().filter(|p| p.tables.clicked).map(|p| p.tables.pre_click.as_slice())
    }

    /// Forgets the saved program before the click: nothing was rendered, so the live loudness reads
    /// Main itself. Real-time safe.
    pub fn forget_program_before_click(&mut self) {
        if let Some(p) = self.plan.as_deref_mut() {
            p.tables.clicked = false;
        }
    }

    /// Channels of the main mix of the active plan.
    pub fn main_channels(&self) -> usize {
        self.plan.as_deref().map_or(MAIN_CHANNELS, |p| p.tables.main.len())
    }

    /// Play (velocity > 0) or release (velocity 0) `pitch` on a track's instrument at the next
    /// block, outside the clips: the MIDI Editor's audition. Does nothing before a plan is adopted,
    /// nor while a render worker holds the track's strip (an overrun, ADR 0029).
    ///
    /// Superseded by [`MixEngine::queue_event`] (F10), which carries the source, channel, voice
    /// identity and due frame and reserves the release; kept until the Player migrates. Notes
    /// sent here are not tracked: a revocation or seek does not release them.
    pub fn live_note(&mut self, track: TrackId, pitch: u8, velocity: u8) {
        let Some(p) = self.plan.as_deref_mut() else { return };
        let strip = p.tables.strip_of(track).and_then(|i| p.tables.strips.get_mut(i));
        let Some(inst) = strip.and_then(|s| s.instrument.as_mut()) else { return };
        let key = pitch.min(127);
        let message = if velocity > 0 {
            Message::NoteOn { key, velocity: velocity.min(127), id: NoteId::NONE }
        } else {
            Message::NoteOff { key, velocity: 0, id: NoteId::NONE }
        };
        let ev = PluginEvent { channel: 0, note_id: -1, message };
        // Through the instrument's event host when it has one, so the track's inserts that read
        // notes see this note too (#246); the default `Plugin::event` is the same note call.
        match inst.events.as_mut() {
            Some(e) => {
                e.fx.give(inst.plugin.as_mut(), 0, &ev);
            }
            None => {
                inst.plugin.event(0, &ev);
            }
        }
    }

    /// The end of playback (a Stop, a count-in entered while playing, the end of the range):
    /// releases every instrument event source, live and clip (every open note's off and held
    /// pedal's up go to the plug-in), then resets all plugin state. Plug-in hosts
    /// keep those releases through their reset. For a locate or loop wrap during playback use
    /// [`MixEngine::set_transport_epoch`] and the position jump in [`MixEngine::render_active`]
    /// instead, which release only what the clips play (see the `events` module).
    pub fn reset(&mut self) {
        // The render ordinal starts again at 0 and no source position is kept (#614, P.4).
        self.history.clear();
        // The play ends here, not at a later stopped block (#614, P.8): its runs end at their last
        // reads and the Stopped report follows, so a Play applied in the same callback, with no
        // stopped block between, begins a new write.
        if let Some(w) = self.stamps.as_mut() {
            w.stopped();
            // The delay lines are cleared and the render ordinals begin again: what was not
            // presented of the play never will be (#614, confirmed writes).
            w.end_play();
        }
        if let Some(plan) = self.plan.as_deref_mut() {
            render_pool::panic_checkpoint(&mut plan.tables.strips, self.pool.as_ref());
        }
        // A strip a render worker holds is reset when it is back, and nothing deferred for any
        // strip plays after the stop (ADR 0029).
        if let Some(pool) = self.pool.as_mut() {
            pool.mark_away(strip_pool::PENDING_RESET);
            pool.discard_parked();
        }
        for s in self.plan_strips() {
            render_pool::reset_render_state(s);
            s.tap.clear();
            s.tap_pre.clear();
            s.tap.idle();
            s.tap_pre.idle();
        }
        // Meters are fixed storage, zeroed in place.
        if let Some(p) = self.plan.as_deref_mut() {
            for m in p.tables.strips.iter_mut().map(|s| &mut s.meter).chain(std::iter::once(&mut p.tables.main_meter)) {
                m.zero();
            }
            // The clicks on their way to Main go with the delayed music (#801).
            p.tables.click.clear();
        }
    }

    /// Release every held note on every instrument now. Unlike `reset`, this leaves plugin state,
    /// the playback position and note chasing alone, so queued releases still sound out.
    /// Every source is released: queued instrument events are dropped and each open note and
    /// pedal gets its release first (stop and panic).
    pub fn all_notes_off(&mut self) {
        if let Some(pool) = self.pool.as_mut() {
            pool.mark_away(strip_pool::PENDING_NOTES_OFF);
            pool.discard_parked();
        }
        for st in self.plan_strips() {
            render_pool::release_instrument(st);
        }
    }

    /// Give every instrument exactly one processing pass over silence, so a host that delivers
    /// queued events on its next `process` (a `reset` or `all_notes_off` only queues the release)
    /// gets to send them, even when the engine would otherwise not run (playback ended, stopped
    /// with nothing monitoring). `frames` is clamped to `max_block`. Nothing is scheduled, the
    /// position is untouched, inserts do not run, and the output is discarded. Allocation-free.
    pub fn flush_releases(&mut self, frames: usize) {
        let frames = frames.min(self.max_block);
        for st in self.plan_strips() {
            let Some(inst) = st.instrument.as_mut().filter(|i| !i.failed) else { continue };
            // Defensive: the compiler sizes `buf` and `scratch` to `max_block`, but a plug-in must never
            // be handed a buffer shorter than `frames`, so clamp to the shortest one.
            if st.buf.len() >= 2 {
                let frames = frames.min(st.buf.iter().map(Vec::len).min().unwrap_or(0));
                for c in st.buf.iter_mut() {
                    c.iter_mut().take(frames).for_each(|x| *x = 0.0);
                }
                inst.plugin.process(&mut st.buf, frames);
            } else if let Some(c0) = st.buf.first_mut() {
                let mut io = [std::mem::take(c0), std::mem::take(&mut st.scratch)];
                let frames = frames.min(io[0].len()).min(io[1].len());
                for c in io.iter_mut() {
                    c.iter_mut().take(frames).for_each(|x| *x = 0.0);
                }
                inst.plugin.process(&mut io, frames);
                let [a, b] = io;
                *c0 = a;
                st.scratch = b;
            }
        }
    }
}

/// A short key formatted on the stack: lookups made on the audio thread must not allocate.
#[derive(Clone, Copy)]
struct Key {
    buf: [u8; 64],
    len: usize,
}

impl Key {
    /// None when the key doesn't fit.
    fn new(args: std::fmt::Arguments<'_>) -> Option<Key> {
        let mut k = Key { buf: [0; 64], len: 0 };
        std::fmt::Write::write_fmt(&mut k, args).ok()?;
        Some(k)
    }

    fn as_str(&self) -> &str {
        self.buf.get(..self.len).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("")
    }
}

impl std::fmt::Write for Key {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len.checked_add(s.len()).ok_or(std::fmt::Error)?;
        self.buf.get_mut(self.len..end).ok_or(std::fmt::Error)?.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

impl ClipFx {
    fn new(sr: f32, ch: usize, lazy: bool) -> ClipFx {
        ClipFx { eq: None, comp: None, eq_on: false, comp_on: false, gain_db: 0.0, sr, ch, lazy }
    }
    fn make(&self, id: &str) -> Option<ClipModule> {
        transit_dsp::create(id).map(|mut p| {
            p.prepare(self.sr, 16_384, self.ch.max(1));
            PluginSlot::new(p, String::new(), self.ch, CLIP_FX_BIT)
        })
    }
    /// A module runs only while one of its parameters is set. Offline, modules are made and
    /// dropped here accordingly; in a plan the compiler places and retires them.
    fn configure<'a>(&mut self, params: impl Iterator<Item = (&'a str, f32)> + Clone) {
        self.gain_db = 0.0;
        self.eq_on = params.clone().any(|(k, _)| k.starts_with("eq."));
        self.comp_on = params.clone().any(|(k, _)| k.starts_with("comp."));
        if self.lazy {
            if self.eq_on && self.eq.is_none() {
                self.eq = self.make(CLIP_EQ);
            } else if !self.eq_on {
                self.eq = None;
            }
            if self.comp_on && self.comp.is_none() {
                self.comp = self.make(CLIP_COMP);
            } else if !self.comp_on {
                self.comp = None;
            }
        }
        for (k, v) in params {
            if let Some(p) = k.strip_prefix("eq.") {
                if let Some(eq) = &mut self.eq
                    && eq.plugin.param(p) != Some(v)
                {
                    eq.plugin.set_param(p, v);
                }
            } else if let Some(p) = k.strip_prefix("comp.") {
                if let Some(c) = &mut self.comp
                    && c.plugin.param(p) != Some(v)
                {
                    c.plugin.set_param(p, v);
                }
            } else if k == "gain" {
                self.gain_db = v;
            }
        }
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if let Some(eq) = self.eq.as_mut().filter(|_| self.eq_on) {
            eq.plugin.process(io, frames);
        }
        if let Some(c) = self.comp.as_mut().filter(|_| self.comp_on) {
            c.plugin.process(io, frames);
        }
        if self.gain_db.abs() > 1e-6 {
            let g = db_to_gain(self.gain_db);
            for ch in io.iter_mut() {
                ch.iter_mut().take(frames).for_each(|x| *x *= g);
            }
        }
    }
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| if v.is_finite() { m.max(v.abs()) } else { m })
}
