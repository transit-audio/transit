//! Test support for the pinned witnesses of the received unit (`baseline_*_tests.rs`): a script of
//! Clocks and instructions at times in milliseconds, played into a [`Received`] and into the ingress
//! worker's follower in lockstep, and one line of facts per input.
//!
//! The facts are the unit's own read, and each is compared with what the follower publishes to the
//! display and to the audio callback, so a pinned line is what playback was given.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use super::publish::{Readout, ReadoutWriter};
use super::received::{COLD_EXPIRY_PERIOD_NS, EXPIRY_TICKS, Input, Observed, Outcome, Received, StallEnd};
use crate::player::audio::follow::{FollowSlot, MasterTransport};
use crate::player::ingress::follow_source::{FollowConfig, FollowSource};
use std::sync::Arc;
use transit_midi_io::{ClockPulse, TransportEnvelope};

/// Script time zero, in host nanoseconds.
const ZERO: u64 = 1_000_000_000;

/// One line of a script. Times are milliseconds from the script's start, to the nanosecond.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum In {
    Clock(f64),
    Start,
    Stop,
    Continue,
    /// The unit is asked for its freshness with no Clock. Production never asks (a silence is judged
    /// in the callback, or at the Clock that ends it), so the follower beside the unit is not told.
    Poll(f64),
}

pub(super) fn ns(ms: f64) -> u64 {
    ZERO + (ms * 1e6).round() as u64
}

/// What the unit says after one input: the tempo facts and the transport facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Facts {
    pub(super) tempo: String,
    pub(super) transport: String,
}

pub(super) struct Unit {
    pub(super) unit: Received,
    provisional: Option<f64>,
    source: FollowSource,
    readout: Readout,
    display: ReadoutWriter,
    slot: Arc<FollowSlot>,
    seq: u64,
    ordinal: u64,
    polled: bool,
}

impl Unit {
    /// A newly opened source, with the provisional period (milliseconds per tick) of the session's
    /// saved tempo.
    pub(super) fn open(provisional_ms: Option<f64>) -> Self {
        let provisional = provisional_ms.map(|ms| (ms * 1e6).round() as u64);
        let (readout, slot) = (Readout::default(), Arc::new(FollowSlot::default()));
        let display = readout.writer().expect("a new readout has no writer yet");
        let config = FollowConfig { input: 1, generation: 1, provisional_ns_per_tick: provisional };
        let mut source = FollowSource::new(config);
        source.lend(FollowSlot::writer(&slot));
        Self {
            unit: Received::open(provisional),
            provisional: provisional.map(|p| p as f64),
            source,
            readout,
            display,
            slot,
            seq: 0,
            ordinal: 0,
            polled: false,
        }
    }

    pub(super) fn send(&mut self, input: In) -> Facts {
        self.seq += 1;
        let seq = self.seq;
        let byte = |b: u8| {
            let mut bytes = [0; 13];
            bytes[0] = b;
            TransportEnvelope { bytes, len: 1, seq, host_arrival_ns: 0 }
        };
        let outcome = match input {
            In::Clock(ms) => {
                let at = ns(ms);
                self.ordinal += 1;
                self.source.clock(ClockPulse { seq, ordinal: self.ordinal, host_ns: at });
                self.unit.apply(Input::Clock { stamp_ns: at, receipt_ns: at })
            }
            In::Start => {
                self.source.transport(&byte(0xfa));
                self.unit.apply(Input::Start)
            }
            In::Stop => {
                self.source.transport(&byte(0xfc));
                self.unit.apply(Input::Stop)
            }
            In::Continue => {
                self.source.transport(&byte(0xfb));
                self.unit.apply(Input::Continue)
            }
            In::Poll(ms) => {
                self.polled = true;
                self.unit.apply(Input::Poll { now_receipt_ns: ns(ms) })
            }
        };
        self.source.begin(seq + 1);
        self.source.apply(&mut self.display);
        self.published(input);
        Facts { tempo: self.tempo(), transport: self.transport(&outcome) }
    }

    /// The display's readout and the callback's slot carry the unit's facts.
    fn published(&self, input: In) {
        let (view, unit) = (self.unit.view(), &self.unit);
        let state = self.readout.read().state().unwrap();
        let snapshot = self.slot.read().unwrap().unwrap();
        let transport = match view.observed {
            Observed::Running => MasterTransport::Running,
            Observed::StartPending | Observed::ContinuePending => MasterTransport::Pending,
            Observed::Stopped => MasterTransport::Stopped,
        };
        assert_eq!((state.clock.period_ns, snapshot.clock.period_ns), (view.period_ns, view.period_ns), "{input:?}: the period");
        assert_eq!(state.clock.estimated, unit.estimate().is_some(), "{input:?}: measured or held");
        let ticks = view.reference.map(|r| r.clocks);
        assert_eq!((state.clock.ticks, snapshot.clock.ticks), (ticks, ticks), "{input:?}: the count");
        assert_eq!((state.transport, snapshot.transport), (view.observed, transport), "{input:?}: the transport");
        assert_eq!(self.source.steps(), unit.steps(), "{input:?}: the steps");
        if !self.polled {
            assert_eq!((state.master_position.anchor, snapshot.master.anchor), (view.anchor, view.anchor), "{input:?}: the anchor");
        }
    }

    /// The period in use, where it comes from, how long a silence is tolerated from the newest Clock
    /// (the unit's own judgment) and the tempo steps adopted so far.
    fn tempo(&self) -> String {
        let ms = |ns: f64| format!("{:.3}", ns / 1e6);
        let expiry = self.unit.expiry_period();
        let period = match (self.unit.estimate(), self.unit.period()) {
            (Some(p), _) => format!("{} measured", ms(p)),
            (None, Some(p)) if p == expiry => format!("{} held", ms(p)),
            (None, Some(p)) => {
                assert_eq!((Some(p), expiry), (self.provisional, COLD_EXPIRY_PERIOD_NS));
                format!("{} provisional", ms(p))
            }
            (None, None) => "none".to_string(),
        };
        format!("{period}, limit {}, steps {}", ms(EXPIRY_TICKS as f64 * expiry), self.unit.steps())
    }

    /// The observed transport, the running count, whether the count can be joined, and what this
    /// input ended or began.
    fn transport(&self, outcome: &Outcome) -> String {
        let view = self.unit.view();
        let mut out = match view.observed {
            Observed::Stopped => "stopped".to_string(),
            Observed::StartPending => "start pending".to_string(),
            Observed::ContinuePending => "continue pending".to_string(),
            Observed::Running => {
                let r = view.reference.unwrap();
                format!("running, tick {}{}", r.newest(), if r.origin.marked { ", marked" } else { "" })
            }
        };
        if view.observed == Observed::Running && view.anchor.is_none() {
            out.push_str(", no anchor");
        }
        for (said, what) in [
            (view.stalled, "stalled"),
            (outcome.expired, "expired"),
            (outcome.stall_end == Some(StallEnd::Broken), "broken"),
            (outcome.stall_end == Some(StallEnd::Restored), "restored"),
            (outcome.stall_end == Some(StallEnd::Instruction), "ended by instruction"),
            (outcome.safe_stop.is_some(), "safe stop"),
        ] {
            if said {
                out.push_str(", ");
                out.push_str(what);
            }
        }
        out
    }
}

/// One row of a witness: the input, the tempo facts and the transport facts after it.
pub(super) type Row = (In, &'static str, &'static str);

/// The rows' inputs, played into a new source, say what the rows say.
pub(super) fn pinned(what: &str, rows: &[Row]) {
    let script: Vec<In> = rows.iter().map(|r| r.0).collect();
    for (n, (facts, (input, tempo, transport))) in play(&script).iter().zip(rows).enumerate() {
        assert_eq!((facts.tempo.as_str(), facts.transport.as_str()), (*tempo, *transport), "{what}: line {n}, {input:?}");
    }
}

/// Plays `script` into a source opened at 100 BPM of saved tempo (25 ms per tick: no script's own
/// tempo, so a provisional period is never mistaken for a held one).
pub(super) fn play(script: &[In]) -> Vec<Facts> {
    let mut unit = Unit::open(Some(25.0));
    script.iter().map(|&input| unit.send(input)).collect()
}

/// Clocks at these times.
pub(super) fn clocks(at: &[f64]) -> Vec<In> {
    at.iter().map(|&ms| In::Clock(ms)).collect()
}
