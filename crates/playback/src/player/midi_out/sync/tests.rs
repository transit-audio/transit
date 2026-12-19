//! The transport sender (ADR 0043 section 5, installment 1c part 2): wire order, Song Position
//! representability, the pre-count zone, short laps, Pattern mode, Clock-disabled sending, the
//! preparation lead, output delay and compensation, with every record, time and outcome injected.
//! Faults, accounting and the guard are in `tests/faults.rs`; the recovery contract (evidence after
//! a loss, basis changes during a recovery, deactivation, dispatch lateness) in `tests/recovery.rs`.
//!
//! The fixture runs at 48 kHz session and device rates, 120 BPM in 4/4 (a sixteenth is 6000 samples
//! or 125 ms; one tick period is 20 833 333.3 ns, so the preparation lead is 20 833 334 ns), with a
//! perfect presentation map: output frame `f` is presented at `H0 + f / 48000` seconds.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use crate::timeline_map::Position;
use transit_time::Range;

pub(super) const H0: u64 = 1_000_000_000;
pub(super) const LEAD: u64 = 20_833_334;
pub(super) const SIXTEENTH: i64 = 6_000;

/// The host time presenting output frame `frame` (a multiple of 3, so it is exact).
pub(super) fn host(frame: u64) -> u64 {
    assert_eq!(frame % 3, 0);
    H0 + frame / 3 * 62_500
}

pub(super) fn record(publication: u64, kind: AppliedKind, position: i64, playing: bool, frame: u64) -> AppliedEvent {
    AppliedEvent {
        runtime: 1,
        publication,
        action: None,
        kind,
        epoch: publication,
        position: Position { sample: position, fraction: 0, denominator: 1 },
        playing,
        output_frame: frame,
        host_ns: Some(host(frame)),
        frame_fs: 0,
        span_frames: 0,
        sample_rate: 48_000,
        device_rate: 48_000,
        speed: 1000,
        looped: None,
        plan: PlanGeneration::EMPTY,
        compensation: 0,
        settled: true,
    }
}

pub(super) fn looped(mut e: AppliedEvent, range: Range) -> AppliedEvent {
    e.looped = Some(range);
    e
}

/// One active port, the sender bound to runtime 1.
pub(super) struct Rig {
    pub sender: Sender,
    pub map: Arc<TempoMap>,
    pub watch: LossWatch,
}

impl Rig {
    pub fn new(config: PortConfig) -> Self {
        Self::with_queue(config, 16)
    }

    pub fn with_queue(config: PortConfig, queue: usize) -> Self {
        let mut sender = Sender::new(2, queue);
        let port = sender.add_port().unwrap();
        sender.set_open(port, true);
        sender.configure(port, config);
        let request = sender.guard_request();
        assert_eq!(request.sending, [0]);
        sender.guard_settled(request.revision, &MidiGuardUpdate::Acknowledged { revision: 1, cutoffs: Vec::new() });
        let watch = LossWatch::detached(1);
        sender.bind(1, watch.clone());
        Self { sender, map: Arc::new(TempoMap::default()), watch }
    }

    pub fn feed(&mut self, event: AppliedEvent, now: u64) {
        self.sender.observe(&event, &self.map, PlanGeneration::EMPTY, now);
    }

    /// Dispatch at every scheduled deadline up to `until` (clock ticks included, any number), all
    /// sends succeeding.
    pub fn run_all(&mut self, from: u64, until: u64) -> Vec<Wire> {
        let mut out = Vec::new();
        let mut now = from;
        let mut passes = 0u32;
        while let Some(due) = self.sender.next_deadline().filter(|&d| d <= until) {
            now = now.max(due);
            self.sender.dispatch(now, &mut |w| {
                out.push(*w);
                Outcome::Sent
            });
            passes += 1;
            assert!(passes < 2_000_000, "dispatch did not settle: {:?}", out.last());
        }
        out
    }

    /// Dispatch at every scheduled deadline up to `until`, all sends succeeding.
    pub fn run(&mut self, from: u64, until: u64) -> Vec<Wire> {
        let mut out = Vec::new();
        let mut now = from;
        for _ in 0..64 {
            match self.sender.next_deadline() {
                Some(due) if due <= until => {
                    now = now.max(due);
                    self.sender.dispatch(now, &mut |w| {
                        out.push(*w);
                        Outcome::Sent
                    });
                }
                _ => return out,
            }
        }
        panic!("dispatch did not settle: {out:?}");
    }
}

pub(super) fn song() -> PortConfig {
    PortConfig { transport: true, ..PortConfig::default() }
}

pub(super) fn sent(wires: &[Wire]) -> Vec<(Message, u64)> {
    wires.iter().map(|w| (w.message, w.deadline_ns)).collect()
}

#[test]
fn messages_have_their_midi_bytes() {
    assert_eq!(Message::Start.bytes(), ([0xfa, 0, 0], 1));
    assert_eq!(Message::Continue.bytes(), ([0xfb, 0, 0], 1));
    assert_eq!(Message::Stop.bytes(), ([0xfc, 0, 0], 1));
    assert_eq!(Message::SongPosition(0).bytes(), ([0xf2, 0, 0], 3));
    assert_eq!(Message::SongPosition(200).bytes(), ([0xf2, 72, 1], 3), "LSB first, seven bits each");
    assert_eq!(Message::SongPosition(16_383).bytes(), ([0xf2, 0x7f, 0x7f], 3));
}

/// An initial play at song zero sends Start, and at an aligned nonzero position SPP then Continue,
/// both a preparation lead before the position's deadline.
#[test]
fn an_initial_play_sends_start_at_zero_and_spp_then_continue_elsewhere_a_lead_ahead() {
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    assert_eq!(rig.sender.status(0, H0), Status::Starting);
    let wires = rig.run(H0, 3 * H0);
    assert_eq!(sent(&wires), [(Message::Start, host(48_000) - LEAD)]);
    assert!(wires.iter().all(|w| !w.late));
    assert_eq!(rig.sender.status(0, 3 * H0), Status::Running);
    assert_eq!(rig.sender.last_sent(0), Some(Message::Start));

    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 5 * SIXTEENTH, true, 48_000), H0);
    let wires = rig.run(H0, 3 * H0);
    let at = host(48_000) - LEAD;
    assert_eq!(sent(&wires), [(Message::SongPosition(5), at), (Message::Continue, at)], "SPP precedes Continue at an equal deadline");
    assert_eq!(rig.sender.counts(0).sent, 2);
}

/// A playing locate sends Stop at the jump boundary, then SPP and Continue at the earliest
/// sixteenth whose lead fits after the Stop (the located sixteenth itself does not: a preparation
/// gap), with no other message in between; a stopping record sends Stop at its boundary.
#[test]
fn a_playing_locate_sends_stop_at_the_boundary_then_spp_and_continue_at_a_prepared_sixteenth() {
    let mut rig = Rig::new(song());
    rig.feed(record(0, AppliedKind::Start, 0, true, 48_000), H0);
    rig.run(H0, 2 * H0);
    rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), host(96_000) - 100_000_000);
    let wires = rig.run(host(96_000) - 100_000_000, 4 * H0);
    let at = host(96_000) + 125_000_000 - LEAD;
    assert_eq!(sent(&wires), [(Message::Stop, host(96_000)), (Message::SongPosition(11), at), (Message::Continue, at)]);
    assert_eq!(rig.sender.counts(0).gaps, 1, "sixteenth 10 had no room for the lead after the Stop");
    rig.feed(record(2, AppliedKind::Stop, 11 * SIXTEENTH + 600, false, 144_000), host(144_000) - 1);
    assert_eq!(sent(&rig.run(host(144_000) - 1, 5 * H0)), [(Message::Stop, host(144_000))]);
    assert_eq!(rig.sender.status(0, 5 * H0), Status::Stopped);
    // A stopping record with the receiver already stopped sends nothing.
    rig.feed(record(3, AppliedKind::End, 0, false, 147_000), 5 * H0);
    assert!(rig.run(5 * H0, 6 * H0).is_empty());
}

/// An unaligned position waits for the next representable sixteenth: no floored SPP.
#[test]
fn an_unaligned_start_waits_for_the_next_sixteenth_and_never_floors_spp() {
    let mut rig = Rig::new(song());
    let now = host(48_000) - 50_000_000;
    rig.feed(record(0, AppliedKind::Start, SIXTEENTH + 1, true, 48_000), now);
    assert_eq!(rig.sender.label(0, now), Some(WAITING_FOR_SIXTEENTH));
    // Sixteenth 2 (sample 12000) is 5999 frames after the anchor, presented at the frame boundary.
    let at = host(48_000) + 124_979_167 - LEAD;
    let wires = rig.run(now, 3 * H0);
    assert_eq!(sent(&wires), [(Message::SongPosition(2), at), (Message::Continue, at)]);
    assert_eq!(rig.sender.counts(0).gaps, 0, "the first sixteenth after the position was used");
    assert_eq!(rig.sender.label(0, 3 * H0), None);
}

/// Song Position bounds: 16383 is sent, a position past it keeps the receiver stopped.
#[test]
fn song_position_16383_is_sent_and_a_position_past_it_is_outside_the_range() {
    let start = |position: i64| {
        let mut rig = Rig::new(song());
        rig.feed(record(0, AppliedKind::Start, position, true, 48_000), H0);
        let label = rig.sender.label(0, H0);
        (rig.run(H0, 3 * H0).iter().map(|w| w.message).collect::<Vec<_>>(), label)
    };
    assert_eq!(start(16_383 * SIXTEENTH), (vec![Message::SongPosition(16_383), Message::Continue], None));
    assert_eq!(start(16_382 * SIXTEENTH + 1), (vec![Message::SongPosition(16_383), Message::Continue], Some(WAITING_FOR_SIXTEENTH)));
    assert_eq!(start(16_384 * SIXTEENTH), (vec![], Some(OUTSIDE_SPP_RANGE)));
    assert_eq!(start(16_383 * SIXTEENTH + 1), (vec![], Some(OUTSIDE_SPP_RANGE)), "no SPP is clamped to 16383");
}

/// A cycle straddling bar 1: every wrap into the zone stops the receiver at the boundary; every
/// forward re-entry recovers at the earliest sixteenth whose lead fits after bar 1 (never earlier
/// than bar 1), and no negative or clamped SPP is ever sent.
#[test]
fn every_wrap_into_the_zone_stops_the_receiver_and_every_reentry_recovers_after_bar_one() {
    let range = Range::new(-2 * SIXTEENTH, 4 * SIXTEENTH);
    let mut rig = Rig::new(song());
    rig.feed(looped(record(0, AppliedKind::Start, 0, true, 48_000), range), H0);
    assert_eq!(sent(&rig.run(H0, host(48_000))), [(Message::Start, host(48_000) - LEAD)]);
    let mut all = Vec::new();
    for (lap, frame) in [72_000u64, 108_000, 144_000].into_iter().enumerate() {
        // The wrap's anchor: the cycle start, presented at `frame`.
        let now = host(frame) - 1_000_000;
        rig.feed(looped(record(lap as u64 + 1, AppliedKind::Wrap, range.start, true, frame), range), now);
        let bar_one = host(frame) + 250_000_000;
        assert_eq!(rig.sender.label(0, bar_one - 1), Some(OUTSIDE_SPP_RANGE), "lap {lap}: before bar 1");
        assert_eq!(rig.sender.label(0, bar_one), Some(WAITING_FOR_SIXTEENTH), "lap {lap}: preparing after re-entry");
        let wires = rig.run(now, host(frame) + 700_000_000);
        let at = bar_one + 125_000_000 - LEAD;
        assert_eq!(sent(&wires), [(Message::Stop, host(frame)), (Message::SongPosition(1), at), (Message::Continue, at)], "lap {lap}");
        assert!(at >= bar_one, "nothing starts the receiver before bar 1");
        all.extend(wires);
    }
    assert!(all.iter().all(|w| !matches!(w.message, Message::SongPosition(0))), "no clamped SPP 0 for a negative position");
    assert_eq!(rig.sender.counts(0).gaps, 3, "each recovery reports its preparation gap");
}

/// A cycle wholly before bar 1 keeps the receiver stopped throughout.
#[test]
fn a_cycle_wholly_before_bar_one_keeps_the_receiver_stopped() {
    let range = Range::new(-4 * SIXTEENTH, -SIXTEENTH);
    let mut rig = Rig::new(song());
    rig.feed(looped(record(0, AppliedKind::Start, range.start, true, 48_000), range), H0);
    assert_eq!(rig.sender.label(0, H0), Some(OUTSIDE_SPP_RANGE));
    rig.feed(looped(record(1, AppliedKind::Wrap, range.start, true, 66_000), range), H0);
    assert!(rig.run(H0, 10 * H0).is_empty());
    assert_eq!(rig.sender.status(0, 10 * H0), Status::OutsideSppRange);
}

/// A lap too short to fit a prepared sixteenth leaves the receiver stopped for that lap, in the
/// zone and outside it.
#[test]
fn a_lap_too_short_for_a_prepared_sixteenth_leaves_the_receiver_stopped() {
    let zone = Range::new(-SIXTEENTH, SIXTEENTH / 2);
    let mut rig = Rig::new(song());
    rig.feed(looped(record(0, AppliedKind::Start, zone.start, true, 48_000), zone), H0);
    assert!(rig.run(H0, 10 * H0).is_empty(), "re-entry at bar 1, but the lap ends before sixteenth 1");
    assert_eq!(rig.sender.label(0, 10 * H0), Some(OUTSIDE_SPP_RANGE));

    let short = Range::new(SIXTEENTH + 1, 2 * SIXTEENTH - 1);
    let mut rig = Rig::new(song());
    rig.feed(looped(record(0, AppliedKind::Start, short.start, true, 48_000), short), H0);
    assert!(rig.run(H0, 10 * H0).is_empty(), "no sixteenth inside the lap");
    assert_eq!(rig.sender.label(0, 10 * H0), Some(WAITING_FOR_SIXTEENTH));
}

/// Pattern mode (ADR 0043 amendment 2026-12-09 (2), item 4): Start a lead before the first bar line
/// playback reaches (the device waits, **Waiting for the next bar line**), nothing at a playing
/// locate, never SPP or Continue; before bar 1, at its first bar line (here bar 1 itself).
#[test]
fn pattern_mode_starts_on_a_bar_line_and_sends_nothing_at_a_locate() {
    let pattern = PortConfig { song_position: false, ..song() };
    let mut rig = Rig::new(pattern);
    rig.feed(record(0, AppliedKind::Start, SIXTEENTH, true, 48_000), H0);
    assert_eq!(rig.sender.label(0, H0), Some(WAITING_FOR_BAR));
    // Bar 2 (sample 96 000) is 90 000 frames after the start position.
    assert_eq!(sent(&rig.run(H0, 4 * H0)), [(Message::Start, host(138_000) - LEAD)]);
    assert_eq!(rig.sender.label(0, 4 * H0), None);
    rig.feed(record(1, AppliedKind::Locate, 5 * SIXTEENTH, true, 240_000), 4 * H0);
    assert!(rig.run(4 * H0, 8 * H0).is_empty(), "nothing at a playing locate");
    assert_eq!(rig.sender.status(0, 8 * H0), Status::Running);

    let mut rig = Rig::new(pattern);
    rig.feed(record(0, AppliedKind::Start, -2 * SIXTEENTH, true, 48_000), H0);
    assert_eq!(sent(&rig.run(H0, 3 * H0)), [(Message::Start, host(60_000) - LEAD)], "Pattern starts on bar 1 from the zone");
}

/// Clock adds Timing Clock (F8) ticks and changes no transport byte (ADR 0043 section 5, slice 2):
/// with Clock on, the same transport messages go at the same deadlines as with it off; with it off,
/// no F8 at all.
#[test]
fn clock_adds_ticks_and_changes_no_transport_byte() {
    let script = |clock: bool| {
        let mut rig = Rig::new(PortConfig { clock, ..song() });
        let mut out = Vec::new();
        rig.feed(record(0, AppliedKind::Start, SIXTEENTH + 1, true, 48_000), H0);
        out.extend(rig.run_all(H0, 2 * H0 + H0 / 2));
        rig.feed(record(1, AppliedKind::Locate, 10 * SIXTEENTH, true, 96_000), 2 * H0 + H0 / 2);
        out.extend(rig.run_all(2 * H0 + H0 / 2, 4 * H0));
        rig.feed(record(2, AppliedKind::Stop, 12 * SIXTEENTH, false, 144_000), 4 * H0);
        out.extend(rig.run_all(4 * H0, 6 * H0));
        out
    };
    let (on, off) = (script(true), script(false));
    let transport = |wires: &[Wire]| wires.iter().filter(|w| w.message != Message::Clock).copied().collect::<Vec<_>>();
    assert_eq!(transport(&on), off);
    assert_eq!(off.len(), 6, "{off:?}");
    assert!(off.iter().all(|w| w.message.bytes().0[0] != 0xf8));
    // Crossings 12 to 54 before the locate (sixteenth 2 to the jump), 66 to 108 after it (sixteenth
    // 11 to the Stop, whose record is observed at its own boundary, after the tick there was due).
    assert_eq!(on.iter().filter(|w| w.message == Message::Clock).count(), 43 + 43, "running ticks with Clock on");
    assert_eq!(Message::Clock.bytes(), ([0xf8, 0, 0], 1));
}

/// Output delay (clamped to -500..500 ms, non-finite as zero) and Main's compensation A move every
/// deadline; a deadline already passed is sent once at once, marked and counted late.
#[test]
fn output_delay_and_compensation_move_deadlines_and_a_passed_deadline_is_sent_late() {
    let first = |delay: f64, compensation: u64, now: u64| {
        let mut rig = Rig::new(PortConfig { output_delay_ms: delay, ..song() });
        let mut e = record(0, AppliedKind::Start, 0, true, 48_000);
        e.compensation = compensation;
        rig.feed(e, now);
        let wire = rig.sender.scheduled()[0];
        let wires = rig.run(now, 4 * H0);
        assert_eq!(wires.len(), 1);
        (wire.deadline_ns, wire.late, rig.sender.counts(0))
    };
    let base = host(48_000) - LEAD;
    assert_eq!(first(0.0, 0, H0).0, base);
    assert_eq!(first(10.0, 0, H0).0, base + 10_000_000);
    assert_eq!(first(-10.0, 0, H0).0, base - 10_000_000);
    assert_eq!(first(900.0, 0, H0).0, base + 500_000_000, "clamped to 500 ms");
    assert_eq!(first(-900.0, 0, 0).0, base - 500_000_000, "clamped to -500 ms");
    assert_eq!(first(f64::NAN, 0, H0).0, base, "non-finite is zero");
    assert_eq!(first(0.0, 480, H0).0, base + 10_000_000, "A = 480 samples at 48 kHz is 10 ms");
    let (deadline, late, counts) = first(0.0, 0, base + 7);
    assert_eq!((deadline, late), (base + 7, true), "sent at once, not backdated");
    assert_eq!((counts.sent, counts.late), (1, 1));
}

/// Without a valid presentation mapping nothing is scheduled; the basis record that brings one
/// schedules the start at a prepared sixteenth.
#[test]
fn without_a_presentation_nothing_is_scheduled_until_a_basis_record_brings_one() {
    let mut rig = Rig::new(song());
    let mut start = record(0, AppliedKind::Start, 0, true, 48_000);
    start.host_ns = None;
    rig.feed(start, H0);
    assert_eq!(rig.sender.status(0, H0), Status::NoPresentation);
    assert!(rig.sender.scheduled().is_empty());
    let now = host(96_000) - 1;
    rig.feed(record(1, AppliedKind::Basis, 2 * SIXTEENTH, true, 96_000), now);
    let at = host(96_000) + 125_000_000 - LEAD;
    assert_eq!(sent(&rig.run(now, 4 * H0)), [(Message::SongPosition(3), at), (Message::Continue, at)]);
}

/// Observing records, scheduling, dispatching, faulting on a loss and sending the sticky Stop
/// allocate nothing: the queue and the ports are preallocated.
#[test]
fn observing_and_dispatching_allocate_nothing() {
    let range = Range::new(-2 * SIXTEENTH, 4 * SIXTEENTH);
    let records = [
        looped(record(0, AppliedKind::Start, 0, true, 48_000), range),
        looped(record(1, AppliedKind::Wrap, range.start, true, 72_000), range),
        looped(record(2, AppliedKind::Locate, SIXTEENTH + 1, true, 75_000), range),
        looped(record(3, AppliedKind::Basis, SIXTEENTH + 301, true, 75_300), range),
    ];
    let mut rig = Rig::new(song());
    let Rig { sender, map, watch } = &mut rig;
    let mut sends = [None; 8];
    let mut n = 0;
    let mut send = |w: &Wire| {
        if let Some(slot) = sends.get_mut(n) {
            *slot = Some(w.message);
        }
        n += 1;
        Outcome::Sent
    };
    let ((), heap) = transit_rt::testing::measure(|| {
        for (i, e) in records.iter().enumerate() {
            sender.observe(e, map, PlanGeneration::EMPTY, host(e.output_frame) - 1);
            sender.dispatch(host(e.output_frame) + i as u64, &mut send);
        }
        sender.dispatch(3 * H0, &mut send);
        watch.lose();
        sender.dispatch(4 * H0, &mut send);
    });
    assert!(heap.is_zero(), "{heap:?}");
    // Start; the wrap's Stop; the locate cancels the wrap's recovery and the basis record replans
    // it; SPP 2 and Continue; the loss's sticky Stop.
    let expected = [Message::Start, Message::Stop, Message::SongPosition(2), Message::Continue, Message::Stop];
    assert_eq!(sends[..5], expected.map(Some), "{sends:?}");
    assert_eq!(sends[5], None);
    assert_eq!(sender.status(0, 4 * H0), Status::Fault);
}

mod audit_1212;
mod clock;
mod clock_anchor;
mod clock_bridge;
mod clock_catch;
mod clock_clamp;
mod clock_continuity;
mod clock_device;
mod clock_edit;
mod clock_handover;
mod clock_held;
mod clock_idle;
mod clock_jump;
mod clock_kept;
mod clock_late;
mod clock_limits;
mod clock_owed;
mod clock_predict;
mod clock_recovery;
mod clock_refit;
mod clock_restart;
mod clock_review;
mod clock_seam;
mod clock_tempo;
mod clock_transition;
mod clock_wait;
mod faults;
mod pattern;
mod pattern_bars;
mod pattern_late;
mod pattern_replan;
mod recovery;
mod slots;
mod song_late;
mod stopped;
