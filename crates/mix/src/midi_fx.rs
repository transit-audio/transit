//! The MIDI effect chain of an instrument track (#201, ADR 0036), on the audio thread.
//!
//! Every event the mix gives an instrument leaves [`InstrumentEvents`](crate::events) through one
//! call (its `send`): live input, clips, the controller chase, the releases of a seek, a Stop or a
//! failure. While the track has MIDI effects that call hands the event to this host instead of the
//! plug-in. Within a block ([`MidiFxHost::begin`] to [`MidiFxHost::flush`]) the host collects the
//! block's events; right before the instrument processes, it runs them through the effects in
//! chain order and gives the instrument what comes out, at the offsets the effects wrote. Outside a
//! block (a Stop, a seek, a failure) an event runs through the chain at once, at offset 0, through
//! each effect's call in which no time passes (`MidiEffect::process_between`, ADR 0057 slice P2).
//!
//! **Order and offsets.** Each effect gets its input sorted by offset (a stable sort: events at
//! one offset keep the order the mix gave them) and may move, add, remove or rewrite events. An
//! event an effect writes at or past the end of the block waits in that effect's carry and joins
//! the next effect's input (or the instrument's) in the block it is due, ahead of that block's
//! own events at its offset; one overdue (a block the strip did not render) lands at offset 0.
//!
//! **Bypass is transparent.** A bypassed effect is skipped: its input is its output, event for
//! event. A chain whose every effect is bypassed gives the instrument exactly the events, offsets
//! and order it would get with no chain.
//!
//! **Edits end the track's voices (ADR 0057, decision 2.13, slice P3a).** Adding, removing,
//! moving or bypassing an effect changes what a note's release would go through, so in the block
//! where the new chain is installed, before any of that block's events and all at offset 0: the
//! host sends a note-off for every note it started on the instrument (it tracks them), forgets
//! carried events, resets every effect and swallows the later releases of notes that started
//! before the edit; at the first insertion (the host was inactive, so the mix gave its notes to
//! the instrument directly) the mix ends those voices through its own note table; then the host
//! gives a pedal-up for every pedal the instrument holds down (`edit`), and the mix presses
//! none again (its holders are marked stale). Expression is kept: nothing else is sent. A
//! parameter change is not an edit: each effect pairs its own notes (Transpose remembers each
//! note's shift). Stop and panic end the chain's notes the same way before the mix releases its
//! sources, without the edit's pedal-ups. Every edit, Stop and panic also clears the refused table
//! (`delivery`); a plan adopted with the same chain changes none of the tables.
//!
//! **Capacity and final acceptance (ADR 0057, slice P3b).** The chain's input buffer and each
//! effect's output buffer hold at most [`MIDI_FX_BLOCK`] events a block, of which at most
//! [`MIDI_FX_NON_RELEASE`] are not releases: a release is admitted while the buffer holds fewer
//! than [`MIDI_FX_BLOCK`], anything else while it also holds fewer than [`MIDI_FX_NON_RELEASE`]
//! non-releases, and an admitted event is never evicted later (`output`). An effect's events due
//! in the block from its carry enter its buffer before it writes. Each effect carries at most
//! [`MIDI_FX_CARRY`] events to later blocks; a release a full carry cannot hold evicts its own
//! carried note-on when there is one (both go, the note never sounded), otherwise the newest
//! carried note-on, otherwise the first carried non-release; a carry of releases alone delivers it
//! at the block's last offset (#281). Refusals are counted in [`MidiFxCounts`] (in the engine's
//! [`EventStatus`](crate::EventStatus)). A release the chain's input refuses is retried by the mix
//! at the next block. After the last effect the host owns delivery (`delivery`): it tracks
//! [`MIDI_FX_NOTES`] delivered notes and as many it did not deliver, consumes the note-off of a
//! note it did not deliver and one that matches nothing it delivered, gives a release the
//! instrument refuses again at offset 0 of the next block, directly (up to [`MIDI_FX_RETRY`] at
//! once), and resets the whole chain once, after the block, when a release finds an effect's
//! buffer full or a note-on finds the refused table full (the reset barrier).
//! Nothing here allocates, locks or logs: the
//! storage is made with the instrument's event state, off the audio thread, and a built-in effect
//! is a value made in place ([`Builtin`]).

#[cfg(feature = "testing")]
use transit_dsp::event::NoteId;
use transit_dsp::event::{Message, PluginEvent};
use transit_dsp::midi_fx::{Builtin, MidiOut, TimedEvent};
use transit_dsp::{Plugin, Transport};
use transit_model::{AutoParam, MAX_MIDI_EFFECTS, MidiEffectSlot, Track};
use transit_time::Samples;

use crate::note_view::NoteView;

mod delivery;
mod edit;
mod hosted;
pub(crate) mod latency;
mod ledger;
mod output;
use delivery::{NO_NOTE, Note, Trigger, oldest};
use hosted::Hosted;
pub(crate) use hosted::{HostedStore, hosts_stages};
pub use hosted::{Silence, SilentStage};
use output::Output;

/// Events one block takes into the chain, and each effect writes, at most.
pub const MIDI_FX_BLOCK: usize = 512;
/// Non-release events among them at most.
pub const MIDI_FX_NON_RELEASE: usize = 384;
/// Events each effect holds for later blocks at most.
pub const MIDI_FX_CARRY: usize = 64;
/// Notes the host tracks at once in each of its tables: the ones it started on the instrument, the
/// ones it did not deliver and the ones it was given (more than an instrument holds open, 224).
pub const MIDI_FX_NOTES: usize = 256;
/// Releases from the chain that the instrument's own queue refused, held for the next block.
pub const MIDI_FX_RETRY: usize = 64;

/// The chain's counters, cumulative for the instrument's life (read through
/// [`MixEngine::event_status`](crate::MixEngine::event_status)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct MidiFxCounts {
    /// Events a full block buffer refused: the chain's input (the mix retries a refused release)
    /// or an effect's output; and note-ons not delivered for a full table of delivered notes.
    pub overflow: u64,
    /// Note-ons refused at admission to a full output or input buffer, or not delivered for a full
    /// table of delivered notes.
    pub refused_ons: u64,
    /// Note-offs the delivery consumed: a note-on it did not deliver, or nothing it delivered.
    pub consumed_releases: u64,
    /// Reset barriers run: a release found an effect's buffer full, or a note-on the refused table.
    pub safety_resets: u64,
    /// Note-ons a reset barrier dropped with no record: the one that found the refused table full
    /// and each later one of its block, or every note-on of a block whose effect refused a release.
    pub dropped_ons: u64,
    /// Delivered notes a reset barrier ended explicitly.
    pub released_on_overflow: u64,
    /// Events due in a later block that a full carry could not hold, or that a release displaced
    /// from it (a release is never dropped for room).
    pub carry_overflow: u64,
    /// Notes the host ended because the chain changed under them, or at a Stop.
    pub released_on_edit: u64,
    /// Carried events forgotten at a chain edit or a Stop.
    pub carry_dropped: u64,
    /// Notes started on the instrument, or given to the chain, that a full note table could not
    /// track.
    pub untracked: u64,
    /// Events the instrument's own queue refused. A refused release is given again at offset 0 of
    /// the next block (up to [`MIDI_FX_RETRY`] held at once; past that it is lost and counted in
    /// `retry_overflow`).
    pub refused: u64,
    pub retry_overflow: u64,
    /// Events the instrument accepted that a full note view (#242, [`crate::note_view`]) could
    /// not keep for the track's inserts that read notes; the view ended with an all-notes-off.
    pub note_view_dropped: u64,
    /// Hosted stages (ADR 0064): releases and pressures their ledger matched to nothing (5.3).
    pub unmatched_releases: u64,
    /// Hosted stages: rejected note-ons a full record table could not keep (5.6).
    pub rejected_unrecorded: u64,
    /// Hosted stages: output events dropped by the record's table, or a note-on with an invalid
    /// address (decision 3).
    pub hosted_dropped: u64,
    /// Hosted stages: output events discarded, from a call the epoch did not accept or a failing
    /// block (decisions 6 and 7.4).
    pub hosted_discarded: u64,
    /// Hosted stages: input events the plug-in's own queue refused.
    pub hosted_refused: u64,
}

impl MidiFxCounts {
    pub(crate) fn add(&mut self, o: &MidiFxCounts) {
        let add = |a: &mut u64, b: u64| *a = a.saturating_add(b);
        add(&mut self.overflow, o.overflow);
        add(&mut self.refused_ons, o.refused_ons);
        add(&mut self.consumed_releases, o.consumed_releases);
        add(&mut self.safety_resets, o.safety_resets);
        add(&mut self.dropped_ons, o.dropped_ons);
        add(&mut self.released_on_overflow, o.released_on_overflow);
        add(&mut self.carry_overflow, o.carry_overflow);
        add(&mut self.released_on_edit, o.released_on_edit);
        add(&mut self.carry_dropped, o.carry_dropped);
        add(&mut self.untracked, o.untracked);
        add(&mut self.refused, o.refused);
        add(&mut self.retry_overflow, o.retry_overflow);
        add(&mut self.note_view_dropped, o.note_view_dropped);
        add(&mut self.unmatched_releases, o.unmatched_releases);
        add(&mut self.rejected_unrecorded, o.rejected_unrecorded);
        add(&mut self.hosted_dropped, o.hosted_dropped);
        add(&mut self.hosted_discarded, o.hosted_discarded);
        add(&mut self.hosted_refused, o.hosted_refused);
    }
}

#[derive(Clone, Copy, Debug)]
struct Carried {
    due: u64,
    event: PluginEvent,
}

const NO_CARRY: Carried = Carried { due: 0, event: TimedEvent::EMPTY.event };

struct Stage {
    uid: u64,
    /// FNV-1a of the plug-in id: an id change is an edit.
    plugin: u64,
    bypass: bool,
    /// `None`: an id this build does not know, which passes events through.
    fx: Option<Builtin>,
    /// A hosted plug-in's stage (ADR 0064 HM2): its instance is a plan cell of the strip
    /// ([`hosted`]). Its carry holds the events that wait between blocks (4.6).
    hosted: Option<Hosted>,
    carry: [Carried; MIDI_FX_CARRY],
    carry_len: usize,
    /// The latency the effect reported when last observed (`observe_latency`; ADR 0057, decision
    /// 7): its provisioned figure when the stage was made, 0 while bypassed.
    seen: usize,
}

/// The MIDI effect chain of one instrument slot. See the module documentation.
/// Events a full note view dropped in this process, across every track (the diagnostics report;
/// the per-engine figure is [`MidiFxCounts::note_view_dropped`]).
static NOTE_VIEW_DROPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many events the note views dropped since transit started (#246): the report's figure.
#[must_use]
pub fn note_view_dropped_total() -> u64 {
    NOTE_VIEW_DROPPED.load(std::sync::atomic::Ordering::Relaxed)
}

pub(crate) struct MidiFxHost {
    stages: [Option<Stage>; 2 * MAX_MIDI_EFFECTS],
    /// Effects in the chain (the first `len` stages).
    len: usize,
    /// How many of them are the rack's (a member runs its rack's chain first).
    n_rack: usize,
    /// The next host note id a hosted stage gives (31 bits; ADR 0064, 5.1): one counter for the
    /// chain, running on across barriers and instances.
    next_host: u32,
    /// Within a block: events are collected, not run at once.
    capturing: bool,
    frames: u32,
    /// The render frame of the current block's start (of the next block's, between blocks): carried
    /// events are due against it.
    clock: u64,
    a: [TimedEvent; MIDI_FX_BLOCK],
    a_len: usize,
    /// Non-release events among the first `a_len` collected (the input's admission).
    a_held: usize,
    b: Output,
    merged: Output,
    /// Notes the host started on the instrument.
    out: [Note; MIDI_FX_NOTES],
    /// Note-ons the host did not deliver (the refused table): their note-offs are consumed.
    refusals: [Note; MIDI_FX_NOTES],
    /// The last sequence number given to an entry of `out`, `refusals` or `given`.
    seq: u64,
    /// Within a block's run: the reset barrier's trigger, if one came.
    barrier: Option<Trigger>,
    /// Notes the chain was given and has not seen released.
    given: [Note; MIDI_FX_NOTES],
    /// Used entries of `given`.
    given_len: usize,
    /// Refused releases, given again at the start of the next block.
    retry: [PluginEvent; MIDI_FX_RETRY],
    retry_len: usize,
    epoch: u32,
    pub(crate) counts: MidiFxCounts,
    /// What the instrument accepted this block, for the inserts that read notes (#242). Kept here
    /// because every event to the instrument leaves through this host or past it
    /// ([`MidiFxHost::give`]).
    pub(crate) notes: NoteView,
    /// The instrument's pedal values as it accepted them, for a chain edit's pedal-ups (`edit`).
    pedals: edit::PedalTable,
}

/// What [`MidiFxHost::begin`] found: the chain changed. `first`: the host was inactive before
/// (the first insertion, ADR 0057 slice P3a), so the mix gave its notes to the instrument
/// directly and ends them through its own table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChainEdit {
    pub(crate) first: bool,
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn key_of(m: &Message) -> Option<u8> {
    match *m {
        Message::NoteOn { key, .. } | Message::NoteOff { key, .. } | Message::PolyPressure { key, .. } => Some(key),
        _ => None,
    }
}

/// A stable, allocation-free sort by offset (blocks are short and nearly sorted).
fn sort_by_offset(events: &mut [TimedEvent]) {
    for i in 1..events.len() {
        let mut j = i;
        while j > 0 && events.get(j - 1).zip(events.get(j)).is_some_and(|(x, y)| x.offset > y.offset) {
            events.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// The value of MIDI effect `index`'s parameter `id` at `pos`: its automation lane while the
/// track reads automation and the lane has points, else the stored value.
fn param_value(t: &Track, index: usize, fx: &MidiEffectSlot, id: &str, pos: Samples) -> Option<f32> {
    let slot = AutoParam::midi_effect_slot(index)?;
    let lane = t
        .automation
        .iter()
        .filter(|_| t.mixer.automation_mode.reads())
        .find(|l| matches!(&l.param, AutoParam::Plugin { slot: s, param } if *s == slot && param == id))
        .filter(|l| !l.points.is_empty());
    match lane {
        Some(l) => Some(l.value_at(pos, 0.0)),
        None => fx.params.get(id).copied(),
    }
}

impl MidiFxHost {
    /// Made off the audio thread, with the instrument's event state.
    pub(crate) fn new() -> Box<Self> {
        Box::new(MidiFxHost {
            stages: std::array::from_fn(|_| None),
            len: 0,
            n_rack: 0,
            next_host: 0,
            capturing: false,
            frames: 0,
            clock: 0,
            a: [TimedEvent::EMPTY; MIDI_FX_BLOCK],
            a_len: 0,
            a_held: 0,
            b: Output::new(),
            merged: Output::new(),
            out: [NO_NOTE; MIDI_FX_NOTES],
            refusals: [NO_NOTE; MIDI_FX_NOTES],
            seq: 0,
            barrier: None,
            given: [NO_NOTE; MIDI_FX_NOTES],
            given_len: 0,
            retry: [TimedEvent::EMPTY.event; MIDI_FX_RETRY],
            retry_len: 0,
            epoch: 0,
            counts: MidiFxCounts::default(),
            notes: NoteView::new(),
            pedals: edit::PedalTable::new(),
        })
    }

    /// Events go through the host: it has effects, carried events, releases to swallow, or notes
    /// it started on the instrument or did not deliver (with no effects, too: their releases must
    /// reach the tables).
    pub(crate) fn active(&self) -> bool {
        self.len > 0 || self.given_len > 0 || self.pending() || self.out.iter().chain(&self.refusals).any(|n| n.used)
    }

    /// Carried events wait for a later block.
    pub(crate) fn pending(&self) -> bool {
        self.retry_len > 0 || self.stages.iter().flatten().any(|s| s.carry_len > 0)
    }

    /// Start of a block of `frames` at render frame `frame`: the chain follows `t.midi_effects` (an
    /// edit ends the chain's notes on `plugin`, see the module documentation), each effect gets its
    /// parameter values at `pos`, the transport and the sample rate, and events are collected until
    /// [`MidiFxHost::flush`]. Returns the edit when the chain changed: the caller completes its
    /// steps (ADR 0057, 2.13; [`crate::events`]), before any of the block's events.
    #[cfg(test)]
    pub(crate) fn begin(
        &mut self,
        plugin: &mut dyn Plugin,
        t: &Track,
        rack: Option<&Track>,
        pos: Samples,
        transport: &Transport,
        sample_rate: f64,
        frame: u64,
        frames: usize,
    ) -> Option<ChainEdit> {
        self.begin_with(plugin, &mut [], &[], t, rack, pos, transport, sample_rate, frame, frames)
    }

    /// [`MidiFxHost::begin`] with the instances of the track's hosted stages (`cells`, by position
    /// in its own chain, ADR 0064 HM2): a hosted stage's instance arriving or leaving, a state the
    /// user did not ask for entered or left, or a new lifecycle generation is a barrier with an
    /// edit's steps, before the block's events ([`hosted`]). `provision`: the latency the adopted
    /// plan provisions for each stage that asks for one ([`latency`]), given to each effect after
    /// its parameters and the sample rate, before it processes (ADR 0057, decision 7).
    pub(crate) fn begin_with(
        &mut self,
        plugin: &mut dyn Plugin,
        cells: &mut [Option<crate::PluginSlot>],
        provision: &[(u64, usize)],
        t: &Track,
        rack: Option<&Track>,
        pos: Samples,
        transport: &Transport,
        sample_rate: f64,
        frame: u64,
        frames: usize,
    ) -> Option<ChainEdit> {
        // A member of a rack runs the rack's chain first, then its own (ADR 0036, racks): the
        // rack's effects feed every member the same way. Both run in full: the rack's up to
        // `MAX_MIDI_EFFECTS`, then the member's up to as many.
        let n_rack = rack.map_or(0, |r| r.midi_effects.len().min(MAX_MIDI_EFFECTS));
        let n = n_rack + t.midi_effects.len().min(MAX_MIDI_EFFECTS);
        let entry = |i: usize| match rack.filter(|_| i < n_rack) {
            Some(r) => r.midi_effects.get(i).map(|w| (r, i, w)),
            None => t.midi_effects.get(i - n_rack).map(|w| (t, i - n_rack, w)),
        };
        let same = n == self.len
            && (0..n).zip(self.stages.iter()).all(|(i, s)| {
                entry(i)
                    .is_some_and(|(_, _, w)| s.as_ref().is_some_and(|s| s.uid == w.uid.get() && s.bypass == w.bypass && s.plugin == fnv(&w.plugin)))
            });
        let mut edit = (!same).then(|| ChainEdit { first: !self.active() });
        if !same {
            self.end_notes(plugin);
            for (i, slot) in self.stages.iter_mut().enumerate() {
                let Some((_, _, w)) = entry(i).filter(|_| i < n) else {
                    *slot = None;
                    continue;
                };
                let fx = Builtin::new(&w.plugin);
                let hosted = crate::is_third_party(&w.plugin).then(|| Hosted::new(&w.plugin, i < n_rack));
                match slot {
                    Some(s) => {
                        // A stage that stays failed through an edit stays failed until Stop (7.4).
                        let failed = s.uid == w.uid.get() && s.hosted.is_some_and(|h| h.failed);
                        s.uid = w.uid.get();
                        s.plugin = fnv(&w.plugin);
                        s.bypass = w.bypass;
                        s.fx = fx;
                        s.hosted = hosted.map(|h| Hosted { failed, ..h });
                        s.carry_len = 0;
                        s.seen = latency::of(provision, s.uid);
                    }
                    None => {
                        *slot = Some(Stage {
                            uid: w.uid.get(),
                            plugin: fnv(&w.plugin),
                            bypass: w.bypass,
                            fx,
                            hosted,
                            carry: [NO_CARRY; MIDI_FX_CARRY],
                            carry_len: 0,
                            seen: latency::of(provision, w.uid.get()),
                        });
                    }
                }
            }
            self.len = n;
            self.n_rack = n_rack;
        }
        // The hosted stages' check (ADR 0064, decision 6's table): after an edit it only records
        // what it found (the edit was the barrier).
        let barrier = self.check_hosted(cells, n, n_rack);
        if barrier && edit.is_none() {
            self.end_notes(plugin);
            edit = Some(ChainEdit { first: false });
        }
        for (i, s) in self.stages.iter_mut().enumerate().take(n) {
            let Some((owner, index, w)) = entry(i) else { continue };
            let Some(s) = s.as_mut().filter(|s| !s.bypass) else { continue };
            let uid = s.uid;
            let Some(fx) = s.fx.as_mut() else { continue };
            let fx = fx.effect();
            for p in fx.info().params {
                if let Some(v) = param_value(owner, index, w, p.id, pos) {
                    fx.set_param(p.id, v);
                } else if fx.param(p.id) != Some(p.default) {
                    fx.set_param(p.id, p.default);
                }
            }
            fx.set_transport(transport);
            fx.set_sample_rate(sample_rate);
            // Deferred activation: the effect plays with what the adopted plan compensates, whatever
            // its parameters ask for now (a stage with no figure is provisioned none).
            fx.set_provisioned_latency(latency::of(provision, uid));
        }
        self.frames = u32::try_from(frames).unwrap_or(u32::MAX).max(1);
        // A block the strip did not render (a render worker held it) leaves carried events overdue:
        // they land at offset 0.
        self.clock = frame;
        self.capturing = true;
        edit
    }

    /// Takes one event from the mix: collected within a block, else run through the chain now
    /// and given to `plugin` at offset 0. False when it could not be taken (counted; the mix
    /// retries a release).
    pub(crate) fn take(&mut self, plugin: &mut dyn Plugin, offset: u32, ev: &PluginEvent) -> bool {
        // The release of a note that started before a chain edit: the edit already ended it.
        let off = matches!(ev.message, Message::NoteOff { .. });
        let known = key_of(&ev.message)
            .filter(|_| self.given_len > 0 && !matches!(ev.message, Message::NoteOn { .. }))
            .and_then(|key| oldest(&self.given, ev, key));
        if let Some(n) = known
            && self.given.get(n).is_some_and(|n| n.epoch != self.epoch)
        {
            if off {
                self.forget_given(n);
            }
            return true;
        }
        if self.capturing {
            // The input's admission (P3b): a release while the buffer holds fewer than its
            // capacity, anything else while it also holds fewer than the non-release limit.
            let release = ev.is_release();
            let room = release || self.a_held < MIDI_FX_NON_RELEASE;
            let Some(slot) = self.a.get_mut(self.a_len).filter(|_| room) else {
                self.counts.overflow = self.counts.overflow.saturating_add(1);
                if matches!(ev.message, Message::NoteOn { .. }) {
                    self.counts.refused_ons = self.counts.refused_ons.saturating_add(1);
                }
                return false;
            };
            *slot = TimedEvent { offset: offset.min(self.frames - 1), event: *ev };
            self.a_len += 1;
            self.a_held += usize::from(!release);
        } else {
            let Some(slot) = self.a.first_mut() else { return false };
            *slot = TimedEvent { offset: 0, event: *ev };
            self.a_len = 1;
            self.run(plugin, &mut [], 1, false);
        }
        if let Some(n) = known.filter(|_| off) {
            self.forget_given(n);
        }
        if let Message::NoteOn { key, .. } = ev.message {
            match self.given.iter().position(|n| !n.used) {
                Some(n) => {
                    let seq = self.next_seq();
                    if let Some(n) = self.given.get_mut(n) {
                        *n = Note { used: true, channel: ev.channel & 0x0F, key, voice: ev.note_id, epoch: self.epoch, seq };
                        self.given_len += 1;
                    }
                }
                None => self.counts.untracked = self.counts.untracked.saturating_add(1),
            }
        }
        true
    }

    fn forget_given(&mut self, n: usize) {
        if let Some(n) = self.given.get_mut(n).filter(|n| n.used) {
            *n = NO_NOTE;
            self.given_len = self.given_len.saturating_sub(1);
        }
    }

    /// End of the block's collection: the block's events through the chain, then to `plugin`,
    /// right before it processes.
    #[cfg(test)]
    pub(crate) fn flush(&mut self, plugin: &mut dyn Plugin) {
        let _ = self.flush_with(plugin, &mut []);
    }

    /// [`MidiFxHost::flush`] with the instances of the track's hosted stages (as `begin_with`).
    /// True when a hosted stage's barrier ran in the block (an edit: the caller makes the mix
    /// press nothing again, [`crate::events`]).
    pub(crate) fn flush_with(&mut self, plugin: &mut dyn Plugin, cells: &mut [Option<crate::PluginSlot>]) -> bool {
        if !self.capturing {
            return false;
        }
        self.capturing = false;
        let frames = self.frames;
        let edit = self.run(plugin, cells, frames, true);
        self.clock = self.clock.saturating_add(u64::from(frames));
        edit
    }

    /// Stop or panic: ends every note the chain started and forgets what it carries and holds;
    /// the releases the mix sends next for the chain's input are swallowed. A hosted stage failed
    /// by a processing error runs again from the next block (ADR 0064, 7.4: Stop ends a failure,
    /// and this barrier is the one that ends it).
    pub(crate) fn panic(&mut self, plugin: &mut dyn Plugin) {
        if self.active() {
            for h in self.stages.iter_mut().flatten().filter_map(|s| s.hosted.as_mut()).filter(|h| h.failed) {
                h.failed = false;
                h.state = None;
            }
            self.end_notes(plugin);
        }
    }

    /// Whether the chain holds a hosted stage with `uid` that is not bypassed (whose figure the
    /// plan requests; ADR 0064 HM6).
    pub(crate) fn runs_hosted(&self, uid: u64) -> bool {
        self.stages.iter().take(self.len).flatten().any(|s| s.uid == uid && s.hosted.is_some() && !s.bypass)
    }

    /// After a rendered block: whether any stage's reported latency differs from what it reported
    /// when last observed (a bypassed stage, or one without a built-in effect, reports none), so
    /// the runtime asks for a plan that provisions it (ADR 0057, decision 7; `observe_raw`). A
    /// fresh stage starts from its provisioned figure, which its first plan read from it, so it
    /// changes nothing. Bounded by the chain's stages; allocates nothing.
    pub(crate) fn observe_latency(&mut self) -> bool {
        let mut changed = false;
        // A hosted stage's instance is observed through its plan cell (`observe_raw`, ADR 0064 HM6).
        for s in self.stages.iter_mut().take(self.len).flatten().filter(|s| s.hosted.is_none()) {
            let reported = s.fx.as_ref().filter(|_| !s.bypass).map_or(0, |fx| fx.effect_ref().latency());
            changed |= std::mem::replace(&mut s.seen, reported) != reported;
        }
        changed
    }

    /// Runs `a` (`a_len` events at offsets below `frames`) through the chain and gives the result
    /// to `plugin`. `block`: a rendered block, whose carried events come due (else an event run
    /// between blocks through each effect's no-time call, which only adds to the carries).
    fn run(&mut self, plugin: &mut dyn Plugin, cells: &mut [Option<crate::PluginSlot>], frames: u32, block: bool) -> bool {
        let mut edit = false;
        if block {
            // Last block's refused releases first, at offset 0, directly (P3b).
            self.give_retries(plugin);
        }
        let len = self.a_len.min(MIDI_FX_BLOCK);
        if let Some(a) = self.a.get_mut(..len) {
            sort_by_offset(a);
        }
        let end = self.clock.saturating_add(u64::from(frames));
        for i in 0..self.len {
            if self.stages.get(i).and_then(Option::as_ref).is_some_and(|s| !s.bypass && s.hosted.is_some()) {
                edit |= self.run_hosted(plugin, cells, i, frames, block);
                continue;
            }
            let Some(stage) = self.stages.get_mut(i).and_then(Option::as_mut) else { continue };
            let Some(fx) = stage.fx.as_mut().filter(|_| !stage.bypass) else { continue };
            // The effect's buffer: this block's carried events first, then what the effect writes
            // (P3b: they enter the buffer before it writes, ahead of its events at their offset).
            self.b.clear();
            if block {
                let mut k = 0;
                while k < stage.carry_len {
                    let Some(c) = stage.carry.get(k).copied() else { break };
                    if c.due < end {
                        self.b.push(TimedEvent {
                            offset: u32::try_from(c.due.saturating_sub(self.clock)).unwrap_or(0).min(frames - 1),
                            event: c.event,
                        });
                        stage.carry.copy_within(k + 1..stage.carry_len, k);
                        stage.carry_len -= 1;
                    } else {
                        k += 1;
                    }
                }
            }
            let mut sink = |e| self.b.push(e);
            let mut out = MidiOut::with_sink(&mut sink);
            let input = self.a.get(..self.a_len).unwrap_or_default();
            if block {
                fx.effect().process(input, &mut out, frames);
            } else {
                // Between blocks no time passes (ADR 0057, slice P2; #559, third item).
                fx.effect().process_between(input, &mut out);
            }
            let (refused, refused_ons) = (out.refused(), out.refused_ons());
            // MidiOut counts every refusal, the effect's own schedule's included; the buffer
            // counts its own, which `counts.add` adds below.
            self.counts.overflow = self.counts.overflow.saturating_add(u64::from(refused.saturating_sub(self.b.refused)));
            self.counts.refused_ons = self.counts.refused_ons.saturating_add(u64::from(refused_ons).saturating_sub(self.b.counts.refused_ons));
            self.counts.add(&self.b.counts);
            if self.b.release_refused {
                // The reset barrier: no note-on of this block is delivered (P3b).
                self.barrier = Some(Trigger::Stage);
            }
            self.merged.clear();
            for mut e in self.b.events() {
                if e.offset >= frames {
                    let due = self.clock.saturating_add(u64::from(e.offset));
                    if let Some(c) = stage.carry.get_mut(stage.carry_len) {
                        *c = Carried { due, event: e.event };
                        stage.carry_len += 1;
                        continue;
                    }
                    self.counts.carry_overflow = self.counts.carry_overflow.saturating_add(1);
                    if !e.event.is_release() {
                        continue;
                    }
                    // A release evicts its own carried note-on when there is one: the newest matching on
                    // before the release is its own, and the note never sounded, so both go. Otherwise it
                    // takes the newest carried note-on. Either way no off reaches the instrument before
                    // its on (#281).
                    let own = stage.carry.get(..stage.carry_len).unwrap_or_default().iter().rposition(|c| {
                        matches!(c.event.message, Message::NoteOn { .. })
                            && c.event.channel == e.event.channel
                            && key_of(&c.event.message) == key_of(&e.event.message)
                            && (e.event.note_id == PluginEvent::NO_ID || c.event.note_id == e.event.note_id)
                    });
                    if let Some(k) = own {
                        stage.carry.copy_within(k + 1..stage.carry_len, k);
                        stage.carry_len -= 1;
                        continue;
                    }
                    let carried = stage.carry.get(..stage.carry_len).unwrap_or_default();
                    let victim = carried
                        .iter()
                        .rposition(|c| matches!(c.event.message, Message::NoteOn { .. }))
                        .or_else(|| carried.iter().position(|c| !c.event.is_release()));
                    if let Some(c) = victim.and_then(|k| stage.carry.get_mut(k)) {
                        *c = Carried { due, event: e.event };
                        continue;
                    }
                    // Every carried event is a release, so this one's note-on is not among them.
                    e.offset = frames - 1;
                }
                self.merged.push(e);
            }
            self.counts.add(&self.merged.counts);
            let mut n = 0;
            for (slot, e) in self.a.iter_mut().zip(self.merged.events()) {
                *slot = e;
                n += 1;
            }
            self.a_len = n;
            if let Some(a) = self.a.get_mut(..n) {
                sort_by_offset(a);
            }
        }
        let n = self.a_len;
        self.a_len = 0;
        self.a_held = 0;
        for i in 0..n {
            let Some(e) = self.a.get(i).copied() else { break };
            self.deliver(plugin, e.offset, &e.event);
        }
        if self.barrier.take().is_some() {
            // The reset barrier, once for the whole chain, after the block's last event: native
            // note-offs end the accepted voices (CLAP note-only ports and VST3 instruments
            // without CC mappings can ignore channel-mode messages), then the safety controllers.
            self.end_notes_at(plugin, frames - 1, true);
        }
        edit
    }

    /// Gives one event to the instrument and, when it accepts it, keeps it in the note view (#242).
    /// Every event the mix gives an instrument goes through here: the chain's deliveries and
    /// releases, and the note table's own when the track has no MIDI effects.
    pub(crate) fn give(&mut self, plugin: &mut dyn Plugin, offset: u32, ev: &PluginEvent) -> bool {
        let ok = plugin.event(offset, ev);
        if ok {
            self.pedals.accepted(ev);
            let lost = self.notes.record(offset, ev);
            self.note_view_lost(lost);
        }
        ok
    }

    pub(crate) fn note_view_lost(&mut self, lost: u64) {
        self.counts.note_view_dropped = self.counts.note_view_dropped.saturating_add(lost);
        if lost > 0 {
            NOTE_VIEW_DROPPED.fetch_add(lost, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Test seam (feature `testing`; ADR 0029, amendment for #742, section 14): the host's state
    /// record at a block boundary. Scope: the host is not capturing and holds no collected
    /// events (asserted). `a` beyond its empty prefix, `b` and `merged` are unobservable: each
    /// is overwritten before it is read (`a` by `begin`'s collection and the chain's copy back
    /// from `merged`, `b` by `self.b.clear()` before each effect writes it in `run`, `merged` by
    /// `self.merged.clear()` before each merge), witnessed by the mix-state gate's poison
    /// controls. `counts` is telemetry.
    #[cfg(feature = "testing")]
    pub(crate) fn record(&self, w: &mut transit_state_record::Writer<'_>) {
        let MidiFxHost {
            stages,
            len,
            n_rack,
            next_host,
            capturing,
            frames,
            clock,
            a: _,
            a_len,
            a_held,
            b: _,
            merged: _,
            out,
            refusals,
            seq,
            barrier,
            given,
            given_len,
            retry,
            retry_len,
            epoch,
            counts: _,
            notes,
            pedals,
        } = self;
        assert!(
            !*capturing && *a_len == 0 && *a_held == 0 && barrier.is_none(),
            "a MIDI effect host captured or held events at a block boundary (section 14 scope)"
        );
        w.usize(stages.len());
        for s in stages {
            w.present(s.as_ref(), |w, Stage { uid, plugin, bypass, fx, hosted, carry, carry_len, seen }| {
                w.u64(*uid);
                w.u64(*plugin);
                w.bool(*bypass);
                w.present(fx.as_ref(), |w, fx| {
                    let e = fx.effect_ref();
                    w.bytes(e.info().id.as_bytes());
                    e.fingerprint(w);
                });
                w.present(hosted.as_ref(), |w, h| {
                    // `seen` is the export report's telemetry (7.5): nothing the stage does reads it.
                    let Hosted { vst3, on_rack, inst, epoch, reset_done, reset_request, clear_ledger, state, failed, seen: _ } = h;
                    w.bool(*vst3);
                    w.bool(*on_rack);
                    w.u64(*inst);
                    w.present(*epoch, |w, g| w.u64(g));
                    w.bool(*reset_done);
                    w.bool(*reset_request);
                    w.bool(*clear_ledger);
                    w.present(*state, |w, s| w.u8(s as u8));
                    w.bool(*failed);
                });
                w.usize(*carry_len);
                for Carried { due, event } in carry.get(..*carry_len).unwrap_or(carry) {
                    w.u64(*due);
                    crate::fingerprint::event_record(w, event);
                }
                w.usize(*seen);
            });
        }
        w.usize(*len);
        w.usize(*n_rack);
        w.u32(*next_host);
        w.u32(*frames);
        w.u64(*clock);
        let note = |w: &mut transit_state_record::Writer<'_>, n: &Note| {
            let Note { used, channel, key, voice, epoch, seq } = n;
            w.bool(*used);
            if *used {
                w.u8(*channel);
                w.u8(*key);
                w.i32(*voice);
                w.u32(*epoch);
                w.u64(*seq);
            }
        };
        out.iter().for_each(|n| note(w, n));
        refusals.iter().for_each(|n| note(w, n));
        w.u64(*seq);
        given.iter().for_each(|n| note(w, n));
        w.usize(*given_len);
        w.usize(*retry_len);
        for e in retry.get(..*retry_len).unwrap_or(retry) {
            crate::fingerprint::event_record(w, e);
        }
        w.u32(*epoch);
        notes.record_state(w);
        pedals.record(w);
    }

    /// Test seam (feature `testing`, #742's omission controls): one field of the host (the
    /// edit epoch, one more retry, the note view's `full`).
    #[cfg(feature = "testing")]
    pub(crate) fn nudge(&mut self, what: crate::Nudge) -> bool {
        match what {
            crate::Nudge::MidiEpoch => self.epoch = self.epoch.wrapping_add(1),
            crate::Nudge::MidiRetry => {
                let Some(slot) = self.retry.get_mut(self.retry_len) else { return false };
                *slot = PluginEvent { channel: 0, note_id: PluginEvent::NO_ID, message: Message::NoteOff { key: 64, velocity: 0, id: NoteId::NONE } };
                self.retry_len += 1;
            }
            crate::Nudge::NoteViewFull => self.notes.nudge_full(),
            _ => return false,
        }
        true
    }

    /// Test seam (feature `testing`, #742 section 14's window rule): each effect of the chain
    /// (`stages[..len]`, the rack's then the track's) that holds one, bypassed or not: its
    /// registry entry and whether it declares its record complete.
    #[cfg(feature = "testing")]
    pub(crate) fn chain_facts(&self) -> impl Iterator<Item = (&'static str, bool)> + '_ {
        self.stages.iter().take(self.len).flatten().filter_map(|s| s.fx.as_ref()).map(|fx| {
            let e = fx.effect_ref();
            (e.info().id, e.print_complete())
        })
    }

    /// Test seam (feature `testing`, #742 section 14's poison controls): fills retained storage
    /// that is unobservable at a block boundary with a fixed pattern of events (`which`: 0 the
    /// collection buffer `a`, 1 an effect's output `b`, 2 the merge `merged`), changing every
    /// entry and keeping every length and cursor. Returns the entries changed.
    #[cfg(feature = "testing")]
    pub(crate) fn poison(&mut self, which: u8) -> usize {
        let junk = |k: usize| TimedEvent {
            offset: (k % 61) as u32,
            event: PluginEvent {
                channel: (k % 16) as u8,
                note_id: -77,
                message: Message::NoteOn { key: (k % 128) as u8, velocity: 99, id: NoteId(9) },
            },
        };
        match which {
            0 => {
                let mut n = 0;
                for (k, e) in self.a.iter_mut().enumerate() {
                    n += usize::from(*e != junk(k));
                    *e = junk(k);
                }
                n
            }
            1 => self.b.poison(junk),
            _ => self.merged.poison(junk),
        }
    }

    /// Test seam (feature `testing`, #742): the last block went through the storage
    /// [`MidiFxHost::poison`] filled (`a`: the collection's first entry was written; `b` and
    /// `merged`: an effect or the merge wrote events), so a poison control reached its read path.
    #[cfg(feature = "testing")]
    pub(crate) fn poison_reached(&self, which: u8) -> bool {
        match which {
            0 => self.a.first().is_some_and(|e| e.event.note_id != -77),
            1 => self.b.events().next().is_some_and(|e| e.event.note_id != -77),
            _ => self.merged.events().next().is_some_and(|e| e.event.note_id != -77),
        }
    }
}

#[cfg(test)]
mod tests;
