//! External Instruments in a plan (ADR 0020, slice 1).
//!
//! An instrument track's instrument slot can hold an External Instrument: the track's MIDI goes
//! out to a hardware synth (the playback layer sends it, #61) and the synth's audio comes back on
//! an input path. The plan reads that return into the strip, where a hosted instrument would
//! have rendered, gained by the device's `gain_db`, and the strip reports the device's latency C
//! at its head, as a latent hosted instrument's counts (decision 6). C is the number of plan
//! frames from the render frame of a note-on to the render frame at which its onset enters the
//! strip, so delay compensation lines the return up with every software path at Main exactly as
//! it does for a hardware insert's round trip (decision 2). MIDI is not sent early.
//!
//! C follows decision 4's lookup (`IoMap::external_latency_of`): the manual value when set, else
//! this machine's measurement of the track's port and return at the plan rate and the open
//! device's buffer, else the newest of that chain (rescaled to the rate), else none. With no live input (no duplex
//! device, an offline render), an unresolved or unchosen return, or no usable MIDI port, the strip
//! is silent and reports 0, so delay compensation does not move while the hardware is absent.
//! Nothing here allocates on the audio thread: the return is read from the block of live input the
//! engine holds.

use super::{MAX_LATENCY, Session, Track, TrackId, TrackKind};
use transit_model::{ExternalSource, IoMap};

/// What an External Instrument will do on this machine, as far as the plan knows (the MIDI port's
/// presence comes from the playback layer's output thread).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalState {
    /// The return resolves, live input is open and a latency is set: the strip plays the return.
    Ready,
    /// As `Ready`, but no latency is set: the synth sounds late by its round trip.
    Unmeasured,
    /// No return path chosen yet.
    NoReturn,
    /// The return path is not an input path of this device.
    MissingReturn,
    /// No capture stream is open (not a duplex device).
    NoInput,
    /// The track sends its MIDI nowhere usable (no port chosen, or the port is missing).
    NoPort,
}

/// One External Instrument of a session as this machine sees it (the UI's card).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalReport {
    pub track: TrackId,
    pub ret: String,
    pub state: ExternalState,
    /// The latency C in plan frames the device reports when it plays.
    pub latency: Option<u32>,
    /// C while the #709 converter term is in force (ADR 0015, Amendment 2026-11-16, rule 5).
    pub aligned_latency: Option<u32>,
    /// Where `latency` comes from: the manual value, a measurement of this exact key, or one made
    /// at another rate or buffer (shown with "measure again").
    pub source: Option<ExternalSource>,
}

/// An External Instrument in a plan: the device input channel each strip channel reads, and C.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtSpec {
    /// The device input channels of the return (empty: the strip is silent).
    pub(crate) src: Vec<u16>,
    /// Frames of latency, 0 when none is set: C as measured (or the manual value), used while the
    /// #709 term is not in force.
    pub(crate) latency: u32,
    /// C while the term is in force, picked per block with that block's live input (rule 5).
    pub(crate) aligned_latency: u32,
}

/// C for `t` at `rate`, in plan frames, by decision 4's lookup through this machine's table `io`
/// (manual, exact measurement, newest measurement rescaled, none), as `(measured, aligned)`: the
/// second is the figure while the #709 term is in force.
pub(crate) fn device_latency(t: &Track, io: &IoMap, rate: u32) -> Option<(u32, u32)> {
    io.external_latency_of(t, rate).map(|l| (l.frames.min(MAX_LATENCY as u32), l.aligned.min(MAX_LATENCY as u32)))
}

/// The latency, in frames, `t`'s External Instrument would add: an upper bound for sizing delay
/// lines (a plan without live input adds none).
pub(crate) fn latency_of(t: &Track, io: &IoMap, rate: u32) -> usize {
    if t.inactive || t.freeze.is_some() { 0 } else { device_latency(t, io, rate).map_or(0, |(c, a)| c.max(a)) as usize }
}

/// Whether `t` can send its MIDI: an external port is chosen and the playback layer has not
/// reported it missing (`no_port`).
fn has_port(t: &Track, no_port: &[TrackId]) -> bool {
    t.midi_output.is_external() && !no_port.contains(&t.id)
}

/// The device input channels of `t`'s return on an `in_channels`-wide input (0: not known).
fn return_channels(ret: &str, io: &IoMap, in_channels: u16) -> Option<Vec<u16>> {
    // An unavailable return (a clash, a channel past the open input) has no return as a whole: no
    // partial channels and no compensation (amendment for #431, rule 10).
    io.available_input(ret)
        .filter(|p| !p.channels.is_empty() && p.channels.iter().all(|&c| in_channels == 0 || c < in_channels))
        .map(|p| p.channels.clone())
}

/// The External Instrument of `t` for a plan with an `in_channels`-wide device input at `rate`;
/// `no_port` names the tracks whose MIDI port is missing.
pub(crate) fn spec_of(t: &Track, io: &IoMap, in_channels: u16, rate: u32, no_port: &[TrackId]) -> Option<ExtSpec> {
    let e = t.external_instrument()?;
    let src = if has_port(t, no_port) { return_channels(&e.ret, io, in_channels).unwrap_or_default() } else { Vec::new() };
    let (latency, aligned_latency) = if src.is_empty() { (0, 0) } else { device_latency(t, io, rate).unwrap_or((0, 0)) };
    Some(ExtSpec { src, latency, aligned_latency })
}

/// Every External Instrument of `s` as the machine `io` sees it. `in_channels` is what the device
/// opened (0: no device), `duplex` whether a capture stream is open, `rate` the session's sample
/// rate, `no_port` the tracks whose MIDI port the output thread reports missing.
#[must_use]
pub fn external_report(s: &Session, io: &IoMap, in_channels: u16, duplex: bool, rate: u32, no_port: &[TrackId]) -> Vec<ExternalReport> {
    let mut out = Vec::new();
    for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Instrument) {
        let Some(e) = t.external_instrument() else { continue };
        let lookup = io.external_latency_of(t, rate);
        let latency = lookup.as_ref().map(|l| l.frames.min(MAX_LATENCY as u32));
        let aligned_latency = lookup.as_ref().map(|l| l.aligned.min(MAX_LATENCY as u32));
        let state = if !has_port(t, no_port) {
            ExternalState::NoPort
        } else if e.ret.is_empty() {
            ExternalState::NoReturn
        } else if return_channels(&e.ret, io, in_channels).is_none() {
            ExternalState::MissingReturn
        } else if !duplex {
            ExternalState::NoInput
        } else if latency.is_none() {
            ExternalState::Unmeasured
        } else {
            ExternalState::Ready
        };
        out.push(ExternalReport { track: t.id, ret: e.ret.clone(), state, latency, aligned_latency, source: lookup.map(|l| l.source) });
    }
    out
}

/// An External Instrument's state in a running strip.
pub(crate) struct ExtSlot {
    pub(crate) spec: ExtSpec,
    /// The figure the strip's latency sum last counted for the device (ADR 0072 definition 4
    /// (c)). A slot rebuilt by a structural plan starts with none.
    pub(crate) counted: crate::heard::Term,
}

impl ExtSlot {
    pub(crate) fn new(spec: ExtSpec) -> Self {
        ExtSlot { spec, counted: crate::heard::Term::default() }
    }

    /// Test seam (feature `testing`; ADR 0029, amendment for #742, section 14): the slot holds only
    /// its spec, the configuration of an identical adopted plan (the return's device channels and
    /// C). It keeps nothing between blocks: `run` writes the strip's `buf`, whose own treatment is
    /// the strip's.
    #[cfg(feature = "testing")]
    pub(crate) fn record_config(&self, w: &mut transit_state_record::Writer<'_>) {
        // `counted` is the heard position's observation (ADR 0072): it changes no audio.
        let ExtSlot { spec, counted: _ } = self;
        let ExtSpec { src, latency, aligned_latency } = spec;
        w.usize(src.len());
        src.iter().for_each(|&c| w.u16(c));
        w.u32(*latency);
        w.u32(*aligned_latency);
    }

    /// The frames this device adds when it plays (`duplex`: live input is open): C (the term
    /// figure when the block's input is `aligned`), else 0.
    pub(crate) fn latency(&self, duplex: bool, aligned: bool) -> usize {
        match (duplex && !self.spec.src.is_empty(), aligned) {
            (false, _) => 0,
            (true, true) => self.spec.aligned_latency as usize,
            (true, false) => self.spec.latency as usize,
        }
    }

    /// Fill the strip's `buf` with this block's return from the live `input` (planar, device
    /// channels), times `gain`. A mono return feeds every channel of the strip. False, with `buf`
    /// left as it is (silence), when there is no live input or the return is unresolved.
    pub(crate) fn run(&self, buf: &mut [Vec<f32>], input: &[Vec<f32>], frames: usize, gain: f32, offset: usize) -> bool {
        if input.is_empty() || self.spec.src.is_empty() || buf.is_empty() {
            return false;
        }
        let last = self.spec.src.len().saturating_sub(1);
        for (k, dst) in buf.iter_mut().enumerate() {
            let dev = usize::from(self.spec.src.get(k.min(last)).copied().unwrap_or(0));
            let dst = dst.get_mut(..frames).unwrap_or(&mut []);
            match input.get(dev).map(|c| c.get(offset..).unwrap_or(&[])) {
                Some(src) => {
                    for (d, x) in dst.iter_mut().zip(src.iter()) {
                        *d = *x * gain;
                    }
                    dst.iter_mut().skip(src.len()).for_each(|d| *d = 0.0);
                }
                None => dst.iter_mut().for_each(|d| *d = 0.0),
            }
        }
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use transit_model::{ChannelFormat, Insert, MidiOutChannel, MidiOutPort, MidiOutput};

    fn track(ret: &str, manual_ms: Option<f32>) -> (Session, TrackId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::external(ret);
        ins.external.as_mut().unwrap().manual_ms = manual_ms;
        tr.instrument = Some(ins);
        tr.midi_output = MidiOutput::External { port: MidiOutPort::default(), channel: MidiOutChannel::AsRecorded, offset_ms: 0.0 };
        (s, t)
    }

    #[test]
    fn the_device_reports_its_manual_latency_in_plan_frames_only_when_it_plays() {
        let io = IoMap::for_device("test", "duplex", 2, 2);
        let (s, t) = track("In 1", Some(20.0));
        let tr = s.track(t).unwrap();
        assert_eq!(device_latency(tr, &io, 48_000), Some((960, 960)));
        assert_eq!(device_latency(tr, &io, 44_100), Some((882, 882)));
        let spec = spec_of(tr, &io, 2, 48_000, &[]).unwrap();
        assert_eq!(spec, ExtSpec { src: vec![0], latency: 960, aligned_latency: 960 });
        let slot = ExtSlot::new(spec);
        assert_eq!(slot.latency(true, false), 960);
        assert_eq!(slot.latency(true, true), 960, "a manual value gets no term");
        assert_eq!(slot.latency(false, true), 0, "no live input: silent, and delay compensation does not move");
        // A missing return or a missing port reports 0.
        let (s, t) = track("In 7", Some(20.0));
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap(), ExtSpec { src: Vec::new(), latency: 0, aligned_latency: 0 });
        let (s, t) = track("In 1", Some(20.0));
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[t]).unwrap().latency, 0);
        let (mut s, t) = track("In 1", Some(20.0));
        s.track_mut(t).unwrap().midi_output = MidiOutput::Internal;
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap().latency, 0);
    }

    /// Decision 4 in the plan: a measurement of the track's port and return is C when no manual
    /// value is set, the manual value wins when it is, and the report says which.
    #[test]
    fn a_measured_latency_is_c_unless_a_manual_value_is_set() {
        let mut io = IoMap::for_device("test", "duplex", 2, 2);
        io.buffer = Some(64);
        let (mut s, t) = track("In 1", None);
        let measured = transit_model::ExternalLatency {
            port_id: String::new(),
            port_name: String::new(),
            ret: "In 1".into(),
            rate: 48_000,
            buffer: 64,
            frames: 955,
            spread_frames: 20,
            notes: 8,
            measured_at: 1,
            input_device: String::new(),
            input_ports: Vec::new(),
            device_rate: 0,
            normalized_frames: None,
            unsteady: false,
        };
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap().latency, 0, "not measured");
        io.set_external_latency(measured);
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap().latency, 955);
        let r = &external_report(&s, &io, 2, true, 48_000, &[])[0];
        assert_eq!((r.state, r.latency), (ExternalState::Ready, Some(955)));
        assert!(matches!(r.source, Some(ExternalSource::Measured(_))));
        io.buffer = Some(128);
        let r = &external_report(&s, &io, 2, true, 48_000, &[])[0];
        assert!(matches!(r.source, Some(ExternalSource::Stale(_))), "the buffer changed since");
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 44_100, &[]).unwrap().latency, 877, "rescaled by time at 44.1 kHz");
        s.track_mut(t).unwrap().instrument.as_mut().unwrap().external.as_mut().unwrap().manual_ms = Some(20.0);
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap().latency, 960, "manual wins");
        assert_eq!(external_report(&s, &io, 2, true, 48_000, &[])[0].source, Some(ExternalSource::Manual));
    }

    #[test]
    fn the_report_names_each_missing_state() {
        let io = IoMap::for_device("test", "duplex", 2, 2);
        let state = |ret: &str, ms: Option<f32>, duplex: bool, no_port: bool| {
            let (s, t) = track(ret, ms);
            let missing = if no_port { vec![t] } else { Vec::new() };
            external_report(&s, &io, 2, duplex, 48_000, &missing)[0].state
        };
        assert_eq!(state("In 1", Some(20.0), true, false), ExternalState::Ready);
        assert_eq!(state("In 1", None, true, false), ExternalState::Unmeasured);
        assert_eq!(state("", Some(20.0), true, false), ExternalState::NoReturn);
        assert_eq!(state("In 9", Some(20.0), true, false), ExternalState::MissingReturn);
        assert_eq!(state("In 1", Some(20.0), false, false), ExternalState::NoInput);
        assert_eq!(state("In 1", Some(20.0), true, true), ExternalState::NoPort);
    }

    /// Review of 652509f3, must-fix 1: a return path that is partly past the open input is
    /// unavailable as a whole: no partial channels and no compensation, whether the plan was built
    /// before the capture attached (`in_channels` 0) or after.
    #[test]
    fn a_partly_available_return_is_no_return_and_no_compensation() {
        use transit_model::{ChannelFormat, InputMap, IoDirection, IoPath};
        let record = InputMap {
            system: "test".into(),
            device: "duplex".into(),
            inputs: 2,
            defaults_for: 2,
            paths: vec![IoPath {
                live: false,
                name: "Synth".into(),
                direction: IoDirection::Input,
                channels: vec![0, 5],
                format: ChannelFormat::Stereo,
            }],
            ports: Vec::new(),
        };
        let io = IoMap::for_device("test", "duplex", 0, 2).compose(Some(&record));
        let (s, t) = track("Synth", Some(20.0));
        for in_channels in [0, 2] {
            let spec = spec_of(s.track(t).unwrap(), &io, in_channels, 48_000, &[]).unwrap();
            assert!(spec.src.is_empty(), "no partial return (in_channels {in_channels})");
            assert_eq!(spec.latency, 0, "no compensation without a return (in_channels {in_channels})");
            assert_eq!(external_report(&s, &io, in_channels, true, 48_000, &[])[0].state, ExternalState::MissingReturn);
        }
    }

    #[test]
    fn the_return_fills_the_strip_with_gain_and_a_mono_return_feeds_both_sides() {
        let slot = ExtSlot::new(ExtSpec { src: vec![1], latency: 0, aligned_latency: 0 });
        let input = vec![vec![0.0; 4], vec![0.5, -0.5, 0.25, 1.0]];
        let mut buf = vec![vec![9.0; 4]; 2];
        assert!(slot.run(&mut buf, &input, 4, 0.5, 0));
        assert_eq!(buf, vec![vec![0.25, -0.25, 0.125, 0.5]; 2]);
        let mut buf = vec![vec![0.0; 4]; 2];
        assert!(!slot.run(&mut buf, &[], 4, 1.0, 0), "no live input");
        assert!(!ExtSlot::new(ExtSpec { src: Vec::new(), latency: 9, aligned_latency: 9 }).run(&mut buf, &input, 4, 1.0, 0));
        assert_eq!(buf, vec![vec![0.0; 4]; 2]);
    }

    /// #709 (rule 5): a measurement with term provenance (C 955 at 48 kHz on a 44.1 kHz device, the
    /// term 34, normalized 921) gives the plan the normalized C plus the running term while the term
    /// is in force (0 on a 48 kHz device, 32 on 96 kHz), the measured C otherwise; rescaled to
    /// another session rate both ways by time, the term then the one of the new pair.
    #[test]
    fn a_term_measurement_gives_the_normalized_c_plus_the_running_term_while_aligned() {
        let mut io = IoMap::for_device("test", "duplex", 2, 2);
        io.buffer = Some(64);
        let (s, t) = track("In 1", None);
        io.set_external_latency(transit_model::ExternalLatency {
            port_id: String::new(),
            port_name: String::new(),
            ret: "In 1".into(),
            rate: 48_000,
            buffer: 64,
            frames: 955,
            spread_frames: 20,
            notes: 8,
            measured_at: 1,
            input_device: String::new(),
            input_ports: Vec::new(),
            device_rate: 44_100,
            normalized_frames: Some(921),
            unsteady: false,
        });
        io.device_rate = Some(48_000);
        let slot = ExtSlot::new(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap());
        assert_eq!((slot.latency(true, false), slot.latency(true, true)), (955, 921));
        io.device_rate = Some(96_000);
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap().aligned_latency, 953, "48 on 96: T = 32");
        io.device_rate = None;
        assert_eq!(spec_of(s.track(t).unwrap(), &io, 2, 48_000, &[]).unwrap().aligned_latency, 955, "no running rate: as measured");
        // At a 44.1 kHz session on a 48 kHz device: 955 and 921 rescaled (877, 846), plus T = 32.
        io.device_rate = Some(48_000);
        let r = &external_report(&s, &io, 2, true, 44_100, &[])[0];
        assert_eq!((r.latency, r.aligned_latency), (Some(877), Some(878)));
    }
}
