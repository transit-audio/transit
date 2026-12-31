//! Prepared playback storage travels with the mix plan through one retirement credit.
//!
//! This is the device-independent bridge for Player integration. Both endpoints must live
//! in control-owned holders; callbacks borrow the audio endpoint. The caller admits a plan
//! only at a drained render-ahead boundary, and shares one [`CallbackBudget`] across every
//! conversion chunk of an actual device callback. Device/rate transitions need a new pair.

use crate::player::midi_out::Destination;
use crate::{MeterSnapshot, fold_gains, publication, record::InputRing, session_has_hosted};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use transit_mix::{
    Adoption, CompileError, CompileMode, Contained, ContainedCause, EnvelopeState, INSTRUMENT_SLOT, InstanceSpec, MAX_CHANNELS, MixEngine,
    NewInstance, PlanCompiler, PlanEnvelope, PlanGeneration, PlanLimits, PlanStatus, RenderTarget, SlotBinding, SlotGen, StripMeter, main_channels,
};
use transit_model::{IoMap, MAX_DEVICE_CHANNELS, Session, TrackId, TrackKind};
use transit_time::{Range, Samples};

/// Playback-owned sample/meter storage cap per publication, in addition to PlanLimits.
const PLAYBACK_BYTES: usize = 16 << 20;

mod delivery;

/// Independent meter fields may straddle a render block; meters are display diagnostics.
/// No reader takes the callback's lock or asks it to allocate a snapshot.
struct AtomicMeter {
    peak: [AtomicU32; 2],
    peaks: [AtomicU32; MAX_DEVICE_CHANNELS],
    /// Linear RMS per channel (#395): one store per channel per block, the reader derives the
    /// stereo pair from it.
    rms: [AtomicU32; MAX_DEVICE_CHANNELS],
    channels: AtomicUsize,
    reduction: AtomicU32,
    failures: AtomicU32,
    last_failure: AtomicUsize,
    last_failure_input: AtomicBool,
    errors: AtomicU32,
    error_slot: AtomicUsize,
    /// The strip's silenced state in one word ([`contained_word`]), so a reader never pairs one
    /// failure's slot with another's cause.
    contained: AtomicU64,
    /// The position that goes with it ([`NO_POSITION`] for none), stored before the word.
    contained_at: AtomicI64,
}

/// [`AtomicMeter::contained_at`] when the silenced state carries no position.
const NO_POSITION: i64 = i64::MIN;

/// `None` is 0; else the cause (1 to 3) above the slot's low 32 bits (the instrument slot is all ones).
fn contained_word(contained: Option<Contained>) -> u64 {
    contained.map_or(0, |c| {
        let cause = match c.cause {
            ContainedCause::Invalid => 1u64,
            ContainedCause::Input => 2,
            ContainedCause::Error => 3,
        };
        let slot = if c.slot == INSTRUMENT_SLOT { u64::from(u32::MAX) } else { (c.slot as u64).min(u64::from(u32::MAX) - 1) };
        cause << 32 | slot
    })
}

fn contained_of(word: u64, at: i64) -> Option<Contained> {
    let cause = match word >> 32 {
        1 => ContainedCause::Invalid,
        2 => ContainedCause::Input,
        3 => ContainedCause::Error,
        _ => return None,
    };
    let slot = word & u64::from(u32::MAX);
    Some(Contained { slot: if slot == u64::from(u32::MAX) { INSTRUMENT_SLOT } else { slot as usize }, cause, at: (at != NO_POSITION).then_some(at) })
}

impl AtomicMeter {
    fn new() -> Self {
        Self {
            peak: std::array::from_fn(|_| AtomicU32::new(0)),
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            rms: std::array::from_fn(|_| AtomicU32::new(0)),
            channels: AtomicUsize::new(0),
            reduction: AtomicU32::new(0),
            failures: AtomicU32::new(0),
            last_failure: AtomicUsize::new(0),
            last_failure_input: AtomicBool::new(false),
            errors: AtomicU32::new(0),
            error_slot: AtomicUsize::new(0),
            contained: AtomicU64::new(0),
            contained_at: AtomicI64::new(NO_POSITION),
        }
    }

    fn publish(&self, source: &StripMeter) {
        for (dst, src) in self.peak.iter().zip(source.peak) {
            dst.store(src.to_bits(), Ordering::Relaxed);
        }
        for (dst, src) in self.peaks.iter().zip(&source.peaks) {
            dst.store(src.to_bits(), Ordering::Relaxed);
        }
        for (dst, src) in self.rms.iter().zip(&source.rms_channels) {
            dst.store(src.to_bits(), Ordering::Relaxed);
        }
        self.channels.store(source.peaks.len().min(MAX_DEVICE_CHANNELS), Ordering::Relaxed);
        self.reduction.store(source.gain_reduction_db.to_bits(), Ordering::Relaxed);
        self.failures.store(source.plugin_failures.count, Ordering::Relaxed);
        self.last_failure.store(source.plugin_failures.last, Ordering::Relaxed);
        self.last_failure_input.store(source.plugin_failures.last_input, Ordering::Relaxed);
        self.errors.store(source.plugin_failures.errors, Ordering::Relaxed);
        self.error_slot.store(source.plugin_failures.error_slot, Ordering::Relaxed);
        self.contained_at.store(source.contained.and_then(|c| c.at).unwrap_or(NO_POSITION), Ordering::Relaxed);
        self.contained.store(contained_word(source.contained), Ordering::Release);
    }

    fn clear(&self) {
        for peak in self.peak.iter().chain(&self.peaks).chain(&self.rms) {
            peak.store(0, Ordering::Relaxed);
        }
        self.reduction.store(0, Ordering::Relaxed);
    }

    fn copy_into(&self, out: &mut StripMeter) {
        for (dst, src) in out.peak.iter_mut().zip(&self.peak) {
            *dst = f32::from_bits(src.load(Ordering::Relaxed));
        }
        out.peaks.resize(self.channels.load(Ordering::Relaxed).min(MAX_DEVICE_CHANNELS), 0.0);
        for (dst, src) in out.peaks.iter_mut().zip(&self.peaks) {
            *dst = f32::from_bits(src.load(Ordering::Relaxed));
        }
        out.rms_channels.resize(out.peaks.len(), 0.0);
        for (dst, src) in out.rms_channels.iter_mut().zip(&self.rms) {
            *dst = f32::from_bits(src.load(Ordering::Relaxed));
        }
        let last = out.rms_channels.len().saturating_sub(1);
        out.rms = [out.rms_channels.first().copied().unwrap_or(0.0), out.rms_channels.get(1.min(last)).copied().unwrap_or(0.0)];
        out.gain_reduction_db = f32::from_bits(self.reduction.load(Ordering::Relaxed));
        out.plugin_failures.count = self.failures.load(Ordering::Relaxed);
        out.plugin_failures.last = self.last_failure.load(Ordering::Relaxed);
        out.plugin_failures.last_input = self.last_failure_input.load(Ordering::Relaxed);
        out.plugin_failures.errors = self.errors.load(Ordering::Relaxed);
        out.plugin_failures.error_slot = self.error_slot.load(Ordering::Relaxed);
        // The position is read between two reads of the word: when the word changed meanwhile the
        // newer word is taken with the position read after it.
        let word = self.contained.load(Ordering::Acquire);
        let at = self.contained_at.load(Ordering::Relaxed);
        let again = self.contained.load(Ordering::Acquire);
        let at = if again == word { at } else { self.contained_at.load(Ordering::Relaxed) };
        out.contained = contained_of(again, at);
    }
}

struct MeterBank {
    delivery: delivery::Bank,
    tracks: Vec<(TrackId, AtomicMeter)>,
    main: AtomicMeter,
}

impl MeterBank {
    fn new(session: &Session, generation: PlanGeneration) -> Self {
        let mut tracks: Vec<_> = session.tracks.iter().map(|t| (t.id, AtomicMeter::new())).collect();
        tracks.sort_unstable_by_key(|(id, _)| *id);
        Self { tracks, main: AtomicMeter::new(), delivery: delivery::Bank::new(session, generation) }
    }

    fn publish(&self, mix: &MixEngine) {
        self.delivery.publish(mix);
        self.main.publish(mix.active_main_meter());
        for (id, meter) in mix.meters() {
            if let Ok(index) = self.tracks.binary_search_by_key(&id, |(id, _)| *id)
                && let Some((_, dst)) = self.tracks.get(index)
            {
                dst.publish(meter);
            }
        }
    }

    fn clear(&self) {
        self.main.clear();
        for (_, meter) in &self.tracks {
            meter.clear();
        }
    }

    fn copy_into(&self, out: &mut MeterSnapshot) {
        out.tracks.retain(|id, _| self.tracks.binary_search_by_key(id, |(id, _)| *id).is_ok());
        for (id, meter) in &self.tracks {
            meter.copy_into(out.tracks.entry(*id).or_default());
        }
        self.main.copy_into(&mut out.main);
    }
}

/// All playback resources that change with a plan. Swapped whole, never dropped on audio.
struct Buffers {
    output: Vec<Vec<f32>>,
    /// The device channel each main channel plays on (the `IoMap`'s Main path). Every other
    /// device channel is written as silence by the callback.
    main_dest: Vec<u16>,
    /// The device channel of each sink channel, which follow Main's in `output` (ADR 0015).
    sink_dest: Vec<u16>,
    input_storage: Vec<Vec<f32>>,
    /// The meter's storage for live input channels withheld from the mix (the System Audio pair,
    /// or an input that may carry the computer's own playback); it travels with `input_storage`.
    withheld_storage: Vec<Vec<f32>>,
    input: Option<Arc<InputRing>>,
    meters: Arc<MeterBank>,
    fold: [(f32, f32); MAX_CHANNELS],
    hosted: bool,
    monitoring: bool,
}

impl Buffers {
    fn prepare(
        session: &Session,
        input: Option<Arc<InputRing>>,
        target: RenderTarget,
        io: &IoMap,
        limits: PlanLimits,
        generation: PlanGeneration,
    ) -> Result<Self, CompileError> {
        let channels = main_channels(session);
        let sinks = transit_mix::plan_sinks(session, io, target.out_channels);
        let sink_channels = sinks.channels();
        let input_channels = input.as_ref().map_or(0, |r| r.channels.load(Ordering::Relaxed).clamp(1, u16::MAX as usize));
        // Room to meter the input's channels that can be withheld from the mix (the System Audio
        // pair, or an input that may carry the computer's own playback): whether they are can
        // change while this plan plays, so the room is there whenever the channels are.
        let withheld_channels = input.as_ref().map_or(0, |r| r.withholdable_channels());
        let block = target.max_block.clamp(16, 16_384) as usize;
        let bytes = channels
            .checked_add(input_channels)
            .and_then(|n| n.checked_add(withheld_channels))
            .and_then(|n| n.checked_add(sink_channels))
            .and_then(|n| {
                block
                    .checked_mul(size_of::<f32>())
                    .and_then(|samples| samples.checked_add(size_of::<Vec<f32>>()))
                    .and_then(|channel_bytes| n.checked_mul(channel_bytes))
            })
            .and_then(|n| {
                session
                    .tracks
                    .len()
                    .checked_add(1)
                    .and_then(|tracks| tracks.checked_mul(size_of::<(TrackId, AtomicMeter)>()))
                    .and_then(|meters| n.checked_add(meters))
            })
            .and_then(|n| n.checked_add(delivery::Bank::bytes(session)))
            .and_then(|n| n.checked_add(size_of::<Buffers>() + size_of::<MeterBank>() + 2 * size_of::<usize>()))
            .unwrap_or(usize::MAX);
        if bytes > PLAYBACK_BYTES {
            return Err(CompileError::ResourceLimit { what: "playback storage", need: bytes, limit: PLAYBACK_BYTES });
        }
        if session.tracks.len() > usize::from(limits.tracks) {
            return Err(CompileError::ResourceLimit { what: "playback meter tracks", need: session.tracks.len(), limit: usize::from(limits.tracks) });
        }
        Ok(Self {
            output: vec![vec![0.0; block]; channels + sink_channels],
            main_dest: main_destination(io, channels, usize::from(target.out_channels)),
            sink_dest: sinks.destinations(),
            input_storage: vec![vec![0.0; block]; input_channels],
            withheld_storage: vec![vec![0.0; block]; withheld_channels],
            monitoring: session.tracks.iter().any(|t| {
                (t.mixer.input_monitor || t.mixer.record_arm) && (input.is_some() || matches!(t.kind, TrackKind::Instrument | TrackKind::Midi))
            }),
            input,
            meters: Arc::new(MeterBank::new(session, generation)),
            fold: fold_gains(session),
            hosted: session_has_hosted(session),
        })
    }
}

/// Where each of `main` channels goes on a device with `device` output channels: the Main path's
/// channels when they match Main's width and are all open, else channels 0.. (the stereo default).
fn main_destination(io: &IoMap, main: usize, device: usize) -> Vec<u16> {
    let want = io.main_channels();
    if want.len() == main && want.iter().all(|&c| device == 0 || usize::from(c) < device) {
        want
    } else {
        (0..main).map(|c| u16::try_from(c).unwrap_or(u16::MAX)).collect()
    }
}

struct Envelope {
    plan: PlanEnvelope,
    buffers: Buffers,
    /// The loop the plan carries (ADR 0066 section 4), when the control side set one.
    looped: Option<PlanLoop>,
}

/// The loop a plan carries (ADR 0066 section 4, "Loop revisions"): the host's wanted loop of the
/// plan's document (after a tempo edit's retime) and the loop revision current when the plan was
/// prepared. The callback takes it only when its revision is newer than the loop it holds, so the
/// newest loop intention wins whichever lane delivers it first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PlanLoop {
    pub looped: Option<Range>,
    pub revision: u64,
}

/// What the callback sees of an adoption, inside it (ADR 0066 rule 1.2: both plans are held there,
/// so no tempo map is cloned and nothing of the old plan is dropped on the audio thread): the
/// Session the plan displaced, the adopted one, the loop the adopted plan carries, and the engine
/// (already holding the adopted plan).
pub struct Adopted<'a> {
    pub old: &'a Session,
    pub new: &'a Session,
    pub looped: Option<PlanLoop>,
    pub mix: &'a mut MixEngine,
}

struct Request {
    mode: CompileMode,
    session: Arc<Session>,
    input: Option<Arc<InputRing>>,
}

/// A coherent Copy report; the queue never combines fields from different generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusReport {
    pub device_generation: transit_mix::DeviceGeneration,
    pub sample_rate: u32,
    pub generation: PlanGeneration,
    pub status: PlanStatus,
}

/// Created once per actual device callback, then borrowed across scratch chunks and blocks.
/// There is no public constructor; the device adapter owns the scope.
/// ```compile_fail
/// let _ = transit_playback::plan_bridge::CallbackBudget::default();
/// ```
pub struct CallbackBudget {
    serviced: bool,
    deferral_counted: bool,
    /// Frames of the device callback after the conversion chunk being filled (0 when the callback
    /// is one chunk): the live input's anchor pairs the callback's last frame (#709).
    rest: usize,
    /// The output delay the callback's stamp claims, in nanoseconds (`None`: an invalid stamp), for
    /// the heard record (ADR 0072 rules 2.4 and 2.12).
    output_delay_ns: Option<u64>,
    /// The output frame of the callback's first frame, set by its first chunk: rule 2.4's
    /// presented frame without a map counts back from it, as the mapped form does.
    first_output: Option<u64>,
}

impl CallbackBudget {
    /// The device adapter, once per callback: the output delay its stamp claims.
    pub(super) fn set_output_delay(&mut self, stamp: crate::device_clock::Stamp) {
        let claimed = stamp.backend_frame_ns.checked_sub(stamp.backend_callback_ns).and_then(|d| u64::try_from(d).ok());
        self.output_delay_ns = claimed.filter(|_| stamp.quality != crate::device_clock::Quality::Invalid);
    }

    /// The output delay the callback's stamp claims (`None`: no valid stamp in this callback).
    pub(crate) fn output_delay(&self) -> Option<u64> {
        self.output_delay_ns
    }

    /// The device adapter, before each conversion chunk: the callback's frames after it.
    pub(super) fn set_rest(&mut self, frames: usize) {
        self.rest = frames;
    }

    /// Frames of the device callback after the chunk being filled.
    pub(crate) fn rest(&self) -> usize {
        self.rest
    }

    /// Each chunk, before it renders: `next_output` is its first output frame. The first chunk's
    /// is kept, and returned for every chunk: the callback's first output frame.
    pub(crate) fn callback_start(&mut self, next_output: u64) -> u64 {
        *self.first_output.get_or_insert(next_output)
    }
}

// Only the parent device adapter can mint production tokens. Tests are inside this
// module so no public constructor or Default implementation is needed for fixtures.
pub(super) fn callback_scope() -> CallbackBudget {
    CallbackBudget { serviced: false, deferral_counted: false, rest: 0, output_delay_ns: None, first_output: None }
}

#[derive(Default)]
struct Counters {
    faulted: AtomicBool,
    published: AtomicU64,
    admitted: AtomicU64,
    deferred: AtomicU64,
    age: AtomicU64,
    maximum_age: AtomicU64,
    /// The most frames one hosted `process` call carries on this device (`player::hosted_block`),
    /// 0 until the device's buffer is known: written on control, read by every render.
    hosted_block: AtomicUsize,
}

/// Identity of this actual pair, independent of numeric device/plan generations.
#[derive(Clone)]
pub(super) struct RuntimeIdentity(Arc<Counters>);
impl RuntimeIdentity {
    /// A terminal device error can close admission without Main or the holder.
    pub(super) fn fault(&self) {
        self.0.faulted.store(true, Ordering::Release);
    }
    pub(super) fn faulted(&self) -> bool {
        self.0.faulted.load(Ordering::Acquire)
    }
}

/// Independent diagnostic fields can straddle a callback. Age counts callbacks in
/// which a pending publication could not be admitted; it is not physical latency.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DeferralTelemetry {
    pub published_generation: u64,
    pub admitted_generation: u64,
    pub deferred_callbacks: u64,
    pub current_age_callbacks: u64,
    pub maximum_age_callbacks: u64,
}

/// The disposition and requested identity are reported even for a torn adoption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnReport {
    pub requested: PlanGeneration,
    pub state: EnvelopeState,
    pub torn: bool,
}

/// Main-thread compiler, publisher and reclaimer. Never held or dropped by a callback.
/// Plans whose tempo maps a [`MapBook`] keeps besides the active plan's, whatever its readers have
/// consumed: the newest this many other plans.
pub const MAP_BOOK: usize = 8;

/// The most maps besides the active plan's a [`MapBook`] keeps for a reader behind its records
/// (ADR 0066 section 6, "The map book"): the book's storage is reserved for them when it is made,
/// and beyond them the oldest is evicted. A count of plan issues, not a span of playback.
pub const MAP_BOOK_BOUND: usize = 64;

/// Readers (output workers) that can hold a watermark at once.
const MAP_BOOK_READERS: usize = 8;

/// A watermark slot no reader holds.
const NO_MARK: u64 = u64::MAX;

/// The tempo maps of issued plans, for the transport sender on the MIDI output worker (ADR 0043
/// section 5; installment 1d part 2, the part 1 review's finding 7). The control side writes each
/// plan's map here **before** it publishes the plan to the callback, so by the time the callback
/// can adopt a plan (and publish a record naming it) its map is here already.
///
/// Retention (ADR 0066 section 6, "The map book"): the book keeps a plan's map until the readers
/// have consumed every record that can name it. Each live reader holds a [`MapWatermark`]: at 0
/// (every map kept) from when it starts until it consumes its first record, then raised to the
/// newest plan a record it consumed named; withdrawn when the reader ends. Besides the active plan's map and the
/// newest [`MAP_BOOK`] others, the book keeps every map at or after the lowest watermark, up to
/// [`MAP_BOOK_BOUND`] maps besides the active plan's (the oldest go first, never the active plan's).
/// A reader that asks for an evicted plan finds nothing and fails closed. Records name plans in
/// nondecreasing generation, so every record not yet consumed names a kept map within the bound.
/// The book stays off the audio thread: the control side writes it, the readers read it under its
/// lock, and a watermark is one atomic.
pub struct MapBook {
    maps: std::sync::Mutex<Vec<(PlanGeneration, Arc<transit_time::TempoMap>)>>,
    /// Each reader's watermark (a plan generation), [`NO_MARK`] for a free slot.
    marks: [AtomicU64; MAP_BOOK_READERS],
    /// The hardware MIDI destinations of issued plans, for the same output worker (#888): each entry
    /// holds from its plan on, until the next.
    destinations: std::sync::Mutex<Vec<(PlanGeneration, Arc<[Destination]>)>>,
}

impl Default for MapBook {
    fn default() -> Self {
        Self {
            // The bound, the active plan's map and the one pushed before an eviction: keeping
            // them never reallocates.
            maps: std::sync::Mutex::new(Vec::with_capacity(MAP_BOOK_BOUND + 2)),
            marks: std::array::from_fn(|_| AtomicU64::new(NO_MARK)),
            destinations: std::sync::Mutex::default(),
        }
    }
}

/// A reader's watermark in a [`MapBook`] ([`MapBook::watch`]): withdrawn when dropped.
pub struct MapWatermark {
    book: Arc<MapBook>,
    slot: usize,
}

impl MapWatermark {
    /// The reader has taken the map of a record naming `plan`: maps of older plans are no longer
    /// kept for it.
    pub fn consumed(&self, plan: PlanGeneration) {
        self.book.marks[self.slot].fetch_max(plan.get(), Ordering::SeqCst);
    }
}

impl Drop for MapWatermark {
    fn drop(&mut self) {
        self.book.marks[self.slot].store(NO_MARK, Ordering::SeqCst);
    }
}

impl MapBook {
    /// A reader starts: its watermark, claimed at generation 0 (every map kept, within the bound)
    /// and left there until the reader consumes its first record ([`MapWatermark::consumed`]). A
    /// record published before the callback adopted the plan the control side last named active
    /// names an older plan, so a watermark started at that active plan would not cover it (review
    /// r2; ADR 0066 section 6, "The map book", 2026-12-11). `None` when every slot is held (one
    /// output worker per book takes one, so only a ninth reader at once): that reader is kept for by
    /// issue order only, as before the watermark.
    pub fn watch(self: &Arc<Self>) -> Option<MapWatermark> {
        let slot = self.marks.iter().position(|mark| mark.compare_exchange(NO_MARK, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok())?;
        Some(MapWatermark { book: Arc::clone(self), slot })
    }

    /// The plan `plan` was issued with the tempo map `map`, while `active` is the active plan.
    pub fn issue(&self, plan: PlanGeneration, map: Arc<transit_time::TempoMap>, active: PlanGeneration) {
        let low = self.marks.iter().map(|mark| mark.load(Ordering::SeqCst)).min().unwrap_or(NO_MARK);
        let mut maps = self.maps.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        maps.retain(|(generation, _)| *generation != plan);
        maps.push((plan, map));
        // Maps are in issue order, so the first one that is not the active plan's is the oldest.
        loop {
            let others = maps.iter().filter(|(generation, _)| *generation != active).count();
            let Some(oldest) = maps.iter().position(|(generation, _)| *generation != active) else { break };
            let wanted = maps[oldest].0.get() >= low;
            if others <= MAP_BOOK || (wanted && others <= MAP_BOOK_BOUND) {
                break;
            }
            maps.remove(oldest);
        }
    }

    /// The plan `plan` was issued for a session with these hardware MIDI destinations. Kept only when
    /// they change, until the output worker has played a later plan ([`Self::destinations`]): as many
    /// entries as destination edits it has not caught up with.
    pub fn issue_destinations(&self, plan: PlanGeneration, table: Vec<Destination>) {
        let mut all = self.destinations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A plan that was not published is issued again under its number.
        all.retain(|(from, _)| *from != plan);
        if all.last().is_none_or(|(_, last)| **last != *table) {
            all.push((plan, table.into()));
        }
    }

    /// Whether the newest entry is for `plan` or one before it and holds `table`: what an output that
    /// played `plan` now would find. Drops nothing.
    pub(crate) fn names(&self, plan: PlanGeneration, table: &[Destination]) -> bool {
        let all = self.destinations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        all.last().is_some_and(|(from, last)| *from <= plan && **last == *table)
    }

    /// The destinations of the plan `plan`, which the callback plays from now on: those of the plans
    /// before it are dropped. `None` only for a plan never issued here.
    pub fn destinations(&self, plan: PlanGeneration) -> Option<Arc<[Destination]>> {
        let mut all = self.destinations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let at = all.iter().rposition(|(from, _)| *from <= plan)?;
        all.drain(..at);
        all.first().map(|(_, table)| Arc::clone(table))
    }

    /// The map of the plan `plan`, if the book keeps it.
    #[must_use]
    pub fn get(&self, plan: PlanGeneration) -> Option<Arc<transit_time::TempoMap>> {
        let maps = self.maps.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        maps.iter().find(|(generation, _)| *generation == plan).map(|(_, map)| Arc::clone(map))
    }

    /// The newest plan the book keeps, with its map.
    #[must_use]
    pub fn newest(&self) -> Option<(PlanGeneration, Arc<transit_time::TempoMap>)> {
        let maps = self.maps.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        maps.last().map(|(generation, map)| (*generation, Arc::clone(map)))
    }
}

pub struct Control {
    compiler: PlanCompiler,
    port: publication::ControlPort<Envelope>,
    latest: Option<Request>,
    target: RenderTarget,
    limits: PlanLimits,
    /// This machine's path table for the open device; read when a plan is prepared.
    io: Arc<IoMap>,
    /// External Instrument tracks whose MIDI port is missing (ADR 0020); read when a plan is prepared.
    no_port: Arc<[transit_model::TrackId]>,
    low_latency_limit: Option<f64>,
    /// Options > Monitor Armed Tracks, as the next prepared plan's Low Latency selection reads it.
    monitor_armed: bool,
    issued: PlanGeneration,
    /// Where each issued plan's tempo map is written before the plan is published to the callback
    /// ([`MapBook`]; ADR 0043 section 5): the transport sender schedules a record with its own
    /// plan's map.
    map_book: Option<Arc<MapBook>>,
    /// The loop every plan prepared from now on carries ([`PlanLoop`]; ADR 0066 section 4).
    plan_loop: Option<PlanLoop>,
    meters: Arc<MeterBank>,
    pending_meters: Option<Arc<MeterBank>>,
    status_rx: rtrb::Consumer<StatusReport>,
    status: Option<StatusReport>,
    counters: Arc<Counters>,
    /// The live engine's render-worker faults, when it has workers (the default, ADR 0029).
    strip_faults: Option<transit_mix::StripFaultsReader>,
    /// The render measurement mailbox's one consumer (#174, the tail measurement), taken before the engine went to the
    /// audio side; control-side only (the lock is never touched by the callback).
    measurement: Option<std::sync::Mutex<transit_rt::worker_set::queue::MeasurementReader>>,
    /// The live engine's write stamps (ADR 0058, amendment 2026-12-10, P.8): the consumer of the
    /// ring the audio thread reports into, taken before the engine went to the audio side;
    /// control-side only (the lock is never touched by the callback).
    write_stamps: std::sync::Mutex<transit_mix::WriteStamps>,
}

/// Borrowed by audio, anchored by control until quiescence. The caller owns transport and
/// render-ahead indices; [`Audio::service`] must not swap a still-audible output buffer.
pub struct Audio {
    port: publication::AudioPort<Envelope>,
    mix: MixEngine,
    buffers: Buffers,
    status_tx: rtrb::Producer<StatusReport>,
    counters: Arc<Counters>,
    deferred_age: u64,
    maximum_age: u64,
    /// The output converter's coordinates for the next render's live input (#709), from the player;
    /// taken by that render.
    coordinates: Option<crate::record::Coordinates>,
}

/// Prepare an empty fixed-target engine and one publication/return credit on control.
pub fn pair(target: RenderTarget, limits: PlanLimits) -> (Control, Audio) {
    let target = RenderTarget { max_block: target.max_block.clamp(16, 16_384), ..target };
    let (port, audio_port) = publication::channel(NonZeroUsize::MIN);
    let (status_tx, status_rx) = rtrb::RingBuffer::new(1);
    let counters = Arc::new(Counters::default());
    let meters = Arc::new(MeterBank::new(&Session::default(), PlanGeneration::EMPTY));
    let buffers = Buffers {
        output: Vec::new(),
        main_dest: Vec::new(),
        sink_dest: Vec::new(),
        input_storage: Vec::new(),
        withheld_storage: Vec::new(),
        input: None,
        meters: Arc::clone(&meters),
        fold: [(0.0, 0.0); MAX_CHANNELS],
        hosted: false,
        monitoring: false,
    };
    // The device adapter issues a fresh, checked device generation before it
    // constructs a runtime. Same-target plans keep this engine incarnation.
    let mut mix = MixEngine::realtime_with_events(target, transit_mix::EngineEpoch(target.device.0), transit_mix::EventLimits::default());
    mix.metronome = true;
    // The multicore strip render is the default (#124); `TRANSIT_RENDER_POOL=0` renders serially
    // and the live engine starts no render workers. They stop with the engine, in
    // `Control::retire`, on control.
    if !MixEngine::serial_forced() {
        mix.start_render_workers(usize::from(limits.tracks));
    }
    let strip_faults = mix.strip_faults();
    let measurement = mix.render_measurement_reader().map(std::sync::Mutex::new);
    let write_stamps = std::sync::Mutex::new(mix.write_stamps());
    // This engine's presentation is confirmed by the Player's callback: its write reports are held
    // until the fill that rendered them succeeded (ADR 0058 P.8, #614).
    mix.confirm_write_stamps(true);
    (
        Control {
            compiler: PlanCompiler::new(target, limits),
            port,
            latest: None,
            target,
            limits,
            io: Arc::new(IoMap::for_device("", "", target.in_channels, if target.out_channels == 0 { 2 } else { target.out_channels })),
            no_port: Arc::from(Vec::new()),
            low_latency_limit: None,
            monitor_armed: true,
            issued: PlanGeneration::EMPTY,
            map_book: None,
            plan_loop: None,
            meters,
            pending_meters: None,
            status_rx,
            status: None,
            counters: Arc::clone(&counters),
            strip_faults,
            measurement,
            write_stamps,
        },
        Audio { port: audio_port, mix, buffers, status_tx, counters, deferred_age: 0, maximum_age: 0, coordinates: None },
    )
}

impl Control {
    pub(super) fn runtime_identity(&self) -> RuntimeIdentity {
        RuntimeIdentity(Arc::clone(&self.counters))
    }
    /// The path table the next prepared plan uses. The caller requests the session again; the
    /// change then travels like any other plan, with no device reopen.
    pub fn set_low_latency(&mut self, limit_ms: Option<f64>) {
        self.low_latency_limit = limit_ms;
    }

    /// Whether the next prepared plan counts a record-armed audio track as a live path for Low Latency.
    pub fn set_monitor_armed(&mut self, on: bool) {
        self.monitor_armed = on;
    }

    pub fn monitor_armed(&self) -> bool {
        self.monitor_armed
    }

    pub fn low_latency_bypasses(&self) -> std::collections::BTreeSet<u64> {
        self.compiler.low_latency_bypasses()
    }

    /// See [`transit_mix::PlanCompiler::own_latency`].
    pub fn own_latency(&self, session: &Session, track: TrackId) -> usize {
        self.compiler.own_latency(session, track)
    }

    /// See [`transit_mix::PlanCompiler::hardware_send_delay`].
    pub fn hardware_send_delay(&self, session: &Session, track: TrackId, slot: usize) -> Option<usize> {
        self.compiler.hardware_send_delay(session, track, slot)
    }

    /// See [`transit_mix::PlanCompiler::planned_heard_delay`].
    pub fn planned_heard_delay(&self, session: &Session) -> usize {
        self.compiler.planned_heard_delay(session)
    }

    pub fn set_io(&mut self, io: Arc<IoMap>) {
        self.io = io;
    }

    /// The External Instrument tracks whose MIDI port is missing: the next prepared plan plays them
    /// silent with no latency (ADR 0020 decision 6). The caller requests the session again.
    pub fn set_external_unavailable(&mut self, tracks: Arc<[transit_model::TrackId]>) {
        self.no_port = tracks;
    }

    /// Coalesce before construction. Replaced unsent owners die here, on control.
    pub fn request(&mut self, session: Arc<Session>, input: Option<Arc<InputRing>>) {
        self.request_with_mode(session, input, CompileMode::Update);
    }

    pub(super) fn request_with_mode(&mut self, session: Arc<Session>, input: Option<Arc<InputRing>>, mode: CompileMode) {
        self.latest = Some(Request { session, input, mode });
    }

    /// Reclaim at most one return and observe one coherent status. Call before preparation.
    /// Drain [`Self::take_released`] after this and after every preparation attempt, even
    /// if the factory unwinds; handles are keyed by the entire SlotBinding.
    pub fn poll(&mut self) -> Option<ReturnReport> {
        let mut result = None;
        let Self { compiler, port, meters, pending_meters, .. } = self;
        port.reclaim_one(|env| {
            result = Some(ReturnReport { requested: env.plan.plan().id().generation, state: env.plan.state(), torn: env.plan.torn() });
            if matches!(env.plan.state(), EnvelopeState::Returned { .. })
                && let Some(new_meters) = pending_meters.take()
            {
                *meters = new_meters;
            } else {
                pending_meters.take();
            }
            compiler.reclaim(env.plan);
            drop(env.buffers);
        });
        if let Ok(report) = self.status_rx.pop()
            && report.device_generation == self.target.device
            && report.generation == self.compiler.active()
            && !self.compiler.faulted()
        {
            self.compiler.observe(&report.status);
            self.status = Some(report);
        }
        // The control side's service tick for core-mode Samplers (ADR 0041): retired patch
        // generations are dropped here, never on the audio thread.
        self.compiler.service_samplers();
        result
    }

    /// Prepare only with a returned credit. Errors leave the active plan untouched; the
    /// failed request is consumed and can be corrected/resubmitted by the caller.
    pub fn prepare(&mut self, make: &mut dyn FnMut(&InstanceSpec, SlotGen) -> Option<NewInstance>) -> Result<bool, CompileError> {
        if self.faulted() {
            return Err(CompileError::Faulted);
        }
        if self.port.credits() == 0 {
            return Ok(false);
        }
        let Some(request) = self.latest.take() else { return Ok(false) };
        if request.session.sample_rate.hz() != self.target.sample_rate {
            return Err(CompileError::TargetMismatch { compiler: self.target });
        }
        let next = self.issued.checked_next().ok_or(CompileError::GenerationExhausted)?;
        self.compiler.set_live_input(request.input.is_some());
        let buffers = Buffers::prepare(&request.session, request.input, self.target, &self.io, self.limits, next)?;
        // The compiler lays the sinks out from the same table, so the block layout agrees.
        self.compiler.set_io(Arc::clone(&self.io));
        self.compiler.set_external_unavailable(Arc::clone(&self.no_port));
        self.compiler.set_low_latency(self.low_latency_limit);
        self.compiler.set_monitor_armed(self.monitor_armed);
        let tempo = Arc::new(request.session.tempo.clone());
        // The places only: whether live input is echoed, and silent at the playhead, is what control asked
        // for last (`midi_out/table.rs`), so the position given here decides nothing.
        let destinations = self.map_book.is_some().then(|| Destination::of_session(&request.session, 0));
        let named = destinations.clone().filter(|_| cfg!(debug_assertions));
        let plan = self.compiler.compile_with_mode(request.session, self.compiler.active(), next, request.mode, make)?;
        self.issued = next;
        // Before the publication: a record of this plan cannot exist before its map is in the book.
        if let Some(book) = &self.map_book {
            book.issue(next, tempo, self.compiler.active());
            book.issue_destinations(next, destinations.unwrap_or_default());
        }
        self.pending_meters = Some(Arc::clone(&buffers.meters));
        let previous = self.counters.published.load(Ordering::Relaxed);
        self.counters.published.store(next.get(), Ordering::Release);
        if let (Some(book), Some(named)) = (&self.map_book, &named) {
            debug_assert!(book.names(next, named), "plan {} is published before its destinations are in the book", next.get());
        }
        if let Err(env) = self.port.try_publish(Envelope { plan, buffers, looped: self.plan_loop }) {
            // Defensive invariant failure: ownership remains on control; no overflow queue.
            self.pending_meters.take();
            self.compiler.reclaim(env.plan);
            self.counters.published.store(previous, Ordering::Release);
            return Ok(false);
        }
        Ok(true)
    }

    pub fn active(&self) -> PlanGeneration {
        self.compiler.active()
    }

    /// From the next issued plan on, write each plan's tempo map into `book` before publishing it.
    pub fn set_map_book(&mut self, book: Arc<MapBook>) {
        self.map_book = Some(book);
    }

    /// Every plan prepared from now on carries `looped` (ADR 0066 section 4): the host sets it
    /// before it requests a session.
    pub fn set_plan_loop(&mut self, looped: PlanLoop) {
        self.plan_loop = Some(looped);
    }

    /// The loop the next prepared plan carries.
    pub fn plan_loop(&self) -> Option<PlanLoop> {
        self.plan_loop
    }
    /// Whether a plan for `spec` would not call the factory for it (see [`PlanCompiler::reuses`]).
    pub(super) fn reuses(&self, spec: &InstanceSpec) -> bool {
        self.compiler.reuses(spec)
    }
    /// Asks the next compile to make `spec`'s vacant slot again (see
    /// [`PlanCompiler::retry_vacant`]).
    pub(super) fn retry_vacant(&mut self, spec: &InstanceSpec) -> bool {
        self.compiler.retry_vacant(spec)
    }
    pub(super) fn can_prepare(&self) -> bool {
        self.port.credits() != 0
    }
    /// The most frames one hosted `process` call carries on this device (`player::hosted_block`),
    /// once the device's buffer is known: hosted instances made from now on are prepared for it,
    /// and from the next block on no render is longer ([`Audio::render_cap`]). Clamped to the
    /// engine's buffers.
    pub fn set_hosted_block(&mut self, frames: usize) {
        let frames = frames.clamp(1, self.target.max_block as usize);
        self.counters.hosted_block.store(frames, Ordering::Release);
    }
    /// [`Control::set_hosted_block`]'s figure; `None` until it is set (hosted instances are then
    /// prepared for the engine's buffers, which no render exceeds).
    pub fn hosted_block(&self) -> Option<usize> {
        Some(self.counters.hosted_block.load(Ordering::Acquire)).filter(|&n| n > 0)
    }
    pub(super) fn issued(&self) -> PlanGeneration {
        self.issued
    }

    /// A torn adoption or callback fault permanently faults this pair. Retire it on
    /// control after quiescence; ordinary admission must stop even before a return arrives.
    pub fn faulted(&self) -> bool {
        self.compiler.faulted() || self.counters.faulted.load(Ordering::Acquire)
    }
    /// Permanently close admission after a control/device failure. The current
    /// audio borrower observes this flag; main never borrows processing state.
    pub fn fault(&mut self) {
        self.counters.faulted.store(true, Ordering::Release);
    }
    pub fn active_bindings(&self) -> Vec<SlotBinding> {
        self.compiler.active_bindings()
    }
    pub fn pending_bindings(&self) -> Option<Vec<SlotBinding>> {
        self.compiler.pending_bindings()
    }
    pub fn take_released(&mut self) -> Vec<SlotBinding> {
        self.compiler.take_released()
    }
    pub fn status(&self) -> Option<StatusReport> {
        self.status.filter(|s| s.generation == self.compiler.active())
    }

    /// Processed parameter acknowledgment, published after rendering under the existing plan
    /// sequence. An older plan's completion cannot acknowledge a newer document.
    pub fn parameters_processed(&self) -> bool {
        self.meters.delivery.all(self.compiler.active())
    }

    /// This instance's delivery, from the bank belonging to the exact active plan.
    pub fn parameter_delivery(&self, track: TrackId, slot: usize) -> transit_mix::ParameterDelivery {
        self.meters.delivery.get(self.compiler.active(), track, slot)
    }

    /// The live engine's render-worker stream faults (`None`: no workers, the strips render
    /// serially). Relaxed loads; call from control or the UI.
    pub fn strip_faults(&self) -> Option<transit_mix::StripFaults> {
        self.strip_faults.as_ref().map(transit_mix::StripFaultsReader::snapshot)
    }

    /// Posts a render measurement request (#174) with `identity`: captured at a later host-block
    /// entry, before any publication. False without render workers, or while a request or an
    /// unread response is outstanding. Control side; never waits.
    pub fn request_render_measurement(&self, identity: u64) -> bool {
        self.measurement.as_ref().is_some_and(|m| m.lock().is_ok_and(|mut r| r.request(identity)))
    }

    /// Copies and acknowledges the render measurement response, if one has arrived.
    pub fn read_render_measurement(&self) -> Option<transit_rt::worker_set::queue::Measurement> {
        self.measurement.as_ref().and_then(|m| m.lock().ok().and_then(|mut r| r.read()))
    }

    /// Moves the write stamps the live engine has reported since the last call into `out`, oldest
    /// first (ADR 0058 P.8). Control or interface side; never waits for the audio side.
    pub fn take_write_stamps(&self, out: &mut Vec<transit_mix::WriteStamp>) {
        if let Ok(mut r) = self.write_stamps.lock() {
            r.drain(out);
        }
    }

    /// The write stamps this engine dropped because its ring was full (limit L9; never reset).
    pub fn write_stamps_dropped(&self) -> u64 {
        self.write_stamps.lock().map_or(0, |r| r.dropped())
    }

    /// The write reports this engine omitted because their presentation could not be established
    /// (#614; never reset).
    pub fn write_stamps_omitted(&self) -> u64 {
        self.write_stamps.lock().map_or(0, |r| r.omitted())
    }

    /// The write reports this engine omitted, by reason (#614: unconfirmed, a path that changed or
    /// had not settled, an output that does not reach Main; never reset).
    pub fn write_stamps_omissions(&self) -> transit_mix::WriteOmissions {
        self.write_stamps.lock().map_or_else(|_| transit_mix::WriteOmissions::default(), |r| r.omissions())
    }

    /// The ids of the tracks whose strips a render worker has held past
    /// [`transit_mix::HELD_SECS`] (#213); empty without workers.
    pub fn held_tracks(&self) -> Vec<u64> {
        self.strip_faults.as_ref().map(transit_mix::StripFaultsReader::held_tracks).unwrap_or_default()
    }

    pub fn deferral_telemetry(&self) -> DeferralTelemetry {
        DeferralTelemetry {
            published_generation: self.counters.published.load(Ordering::Acquire),
            admitted_generation: self.counters.admitted.load(Ordering::Acquire),
            deferred_callbacks: self.counters.deferred.load(Ordering::Relaxed),
            current_age_callbacks: self.counters.age.load(Ordering::Relaxed),
            maximum_age_callbacks: self.counters.maximum_age.load(Ordering::Relaxed),
        }
    }

    /// The scope taps of the compiler (see [`transit_mix::ScopeHub`]).
    pub fn scope_hub(&self) -> Arc<transit_mix::ScopeHub> {
        self.compiler.scope_hub()
    }

    /// Control-only snapshot. Channel/track allocation, when needed, happens here.
    pub fn copy_meters(&self, out: &mut MeterSnapshot) {
        self.meters.copy_into(out);
    }

    /// After callback quiescence, reclaim both endpoints and every remaining owner on main.
    /// The returned bindings include live instances as well as compiler/queue retirement.
    pub fn retire(mut self, mut audio: Audio) -> Vec<SlotBinding> {
        self.compiler.clear_pool();
        self.poll();
        // N=1: either poll already recovered the only envelope, or this returns it pending.
        audio.port.service_one(|_| {});
        self.poll();
        let retired = audio.mix.into_retired();
        let mut released = self.compiler.take_released();
        released.extend(retired.instances());
        drop(retired);
        released
    }
}

/// Borrowed processing controls for an action handler. It cannot adopt, retire or
/// replace the engine while an exact-plan action is being dispatched.
///
/// ```compile_fail
/// use transit_playback::plan_bridge::{CallbackBudget, Processing};
/// fn adopt_during_action(view: &mut Processing<'_>, budget: &mut CallbackBudget) {
///     view.service(budget, true);
/// }
/// ```
/// ```compile_fail
/// use transit_playback::plan_bridge::{Audio, Processing};
/// fn swap_runtime(view: &mut Processing<'_>, foreign: &mut Audio) {
///     std::mem::swap(view, foreign);
/// }
/// ```
/// ```compile_fail
/// use transit_playback::plan_bridge::{Audio, Processing};
/// fn requires_owner_access<T: std::ops::DerefMut<Target = Audio>>() {}
/// requires_owner_access::<Processing<'static>>();
/// ```
pub struct Processing<'a> {
    audio: &'a mut Audio,
}

impl Processing<'_> {
    /// Clock follow (S7 B2): the active engine, read only (a captured event's followed
    /// position reads the saved tempo map).
    pub(crate) fn engine(&self) -> &MixEngine {
        self.audio.engine()
    }
    /// A recording latch: the continuation state goes (ADR 0066 section 7).
    pub fn clear_continuation(&mut self) {
        if !self.audio.faulted() {
            self.audio.mix.clear_continuation();
        }
    }
    pub fn queue_event(&mut self, event: &transit_mix::InstrumentEvent) -> transit_mix::EventOutcome {
        if self.audio.faulted() { transit_mix::EventOutcome::Faulted } else { self.audio.mix.queue_event(event) }
    }
    pub fn set_transport_epoch(&mut self, epoch: transit_mix::TransportEpoch) {
        if !self.audio.faulted() {
            self.audio.mix.set_transport_epoch(epoch);
        }
    }
    pub fn revoke_source(&mut self, port: u16, generation: u64) {
        if !self.audio.faulted() {
            self.audio.mix.revoke_source(port, generation);
        }
    }
    /// Refuse subsequent work immediately if a handler detects an unrecoverable
    /// runtime error. This cannot change plan identity or invoke processor code.
    pub fn fault(&mut self) {
        self.audio.fault();
    }
    pub fn set_processing(&mut self, monitor_only: bool, recording: bool, editors_open: bool) {
        self.audio.set_processing(monitor_only, recording, editors_open);
    }
    pub fn set_monitor_armed(&mut self, on: bool) {
        self.audio.set_monitor_armed(on);
    }
    pub fn reset(&mut self) {
        self.audio.reset();
    }
    pub fn all_notes_off(&mut self) {
        self.audio.all_notes_off();
    }
    pub fn flush_releases(&mut self, frames: usize) {
        self.audio.flush_releases(frames);
    }
    pub fn live_note(&mut self, track: TrackId, pitch: u8, velocity: u8) {
        self.audio.live_note(track, pitch, velocity);
    }
}

impl Audio {
    pub(super) fn processing(&mut self) -> Processing<'_> {
        Processing { audio: self }
    }
    /// The active Session and the external MIDI tracks' ownership of their clip events (ADR 0066
    /// section 3), for the external output path.
    pub(super) fn external_midi(&mut self) -> (&Session, transit_mix::ExternalOwnership<'_>) {
        self.mix.external_midi()
    }
    pub(super) fn matches_runtime(&self, identity: &RuntimeIdentity) -> bool {
        Arc::ptr_eq(&self.counters, &identity.0)
    }
    fn deferred(&mut self, budget: &mut CallbackBudget) {
        if !budget.deferral_counted && self.counters.published.load(Ordering::Acquire) > self.counters.admitted.load(Ordering::Relaxed) {
            budget.deferral_counted = true;
            self.deferred_age = self.deferred_age.saturating_add(1);
            self.maximum_age = self.maximum_age.max(self.deferred_age);
            self.counters.deferred.fetch_add(1, Ordering::Relaxed);
            self.counters.age.store(self.deferred_age, Ordering::Relaxed);
            self.counters.maximum_age.store(self.maximum_age, Ordering::Relaxed);
        }
    }

    fn reset_age(&mut self) {
        self.deferred_age = 0;
        self.counters.age.store(0, Ordering::Relaxed);
    }
    /// Attempt at most one publication per device callback, only at a drained boundary.
    /// `ready` is false while old render-ahead samples still need their old layout/fold.
    pub fn service(&mut self, budget: &mut CallbackBudget, ready: bool) -> publication::Service {
        self.service_with(budget, ready, &mut |_| {})
    }

    /// [`Self::service`], calling `adopted` inside an adoption, once the engine holds the new plan
    /// and before anything renders under it (ADR 0066: the transport re-anchors there).
    pub fn service_with(&mut self, budget: &mut CallbackBudget, ready: bool, adopted: &mut dyn FnMut(Adopted<'_>)) -> publication::Service {
        if self.faulted() {
            return self.return_pending(budget);
        }
        // A strip a render worker still holds cannot move: the plan waits for it (ADR 0029),
        // counted like any deferred publication.
        if budget.serviced || !ready || !self.mix.render_workers_settled() {
            self.deferred(budget);
            return publication::Service::Empty;
        }
        budget.serviced = true;
        let Self { port, mix, buffers, counters, .. } = self;
        let result = port.service_one(|env| {
            counters.admitted.store(env.plan.plan().id().generation.get(), Ordering::Release);
            // The plan's Session, taken before the adoption swaps it for the displaced one (not
            // through `MixEngine::session`, whose fallback is a lazily built Session).
            let new = Arc::clone(env.plan.plan().session());
            if mix.adopt_plan(&mut env.plan) == Adoption::Adopted {
                std::mem::swap(buffers, &mut env.buffers);
                // A live input this plan attaches (not the one the displaced plan already read)
                // aligns on its first read, so the frames that queued before it are not a
                // permanent delay in front of the reader (K22). One atomic store.
                if let Some(input) = &buffers.input
                    && !env.buffers.input.as_ref().is_some_and(|old| Arc::ptr_eq(old, input))
                {
                    input.align_on_next_read();
                }
                std::mem::swap(&mut mix.input, &mut buffers.input_storage);
                // input_storage belongs to the displaced plan and travels back in the envelope.
                std::mem::swap(&mut buffers.input_storage, &mut env.buffers.input_storage);
                // The withheld channels' meter storage, the same way.
                mix.swap_withheld_storage(&mut buffers.withheld_storage);
                std::mem::swap(&mut buffers.withheld_storage, &mut env.buffers.withheld_storage);
                // The envelope now holds the displaced Session; the engine holds the adopted one.
                let old = Arc::clone(env.plan.plan().session());
                adopted(Adopted { old: &old, new: &new, looped: env.looped, mix });
                // Both Arcs are also held elsewhere (the envelope and the engine): dropping these
                // clones only decrements, never frees, on the audio thread.
            }
        });
        if result == publication::Service::Empty {
            self.deferred(budget);
        } else {
            self.reset_age();
        }
        result
    }

    /// Fault/stopped-device service: return unadopted or interrupted work without rendering.
    pub fn return_pending(&mut self, budget: &mut CallbackBudget) -> publication::Service {
        if budget.serviced {
            self.deferred(budget);
            return publication::Service::Empty;
        }
        budget.serviced = true;
        let counters = &self.counters;
        let result = self.port.service_one(|env| {
            counters.admitted.store(env.plan.plan().id().generation.get(), Ordering::Release);
        });
        if result == publication::Service::Empty {
            self.deferred(budget);
        } else {
            self.reset_age();
        }
        result
    }

    pub fn engine(&self) -> &MixEngine {
        &self.mix
    }
    /// The most frames one render may carry: the engine's buffers, or fewer once the device's
    /// hosted block is set ([`Control::set_hosted_block`]), so no hosted plug-in is ever handed
    /// more than it was prepared for. One relaxed load; the audio thread reads it per block.
    pub fn render_cap(&self) -> usize {
        let max = self.mix.max_block();
        match self.counters.hosted_block.load(Ordering::Relaxed) {
            0 => max,
            n => n.min(max),
        }
    }
    /// Give the mix the phase marker its render writes (#162).
    pub fn set_phase_marker(&mut self, marker: Arc<transit_rt::phase_marker::PhaseMarker>) {
        self.mix.set_phase_marker(marker);
    }
    /// Strips that were silence in the last rendered block because of a render-worker overrun
    /// (ADR 0029); 0 without workers.
    pub fn block_overruns(&self) -> u32 {
        self.mix.block_overruns()
    }
    /// The strips' deadline of the next block, from the device callback's entry (ADR 0029).
    pub fn set_block_deadline(&mut self, deadline: Option<std::time::Instant>) {
        self.mix.set_block_deadline(deadline);
    }
    /// Audio thread, before a block of `period` inside a device callback: hands the engine the
    /// running callback's length and rate first (the render workers' share follows it, #172,
    /// `MixEngine::set_device_block`), then sets the block's strip deadline from the callback's
    /// entry at that share (`telemetry::next_block_deadline`). In this order, so a callback whose
    /// length changed gets the new share's deadline in its first block. Outside a callback the
    /// engine measures from its own entry. Returns the deadline set. Allocation-free.
    pub(crate) fn set_callback_deadline(&mut self, period: std::time::Duration) -> Option<std::time::Instant> {
        if let Some((frames, rate)) = crate::telemetry::callback_block() {
            self.mix.set_device_block(frames, rate);
        }
        let deadline = crate::telemetry::next_block_deadline(period, self.mix.strip_deadline_percent());
        self.mix.set_block_deadline(deadline);
        deadline
    }
    #[cfg(test)]
    pub(crate) fn install_event_tap_for_test(&mut self, capacity: usize) {
        self.mix.install_event_tap(capacity);
    }
    /// Publish permanent callback failure without invoking or destroying processors.
    pub fn fault(&mut self) {
        self.counters.faulted.store(true, Ordering::Release);
    }
    pub fn faulted(&self) -> bool {
        self.mix.faulted() || self.counters.faulted.load(Ordering::Acquire)
    }
    /// Output render ordinals below `end` of the current play were given to the device (#614).
    pub fn write_presented_to(&mut self, end: i64) {
        self.mix.presented_to(end);
    }
    /// The converter restarts: what was rendered past the presentation frontier is discarded (#614).
    pub fn write_discard_unpresented(&mut self) {
        self.mix.discard_unpresented();
    }
    /// The callback's fill succeeded: the write reports it rendered are published (#614).
    pub fn release_write_stamps(&mut self) {
        self.mix.release_write_stamps();
    }
    /// The callback's fill failed: the write reports it rendered are omitted and counted (#614).
    pub fn write_fill_failed(&mut self) {
        self.mix.write_fill_failed();
    }
    pub fn set_processing(&mut self, monitor_only: bool, recording: bool, editors_open: bool) {
        self.mix.monitor_only = monitor_only;
        self.mix.recording = recording;
        self.mix.no_suspend = editors_open;
    }
    /// Options > Monitor Armed Tracks for the next block. A plain store: no lock, no allocation.
    pub fn set_monitor_armed(&mut self, on: bool) {
        self.mix.monitor_armed = on;
    }
    /// The click's trim and the record count-in, for the next block. Plain stores: no allocation.
    pub fn set_metronome(&mut self, gain: f32, count_in: Option<transit_mix::CountInClick>) {
        self.mix.metronome_gain = gain;
        self.mix.count_in = count_in;
    }
    /// Clock follow: the session samples the next block covers while following plays.
    pub fn set_follow_span(&mut self, span: Option<i64>) {
        self.mix.follow_span = span;
    }
    pub fn reset(&mut self) {
        if !self.faulted() {
            self.mix.reset();
        }
    }
    pub fn all_notes_off(&mut self) {
        if !self.faulted() {
            self.mix.all_notes_off();
        }
    }
    pub fn flush_releases(&mut self, frames: usize) {
        if !self.faulted() {
            let frames = frames.min(self.render_cap());
            self.mix.flush_releases(frames);
        }
    }
    pub fn live_note(&mut self, track: TrackId, pitch: u8, velocity: u8) {
        if !self.faulted() {
            self.mix.live_note(track, pitch, velocity);
        }
    }
    pub fn output(&self) -> &[Vec<f32>] {
        &self.buffers.output
    }
    /// The block the last render wrote, for what joins it after the mix (the browser preview).
    pub(crate) fn output_mut(&mut self) -> &mut [Vec<f32>] {
        &mut self.buffers.output
    }
    /// The live input the last render read (planar device channels), for the hardware probe.
    pub fn input(&self) -> &[Vec<f32>] {
        &self.mix.input
    }
    /// The live input of the last render was aligned from the output converter's coordinates with
    /// the #709 term in force ([`crate::record::InputRing::pop_aligned`]).
    pub fn input_aligned(&self) -> bool {
        self.mix.input_aligned
    }
    /// The output converter's coordinates for the next render's live input (#709). A plain store.
    pub(crate) fn set_input_coordinates(&mut self, at: Option<crate::record::Coordinates>) {
        self.coordinates = at;
    }
    /// The live input ring's backlog after the last pop, in frames (`None` without a ring). Atomic loads only.
    pub fn input_backlog(&self) -> Option<usize> {
        self.buffers.input.as_ref().map(|ring| ring.buffered_input_frames())
    }
    /// The device channel of each main channel; the callback leaves every other channel at zero.
    pub fn main_dest(&self) -> &[u16] {
        &self.buffers.main_dest
    }
    /// The device channel of each output-sink channel; they follow Main's in [`Self::output`].
    pub fn sink_dest(&self) -> &[u16] {
        &self.buffers.sink_dest
    }
    pub fn fold(&self) -> &[(f32, f32); MAX_CHANNELS] {
        &self.buffers.fold
    }
    pub fn hosted(&self) -> bool {
        self.buffers.hosted
    }
    pub fn monitoring(&self) -> bool {
        self.buffers.monitoring
    }

    /// Render into the prepared output storage. Frames are capped at the fixed target block.
    pub fn render(&mut self, position: Samples, frames: usize) {
        if self.faulted() {
            for channel in &mut self.buffers.output {
                channel.iter_mut().take(frames).for_each(|sample| *sample = 0.0);
            }
            self.clear_meters();
            // The loudness reads the silent output, not the last good block's program.
            self.mix.forget_program_before_click();
            return;
        }
        let target = self.mix.active().target;
        let frames = frames.min(target.max_block as usize);
        // With the output converter's coordinates a paired ring reads the input at the positions the
        // #709 term prescribes, and the block's hardware inserts and External Instruments report
        // their term figures in this same block (ADR 0015, Amendment 2026-11-16, rules 3 and 5).
        let coordinates = self.coordinates.take();
        self.mix.input_aligned = match (&self.buffers.input, coordinates) {
            (Some(input), Some(at)) => input.pop_aligned(&mut self.mix.input, frames, target.sample_rate, at),
            (Some(input), None) => {
                input.pop_into(&mut self.mix.input, frames, target.sample_rate);
                false
            }
            (None, _) => false,
        };
        // Input that records the output this plan plays to, or that may, is taken out of the
        // mix's input here, where the input enters it (recorded and metered, not played): no
        // route, send, bus or hardware output can then carry it. One answer per block, from the ring.
        let withheld = self.buffers.input.as_ref().and_then(|input| input.withheld_channels());
        self.mix.withhold_input(withheld, frames);
        self.mix.render_active(position, frames, &mut self.buffers.output);
        self.buffers.meters.publish(&self.mix);
        // Full means an older report still awaits control. The next render tries its current
        // cumulative status, not a queue of stale reports; no field is published separately.
        let _ = self.status_tx.push(StatusReport {
            device_generation: self.mix.active().target.device,
            sample_rate: self.mix.active().target.sample_rate,
            generation: self.mix.active().generation,
            status: self.mix.status(),
        });
    }

    pub fn clear_meters(&self) {
        self.buffers.meters.clear();
    }
}

#[cfg(test)]
mod tests;
