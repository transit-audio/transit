#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Received-pulse following, gap 1 (D (d)1, B1, B2, build condition 1): what a consumer reads from
//! the unit for a pending Start versus a Song Position, and for the retained source position, in
//! one consistent `view()`: the running reference with its anchor (what a later join uses), the
//! pending origin with the instruction it waits for, and the retained position, each with its own
//! mark. The consumer's half (the published snapshot, the applied lifecycle's receipt, the parked
//! position where playback stopped and a local Locate moving it) is F5's; here the unit must give
//! it values it cannot confuse. Synthetic streams at 120 BPM; no test reads the host clock.
use super::received::{Base, Input, Observed, Omission, Pending, PendingKind, Position, Received, Transport, View};

const T: u64 = 20_833_333;

struct R {
    f: Received,
    now: u64,
}

impl R {
    fn new() -> Self {
        Self { f: Received::open(None), now: 1_000_000_000 }
    }
    fn send(&mut self, input: Input) -> View {
        self.f.apply(input);
        self.f.view()
    }
    fn clocks(&mut self, n: u64) -> View {
        for _ in 0..n {
            self.now += T;
            self.f.apply(Input::Clock { stamp_ns: self.now, receipt_ns: self.now });
        }
        self.f.view()
    }
}

fn at(tick: u64, marked: bool) -> Position {
    Position { base: Base::Source, tick, marked }
}

/// `FA, F2 64, F8`: while the Start is pending the view says so (kind Start, target 0) and the
/// Song Position wrote only the retained position (384). At the Start's first Clock the running
/// reference counts from the Start's 0, a new anchor is published, nothing is pending (the Song
/// Position was not turned into a Locate), and the retained 384 stays apart.
#[test]
fn spp_between_start_and_first_clock_keeps_the_start_origin() {
    let mut r = R::new();
    r.send(Input::Start);
    let v = r.send(Input::SongPosition(64));
    assert_eq!(v.pending, Some(Pending { kind: PendingKind::Start, origin: at(0, false) }), "the pending Start");
    assert_eq!((v.retained, v.reference, v.anchor), (Some(at(384, false)), None, None));
    let v = r.clocks(1);
    let reference = v.reference.unwrap();
    assert_eq!((reference.origin, reference.newest()), (at(0, false), 0), "the Start's first Clock is not the Start's target");
    assert!(v.anchor.is_some(), "no running anchor published at the Start's first Clock");
    assert_eq!((v.pending, v.retained), (None, Some(at(384, false))), "the Song Position became a Locate or was lost");
}

/// Build condition 1: a later join reads the running anchor and the reference; neither is ever
/// retargeted by the Song Position that arrived while the Start was pending. Across the next 47
/// Clocks the anchor identity is the one published at the Start's first Clock and the reference
/// counts from the Start's 0 (a join at any of them lands at the Clock's count from 0, never 384).
#[test]
fn pending_start_spp_cannot_retarget_the_later_join() {
    let mut r = R::new();
    r.send(Input::Start);
    r.send(Input::SongPosition(64));
    let first = r.clocks(1);
    for k in 1..48_u64 {
        let v = r.clocks(1);
        assert_eq!(v.anchor, first.anchor, "Clock {k}: the join's anchor changed");
        let reference = v.reference.unwrap();
        assert_eq!((reference.origin.tick, reference.newest()), (0, k), "Clock {k}: the join's position was retargeted");
        assert_eq!(v.pending, None, "Clock {k}");
    }
}

/// The kind tells a Start's target 0 from a running Song Position to 0 and from a Continue; a
/// running Locate keeps the current anchor until its Clock.
#[test]
fn the_pending_origin_says_which_instruction_it_waits_for() {
    let mut r = R::new();
    assert_eq!(r.send(Input::Start).pending, Some(Pending { kind: PendingKind::Start, origin: at(0, false) }));
    let running = r.clocks(5);
    let v = r.send(Input::SongPosition(0));
    assert_eq!(v.pending, Some(Pending { kind: PendingKind::Locate, origin: at(0, false) }), "a running Song Position to 0");
    assert_eq!((v.anchor, v.reference), (running.anchor, running.reference), "the Locate moved the anchor before its Clock");
    r.send(Input::Stop);
    let v = r.send(Input::Continue);
    assert_eq!(v.pending, Some(Pending { kind: PendingKind::Continue, origin: at(0, false) }), "the Continue resumes the Locate's address");
    assert_eq!(v.observed, Observed::ContinuePending);
}

/// B2: a Stop with no running Clock since the pending origin supplies no counted position: the
/// previous retained position is preserved after `FA, FC` and after `FB, FC`; Stop while stopped
/// preserves it as well. A Song Position before the Stop is the one exception (it writes the
/// retained position itself).
#[test]
fn stop_without_a_running_clock_preserves_the_previous_retained_position() {
    let mut r = R::new();
    r.send(Input::Start);
    r.clocks(7);
    assert_eq!(r.send(Input::Stop).retained, Some(at(7, false)));
    for (name, instruction) in [("FA, FC", Input::Start), ("FB, FC", Input::Continue)] {
        let pending = r.send(instruction);
        assert!(pending.pending.is_some(), "{name}: nothing pending");
        let v = r.send(Input::Stop);
        assert_eq!((v.observed, v.pending, v.reference, v.anchor), (Observed::Stopped, None, None, None), "{name}");
        assert_eq!(v.retained, Some(at(7, false)), "{name}: a canceled origin supplied a position");
        let v = r.send(Input::Stop);
        assert_eq!(v.retained, Some(at(7, false)), "{name}: Stop while stopped");
    }
    r.send(Input::Start);
    r.send(Input::SongPosition(64));
    assert_eq!(r.send(Input::Stop).retained, Some(at(384, false)), "the Song Position's address");
}

/// B1 and B4: a Stop after an Unknown retains `next()` marked; Continue resumes it marked (pending
/// kind Continue, marked) and its first Clock establishes a usable anchor (the mark never changes
/// what can be done). The retained position is the source count, never where playback stopped.
#[test]
fn a_marked_stop_continues_marked() {
    let mut r = R::new();
    r.send(Input::Start);
    r.clocks(6);
    r.send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact });
    let before = r.clocks(2);
    assert_eq!(before.reference.unwrap().next(), 8);
    let v = r.send(Input::Stop);
    assert_eq!(v.retained, Some(at(8, true)), "the Stop did not retain next() with the mark");
    let v = r.send(Input::Continue);
    assert_eq!(v.pending, Some(Pending { kind: PendingKind::Continue, origin: at(8, true) }), "Continue cleared or lost the mark");
    let v = r.clocks(1);
    assert_eq!((v.reference.unwrap().origin, v.reference.unwrap().newest()), (at(8, true), 8));
    assert!(v.anchor.is_some(), "a marked Continue must establish a running anchor");
}
