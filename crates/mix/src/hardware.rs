//! Hardware inserts in a plan (ADR 0015 section 5, slice d).
//!
//! A hardware insert slot sends the strip's signal, as it stands after the slots before it, to
//! an output path's sink, and continues the chain with the signal that comes back on an input
//! path. The return read is the block the device captured during this callback, which holds what
//! was sent a measured round trip ago: the insert is a delay of that many frames, and it reports
//! exactly that as its latency, so delay compensation lines the strip up with its parallel tracks
//! like it does for a latent plug-in. Nothing here allocates on the audio thread: the send buffers
//! are laid out by the compiler, the return is read from the block of live input the engine holds,
//! and the send is summed into the sink buffer the plan already has.
//!
//! The slot is inactive, and passes the strip's signal through dry, when the plan has no live input
//! (the device is not duplex, or this is an offline render) or a path is unresolved.

use super::{MAX_LATENCY, Session, Sink, Track, TrackId, TrackKind, sink::SinkSpec};
use crate::heard::{StripHeard, Term};
use transit_model::{Insert, IoMap};

/// What a hardware insert slot will do on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HardwareState {
    /// Both paths resolve and the round trip was measured: the slot runs and reports it.
    Ready,
    /// Both paths resolve but the pair was not measured at this rate: the slot runs and reports no
    /// latency, so its track arrives late by the round trip.
    Unmeasured,
    /// The send path is not an output path of this device: the slot passes the signal through dry.
    MissingSend,
    /// The return path is not an input path of this device: the slot passes the signal through dry.
    MissingReturn,
    /// Both paths resolve but no capture stream is open (not a duplex device): the slot passes the
    /// signal through dry.
    NoInput,
    /// The insert is switched off (a session opened with a conflict, a duplicated track's copy):
    /// the slot passes the signal through dry. The reason says why.
    Disabled(String),
}

/// One hardware insert of a session as this machine sees it (the UI's card, the engine's report).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareReport {
    pub track: TrackId,
    pub slot: usize,
    pub send: String,
    pub ret: String,
    pub state: HardwareState,
    /// The measured round trip in frames, when there is one.
    pub latency: Option<u32>,
    /// The round trip the slot reports while the #709 converter term is in force (ADR 0015,
    /// Amendment 2026-11-16, rule 5): the normalized figure plus the running term for a figure with
    /// term provenance, else `latency`.
    pub aligned_latency: Option<u32>,
}

/// A hardware insert in a plan: where it sends, what it reads, and its latency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HwSpec {
    /// The insert slot of the strip.
    pub(crate) slot: u16,
    /// The sink of the plan the send plays on (`None`: the send path is unresolved).
    pub(crate) sink: Option<u16>,
    /// The width of that sink.
    pub(crate) sink_width: u16,
    /// The device input channel each return channel reads (empty: the return is unresolved).
    pub(crate) src: Vec<u16>,
    /// Frames of round trip, 0 when unmeasured: the measured total, used while the #709 term is
    /// not in force.
    pub(crate) latency: u32,
    /// Frames of round trip while the term is in force (the block's live input was aligned from the
    /// output converter's coordinates, rule 5): picked per block with that block's input, so a
    /// latency and its alignment are always adopted together.
    pub(crate) aligned_latency: u32,
    pub(crate) measured: bool,
}

impl HwSpec {
    pub(crate) fn runs(&self) -> bool {
        self.sink.is_some() && !self.src.is_empty()
    }
}

/// The latency, in frames, the hardware inserts of `t` would add: an upper bound for sizing delay
/// lines (a plan without live input adds none).
pub(crate) fn latency_of(t: &Track, io: &IoMap, rate: u32) -> usize {
    t.mixer
        .inserts
        .iter()
        .flatten()
        .filter(|i| i.active && !i.bypass)
        .filter_map(|i| i.hardware.as_ref())
        .filter(|h| h.disabled.is_none())
        .fold(0usize, |a, h| a.saturating_add(io.hardware_latencies(&h.send, &h.ret, rate).map_or(0, |(o, t)| o.max(t)) as usize))
        .min(MAX_LATENCY)
}

/// The round trip, in frames, that the insert in slot `slot` adds to its strip: `None` when it is
/// not a hardware insert (the caller handles it as a plug-in), `Some(0)` when it is one that passes
/// the signal through dry (inactive, bypassed, no live input `duplex`, or an unresolved path).
/// `aligned`: the block's live input was aligned with the #709 term in force.
/// `process_strip`, `note_insert_latency` and `KeyBank::align` all read the latency here.
/// The slot observes the figure it reports into `heard` (ADR 0072 definition 4 (c)).
pub(crate) fn slot_latency(
    ins: &Option<Insert>,
    hw: &mut [HwSlot],
    slot: usize,
    duplex: bool,
    aligned: bool,
    heard: &mut StripHeard,
) -> Option<usize> {
    let fig = slot_figure(ins, hw, slot, duplex, aligned)?;
    Some(hw.iter_mut().find(|h| usize::from(h.spec.slot) == slot).map_or(fig, |h| h.counted.see(fig, heard)))
}

/// The figure [`slot_latency`] reports, read WITHOUT observing it: for the block's preparation
/// (#837, `note_chain_latency`), which reads the chain between renders. Only a render observes
/// (and first starts the strip's sum again), so a render that misses the block never adds the
/// slot's figure to the strip's part of `S` a second time.
pub(crate) fn slot_figure(ins: &Option<Insert>, hw: &[HwSlot], slot: usize, duplex: bool, aligned: bool) -> Option<usize> {
    let ins = ins.as_ref().filter(|x| x.hardware.is_some())?;
    let h = hw.iter().find(|h| usize::from(h.spec.slot) == slot);
    Some(h.filter(|_| duplex && ins.active && !ins.bypass).map_or(0, |h| h.round_trip(aligned)))
}

/// The shared ordinary-track/master hardware branch. Hardware slots return their added latency
/// (zero for dry bypass), observed into `heard` when given (ADR 0072 definition 4 (c): a strip
/// whose sum counts it here; a master's is counted before it processes, `note_insert_latency`);
/// software slots return `None`.
pub(crate) fn run_slot(
    ins: &Option<Insert>,
    hw: &mut [HwSlot],
    slot: usize,
    buf: &mut [Vec<f32>],
    live: &super::LiveInput<'_>,
    frames: usize,
    heard: Option<&mut StripHeard>,
) -> Option<usize> {
    let ins = ins.as_ref().filter(|x| x.hardware.is_some())?;
    let Some(h) = hw.iter_mut().find(|h| usize::from(h.spec.slot) == slot) else { return Some(0) };
    let fig = if ins.active && !ins.bypass && h.run(buf, live.input, frames, live.input_offset) { h.round_trip(live.aligned) } else { 0 };
    Some(heard.map_or(fig, |heard| h.counted.see(fig, heard)))
}

/// The hardware inserts of `t` for a plan with `sinks`, an `in_channels`-wide device input, at `rate`.
pub(crate) fn specs_of(t: &Track, io: &IoMap, sinks: &[SinkSpec], in_channels: u16, rate: u32) -> Vec<HwSpec> {
    let mut out = Vec::new();
    for (slot, ins) in t.mixer.inserts.iter().enumerate() {
        let Some(h) = ins.as_ref().and_then(|i| i.hardware.as_ref()).filter(|h| h.disabled.is_none()) else { continue };
        let Ok(slot) = u16::try_from(slot) else { continue };
        let sink = sinks.iter().position(|k| k.name.eq_ignore_ascii_case(&h.send));
        // An unavailable return path (a clash with an output path, a channel past the open input;
        // ADR 0015, amendment for #431, rule 10) fails as a whole: the insert runs the flagged dry
        // bypass, never another channel.
        let src = io
            .available_input(&h.ret)
            .filter(|p| p.channels.iter().all(|&c| in_channels == 0 || c < in_channels))
            .map(|p| p.channels.clone())
            .unwrap_or_default();
        let measured = io.hardware_latencies(&h.send, &h.ret, rate);
        out.push(HwSpec {
            slot,
            sink: sink.and_then(|k| u16::try_from(k).ok()),
            sink_width: sink.and_then(|k| sinks.get(k)).map_or(0, |k| u16::try_from(k.dest.len()).unwrap_or(u16::MAX)),
            src,
            latency: measured.map_or(0, |(o, _)| o),
            aligned_latency: measured.map_or(0, |(_, t)| t),
            measured: measured.is_some(),
        });
    }
    out
}

/// Every hardware insert of `s` as the machine `io` sees it. `out_channels` and `in_channels` are
/// what the device opened (0: no device), `duplex` whether a capture stream is open, `rate` the
/// session's sample rate.
#[must_use]
pub fn hardware_report(s: &Session, io: &IoMap, out_channels: u16, in_channels: u16, duplex: bool, rate: u32) -> Vec<HardwareReport> {
    let sinks = super::plan_sinks(s, io, out_channels).sinks;
    let mut out = Vec::new();
    for t in s.tracks.iter().filter(|t| t.kind != TrackKind::Vca) {
        let specs = specs_of(t, io, &sinks, in_channels, rate);
        for (slot, ins) in t.mixer.inserts.iter().enumerate() {
            let Some(h) = ins.as_ref().and_then(|i| i.hardware.as_ref()) else { continue };
            let (state, latency) = if let Some(why) = &h.disabled {
                (HardwareState::Disabled(why.clone()), None)
            } else {
                let Some(spec) = specs.iter().find(|p| usize::from(p.slot) == slot) else { continue };
                let state = match (spec.sink.is_some(), spec.src.is_empty(), duplex, spec.measured) {
                    (false, ..) => HardwareState::MissingSend,
                    (true, true, ..) => HardwareState::MissingReturn,
                    (true, false, false, _) => HardwareState::NoInput,
                    (true, false, true, true) => HardwareState::Ready,
                    (true, false, true, false) => HardwareState::Unmeasured,
                };
                (state, spec.measured.then_some((spec.latency, spec.aligned_latency)))
            };
            let (latency, aligned_latency) = (latency.map(|l| l.0), latency.map(|l| l.1));
            out.push(HardwareReport { track: t.id, slot, send: h.send.clone(), ret: h.ret.clone(), state, latency, aligned_latency });
        }
    }
    out
}

/// A hardware insert's state in a running strip.
pub(crate) struct HwSlot {
    pub(crate) spec: HwSpec,
    /// This block's send, one buffer per sink channel.
    send: Vec<Vec<f32>>,
    /// The slot ran this block (the send is summed into its sink after the strip).
    live: bool,
    /// The figure the strip's latency sum last counted for the round trip (ADR 0072 definition 4
    /// (c)). A slot rebuilt by a structural plan starts with none.
    counted: Term,
}

impl HwSlot {
    pub(crate) fn new(spec: HwSpec, block: usize) -> Self {
        let send = vec![vec![0.0; block]; usize::from(spec.sink_width)];
        HwSlot { spec, send, live: false, counted: Term::default() }
    }

    /// The frames this slot adds when it runs: its measured round trip (the term figure when the
    /// block's input is `aligned`), 0 while a path is unresolved.
    pub(crate) fn round_trip(&self, aligned: bool) -> usize {
        match (self.spec.runs(), aligned) {
            (false, _) => 0,
            (true, true) => self.spec.aligned_latency as usize,
            (true, false) => self.spec.latency as usize,
        }
    }

    pub(crate) fn rest(&mut self) {
        self.live = false;
    }

    /// The slot's identity and its last counted round trip (#614 observation), exact: the sink its
    /// send path resolved to (`u64::MAX`: none), its measured figures (plain, aligned) and the count.
    pub(crate) fn term(&self) -> (u64, [u32; 2], Option<usize>) {
        let s = &self.spec;
        (s.sink.map_or(u64::MAX, u64::from), [s.latency, s.aligned_latency], self.counted.last())
    }

    /// Run the slot on the strip's `buf` with this block's live `input` (planar, device channels):
    /// keep the signal for the send and replace it with the return. False (and `buf` untouched)
    /// when the slot is inactive.
    pub(crate) fn run(&mut self, buf: &mut [Vec<f32>], input: &[Vec<f32>], frames: usize, offset: usize) -> bool {
        self.live = false;
        if input.is_empty() || !self.spec.runs() || buf.is_empty() {
            return false;
        }
        let n = buf.len();
        let m = self.send.len();
        for (c, dst) in self.send.iter_mut().enumerate() {
            let dst = dst.get_mut(..frames).unwrap_or(&mut []);
            if m == 1 && n > 1 {
                // A mono send takes the strip's mix.
                let g = 1.0 / n as f32;
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = buf.iter().map(|b| b.get(i).copied().unwrap_or(0.0)).sum::<f32>() * g;
                }
            } else if let Some(src) = buf.get(c.min(n - 1)) {
                for (d, x) in dst.iter_mut().zip(src.iter()) {
                    *d = *x;
                }
            }
        }
        let last = self.spec.src.len().saturating_sub(1);
        for (k, dst) in buf.iter_mut().enumerate() {
            // A mono return feeds every channel of a wider strip.
            let dev = usize::from(self.spec.src.get(k.min(last)).copied().unwrap_or(0));
            // A channel the live input does not deliver is silent: never wrapped to another input.
            let src = input.get(dev).map(|c| c.get(offset..).unwrap_or(&[]));
            let dst = dst.get_mut(..frames).unwrap_or(&mut []);
            match src {
                Some(src) => {
                    for (d, x) in dst.iter_mut().zip(src.iter()) {
                        *d = *x;
                    }
                    if src.len() < frames {
                        dst.iter_mut().skip(src.len()).for_each(|d| *d = 0.0);
                    }
                }
                None => dst.iter_mut().for_each(|d| *d = 0.0),
            }
        }
        self.live = true;
        true
    }

    /// Test seam (feature `testing`; ADR 0029, amendment for #742, section 14): the slot's
    /// configuration, of an identical adopted plan (its spec, and the send buffers' shape, which the
    /// compiler lays out from the sink's width and the block).
    #[cfg(feature = "testing")]
    pub(crate) fn record_config(&self, w: &mut transit_state_record::Writer<'_>) {
        // `counted` is the heard position's observation (ADR 0072): it changes no audio.
        let HwSlot { spec, send, live: _, counted: _ } = self;
        let HwSpec { slot, sink, sink_width, src, latency, aligned_latency, measured } = spec;
        w.u16(*slot);
        w.present(*sink, |w, k| w.u16(k));
        w.u16(*sink_width);
        w.usize(src.len());
        src.iter().for_each(|&c| w.u16(c));
        w.u32(*latency);
        w.u32(*aligned_latency);
        w.bool(*measured);
        w.usize(send.len());
        send.iter().for_each(|s| w.usize(s.len()));
    }

    /// Test seam (feature `testing`; #742 section 14): the slot's state. `live` is encoded (it
    /// decides whether `flush` sums the send into its sink), and so is the send while it is live
    /// (every channel, the whole buffer). While the slot is not live its send is unobservable:
    /// `flush` returns before reading it, and `run`, the one place that sets `live`, first writes
    /// every channel's `..frames` (the mono mix or a copy of the strip's channel), the only part
    /// `flush` then reads. The gate's poison control of an idle send witnesses it
    /// (`strip_state_completeness.rs`, `poisoning_an_idle_hardware_send_changes_no_output_and_no_print`).
    #[cfg(feature = "testing")]
    pub(crate) fn record_state(&self, w: &mut transit_state_record::Writer<'_>) {
        let HwSlot { spec: _, send, live, counted: _ } = self;
        w.bool(*live);
        if *live {
            send.iter().for_each(|s| w.f32s(s));
        }
    }

    /// Test seam (feature `testing`): fills the send with `fill`'s pattern while the slot is not
    /// live (the poison control); the values changed.
    #[cfg(feature = "testing")]
    pub(crate) fn poison_idle_send(&mut self, fill: fn(&mut [Vec<f32>], usize) -> usize) -> usize {
        if self.live { 0 } else { fill(&mut self.send, 0) }
    }

    /// Test seam (feature `testing`): the slot ran since the poison (it is live) and `left` finds
    /// no pattern value in its send.
    #[cfg(feature = "testing")]
    pub(crate) fn poison_reached(&self, left: fn(&[Vec<f32>], usize) -> usize) -> bool {
        self.live && left(&self.send, 0) == 0
    }

    /// Test seam (feature `testing`): flips `live` (the omission control).
    #[cfg(feature = "testing")]
    pub(crate) fn nudge_live(&mut self) {
        self.live = !self.live;
    }

    /// Sum this block's send into its sink.
    pub(crate) fn flush(&self, sinks: &mut [Sink], frames: usize) {
        if !self.live {
            return;
        }
        let Some(k) = self.spec.sink.and_then(|k| sinks.get_mut(usize::from(k))) else { return };
        for (d, s) in k.buf.iter_mut().zip(self.send.iter()) {
            for (d, s) in d.iter_mut().zip(s.iter()).take(frames) {
                *d += *s;
            }
        }
    }
}
