#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Received-pulse following, criterion 1: STRICT ABOUT INSTRUCTIONS. Every row of D (c)'s
//! transport table that concerns the pure unit (`received.rs`), with B1's counting (offset zero,
//! offset `n` after `n` running Clocks), B2's precedence (a canceled Start supplies no position;
//! Stop while stopped preserves; a Song Position between a Start and its first Clock never moves
//! the Start), B3's known omissions in their interval and B4's descriptive mark. Synthetic streams
//! at 120 BPM; no test reads the host clock.
use super::received::{Base, Input, Observed, Omission, Outcome, Position, Received, SafeStop, Transport};

/// One tick at 120 BPM, in nanoseconds.
const T: u64 = 20_833_333;

/// A follower and a synthetic clock: every Clock is one period after the last, stamp = receipt.
struct R {
    f: Received,
    now: u64,
}

impl R {
    fn new() -> Self {
        Self { f: Received::open(None), now: 1_000_000_000 }
    }
    fn clocks(&mut self, n: u64) -> &mut Self {
        for _ in 0..n {
            self.now += T;
            self.f.apply(Input::Clock { stamp_ns: self.now, receipt_ns: self.now });
        }
        self
    }
    fn send(&mut self, input: Input) -> &mut Self {
        self.f.apply(input);
        self
    }
    fn newest(&self) -> Option<u64> {
        self.f.reference().map(|r| r.newest())
    }
    fn retained(&self) -> Option<Position> {
        self.f.retained()
    }
}

fn source(tick: u64) -> Option<Position> {
    Some(Position { base: Base::Source, tick, marked: false })
}

fn marked(base: Base, tick: u64) -> Option<Position> {
    Some(Position { base, tick, marked: true })
}

/// B1: the first running Clock after a Start is offset zero, the k-th is offset k - 1, and after
/// `n` running Clocks a Stop retains offset `n` (no further "+1").
#[test]
fn n_running_clocks_then_stop_retain_offset_n() {
    for n in 1..=60_u64 {
        let mut r = R::new();
        r.clocks(5).send(Input::Start);
        assert_eq!(r.newest(), None, "n {n}: no position before the Start's first Clock");
        for k in 1..=n {
            r.clocks(1);
            assert_eq!(r.newest(), Some(k - 1), "n {n}: running Clock {k} is not offset {}", k - 1);
        }
        r.send(Input::Stop);
        assert_eq!(r.retained(), source(n), "n {n}: a Stop after {n} running Clocks must retain offset {n}");
        assert_eq!((r.f.observed(), r.f.reference(), r.f.anchor()), (Observed::Stopped, None, None), "n {n}: Stop");
    }
}

/// D (c), "Start, one pulse, Stop": exactly one tick of received progression; the Stop is applied
/// with no further Clock.
#[test]
fn start_one_pulse_stop_retains_origin_plus_one() {
    let mut r = R::new();
    r.send(Input::Start).clocks(1);
    assert_eq!(r.newest(), Some(0));
    assert!(r.f.anchor().is_some(), "the one Clock establishes a running anchor");
    r.send(Input::Stop);
    assert_eq!(r.retained(), source(1));
}

/// B2: `FA, FC, F8` cancels the pending Start: the next Clock begins no origin, and the retained
/// source position is unchanged (the canceled Start supplies none).
#[test]
fn stop_with_a_pending_start_cancels_it_and_keeps_the_retained_position() {
    let mut r = R::new();
    r.send(Input::Start).clocks(7).send(Input::Stop);
    assert_eq!(r.retained(), source(7));
    r.send(Input::Start).send(Input::Stop).clocks(3);
    assert_eq!((r.f.observed(), r.newest(), r.f.anchor()), (Observed::Stopped, None, None), "a canceled Start began a run");
    assert_eq!(r.retained(), source(7), "a canceled Start supplied a position");
}

/// B2: Stop while stopped preserves the retained position; Clocks while stopped (a master that
/// clocks while stopped) advance no position.
#[test]
fn stop_while_stopped_and_stopped_clocks_preserve_the_retained_position() {
    let mut r = R::new();
    r.send(Input::Start).clocks(10).send(Input::Stop);
    r.clocks(40).send(Input::Stop).clocks(40).send(Input::Stop);
    assert_eq!((r.f.observed(), r.newest()), (Observed::Stopped, None));
    assert_eq!(r.retained(), source(10), "Stop while stopped or stopped Clocks moved the retained position");
}

/// Continue with a retained source position starts there at its first Clock, offset zero from it;
/// a later Stop retains it plus the running Clocks since.
#[test]
fn continue_resumes_the_retained_position_at_its_first_clock() {
    let mut r = R::new();
    r.send(Input::Start).clocks(10).send(Input::Stop).clocks(5).send(Input::Continue);
    assert_eq!((r.f.observed(), r.newest()), (Observed::ContinuePending, None));
    r.clocks(1);
    assert_eq!(r.newest(), Some(10), "the Continue's first Clock is not the retained position");
    r.clocks(3).send(Input::Stop);
    assert_eq!(r.retained(), source(14));
}

/// Continue resumes an existing position and establishes none: while running or pending it has
/// no effect on the reference, the pending origin or the anchor.
#[test]
fn continue_while_running_or_pending_changes_nothing() {
    let mut r = R::new();
    r.send(Input::Start).clocks(4);
    let (reference, anchor) = (r.f.reference(), r.f.anchor());
    r.send(Input::Continue);
    assert_eq!((r.f.reference(), r.f.anchor(), r.f.pending_origin()), (reference, anchor, None), "Continue while running");
    r.clocks(1);
    assert_eq!(r.newest(), Some(4));
    r.send(Input::Stop).send(Input::Start).send(Input::Continue).clocks(1);
    assert_eq!(r.newest(), Some(0), "Continue replaced a pending Start's origin");
}

/// Q1 (ruled A): on a newly opened source with no retained source position, Continue resumes
/// transit's own retained position ("Position resumed from transit"), never a manufactured
/// source zero; it is not a discontinuity (unmarked).
#[test]
fn a_cold_continue_resumes_transits_own_position() {
    let mut r = R::new();
    r.clocks(20).send(Input::Continue).clocks(1);
    let reference = r.f.reference().unwrap();
    assert_eq!(reference.origin, Position { base: Base::Transit, tick: 0, marked: false }, "a cold Continue");
    r.clocks(3).send(Input::Stop);
    assert_eq!(r.retained(), Some(Position { base: Base::Transit, tick: 4, marked: false }));
    r.send(Input::Continue).clocks(1);
    assert_eq!(r.f.reference().unwrap().origin.base, Base::Transit, "a later Continue resumes the same base");
}

/// Song Position while stopped: the retained position := p sixteenths (6 ticks each); nothing
/// starts; the next Continue resumes it. (Distinguishes 0 from 384.)
#[test]
fn song_position_while_stopped_sets_the_retained_position_and_starts_nothing() {
    let mut r = R::new();
    r.send(Input::SongPosition(64)).clocks(5);
    assert_eq!((r.f.observed(), r.newest(), r.retained()), (Observed::Stopped, None, source(384)));
    r.send(Input::Continue).clocks(1);
    assert_eq!(r.newest(), Some(384));
}

/// Gap 1's core (B2, build condition 1): a Song Position after an admitted Start and before its
/// first Clock updates the retained position only; the Start's first Clock plays the Start's
/// target, and the anchor is the Start's. A Stop before that Clock leaves the Song Position's
/// address retained (the canceled Start supplies none).
#[test]
fn a_song_position_between_a_start_and_its_first_clock_never_moves_the_start() {
    let mut r = R::new();
    r.send(Input::Start).send(Input::SongPosition(64));
    assert_eq!((r.f.pending_origin(), r.retained()), (source(0), source(384)));
    r.clocks(1);
    assert_eq!(r.newest(), Some(0), "the Song Position moved the pending Start's origin");
    r.clocks(2).send(Input::Stop);
    assert_eq!(r.retained(), source(3), "the Stop retains the Start's count, not the Song Position's");
    let mut r = R::new();
    r.send(Input::Start).send(Input::SongPosition(64)).send(Input::Stop).clocks(2);
    assert_eq!((r.newest(), r.retained()), (None, source(384)));
}

/// Song Position while running: an absolute address taken at the next Clock (the anchor replaced,
/// not corrected); no start, no wrap. A Stop before that Clock retains the address.
#[test]
fn song_position_while_running_replaces_the_anchor_at_the_next_clock() {
    let mut r = R::new();
    r.send(Input::Start).clocks(10);
    let before = r.f.anchor();
    r.send(Input::SongPosition(64));
    assert_eq!((r.newest(), r.f.anchor()), (Some(9), before), "the address applies at its Clock, not at the byte");
    r.clocks(1);
    assert_eq!(r.newest(), Some(384));
    assert!(r.f.anchor().is_some() && r.f.anchor() != before, "the anchor was not replaced");
    r.send(Input::SongPosition(8)).send(Input::Stop);
    assert_eq!(r.retained(), source(48));
}

/// A Start while the source runs (no Stop before it; P2's fixture (e)): a fresh origin at its
/// first Clock, a new anchor. Whether transit's playback restarts is the consumer's phase matrix.
#[test]
fn a_start_while_running_is_a_fresh_origin_at_its_first_clock() {
    let mut r = R::new();
    r.send(Input::Start).clocks(30);
    let before = r.f.anchor();
    r.send(Input::Start);
    assert_eq!((r.f.observed(), r.newest()), (Observed::StartPending, None));
    r.clocks(1);
    assert_eq!(r.newest(), Some(0));
    assert_ne!(r.f.anchor(), before);
}

/// "Stop then Start a fraction of a ms apart": in `seq` order the Stop is applied, then the
/// Start's origin at the next Clock.
#[test]
fn stop_then_start_in_seq_order() {
    let mut r = R::new();
    r.send(Input::Start).clocks(12).send(Input::Stop).send(Input::Start);
    assert_eq!(r.retained(), source(12));
    r.clocks(1);
    assert_eq!(r.newest(), Some(0));
}

/// A reopen is a new opening: no retained source position, no reference; a Continue after it is
/// a cold Continue. Anchor identities stay distinct across openings.
#[test]
fn a_reopen_is_a_new_opening() {
    let mut r = R::new();
    r.send(Input::Start).clocks(5);
    let before = r.f.anchor();
    r.send(Input::Reopen { provisional_ns_per_tick: None });
    assert_eq!((r.f.observed(), r.f.reference(), r.retained(), r.f.anchor()), (Observed::Stopped, None, None, None));
    r.send(Input::Continue).clocks(1);
    assert_eq!(r.f.reference().unwrap().origin.base, Base::Transit);
    assert_ne!(r.f.anchor(), before, "an anchor identity was reused across openings");
}

/// B3: a known omission is counted in its interval: before the boundary that follows it (a final
/// Stop with no later Clock included), never twice, never across an origin; while stopped it moves
/// no position.
#[test]
fn a_known_omission_counts_exactly_in_its_interval() {
    let mut r = R::new();
    r.send(Input::Start)
        .clocks(5)
        .send(Input::Discontinuity { omission: Omission::Known(3), transport: Transport::Intact })
        .clocks(2)
        .send(Input::Stop);
    assert_eq!(r.retained(), source(10), "Known(3) inside a run");
    // F8 received, F8 dropped, FC, silence: the dropped last Clock is accounted before the Stop.
    let mut r = R::new();
    r.send(Input::Start).clocks(4).send(Input::Discontinuity { omission: Omission::Known(1), transport: Transport::Intact }).send(Input::Stop);
    assert_eq!(r.retained(), source(5), "a dropped last Clock before a Stop with no successor");
    // Omitted right after a Start: the Start's first Clock was the omitted one.
    let mut r = R::new();
    r.send(Input::Start).send(Input::Discontinuity { omission: Omission::Known(2), transport: Transport::Intact }).clocks(1);
    assert_eq!(r.newest(), Some(2), "omissions after a Start");
    // Omitted before `FC, FA`: never charged to the new Start.
    let mut r = R::new();
    r.send(Input::Start).clocks(3).send(Input::Discontinuity { omission: Omission::Known(2), transport: Transport::Intact });
    r.send(Input::Stop).send(Input::Start).clocks(1);
    assert_eq!((r.retained(), r.newest()), (source(5), Some(0)), "an omission crossed an origin");
    // While stopped, and Known(0): no position moves; neither marks.
    let mut r = R::new();
    r.send(Input::Start).clocks(3).send(Input::Stop).send(Input::Discontinuity { omission: Omission::Known(9), transport: Transport::Intact });
    r.send(Input::Discontinuity { omission: Omission::Known(0), transport: Transport::Intact }).send(Input::Continue).clocks(1);
    assert_eq!(r.f.reference().map(|x| (x.newest(), x.origin.marked)), Some((3, false)));
}

/// B4: a known discontinuity of unknown size is an event that ends the running anchor and leaves
/// the mark; the reference counts on, one tick per received Clock. Unknown is never Known(0).
#[test]
fn an_unknown_discontinuity_ends_the_anchor_marks_and_the_count_goes_on() {
    let mut r = R::new();
    r.send(Input::Start).clocks(6).send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact });
    assert_eq!(r.f.anchor(), None, "the event did not end the running anchor");
    assert!(r.f.reference().unwrap().origin.marked, "no mark");
    r.clocks(4);
    assert_eq!(r.newest(), Some(9), "the reference did not count on by received Clocks");
    r.send(Input::Stop);
    assert_eq!(r.retained(), marked(Base::Source, 10), "the Stop did not retain the mark");
}

/// B4: only an applicable Start or Song Position later in sequence than the cause clears the mark;
/// Continue resumes it marked (and can establish a new anchor: the mark never changes what can be
/// done).
#[test]
fn start_and_song_position_clear_the_mark_and_continue_does_not() {
    let mut r = R::new();
    r.send(Input::Start)
        .clocks(6)
        .send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact })
        .clocks(2)
        .send(Input::Stop);
    r.send(Input::Continue).clocks(1);
    let reference = r.f.reference().unwrap();
    assert!(reference.origin.marked, "Continue cleared the mark");
    assert!(r.f.anchor().is_some(), "a marked Continue must establish a running anchor (B4: descriptive only)");
    assert_eq!(reference.newest(), 8);
    r.send(Input::Stop).send(Input::SongPosition(16));
    assert_eq!(r.retained(), source(96), "a Song Position after the cause did not clear the mark");
    let mut r = R::new();
    r.send(Input::Start)
        .clocks(6)
        .send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact })
        .send(Input::Start)
        .clocks(1);
    assert_eq!(r.f.reference().unwrap().origin, Position { base: Base::Source, tick: 0, marked: false });
    // While running: the Song Position's address replaces the anchor unmarked.
    let mut r = R::new();
    r.send(Input::Start)
        .clocks(6)
        .send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact })
        .send(Input::SongPosition(4))
        .clocks(1);
    assert_eq!((r.f.reference().unwrap().origin, r.f.anchor().is_some()), (source(24).unwrap(), true));
}

/// B4: an admission earlier in sequence than the cause never clears it: `FA, Unknown, F8` begins the
/// Start's run marked; with `FA, Unknown, F2, F8` the Song Position's retained address is clean
/// but the running reference (the Start's) stays marked.
#[test]
fn an_earlier_admission_never_clears_a_newer_discontinuity() {
    let mut r = R::new();
    r.send(Input::Start).send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact }).clocks(1);
    assert_eq!(r.f.reference().unwrap().origin, Position { base: Base::Source, tick: 0, marked: true });
    let mut r = R::new();
    r.send(Input::Start)
        .send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact })
        .send(Input::SongPosition(64))
        .clocks(1);
    assert!(r.f.reference().unwrap().origin.marked, "the Song Position cleared the pending Start's mark");
    assert_eq!(r.retained(), source(384));
}

/// B4: the mark never changes what can be done. The same instruction stream with and without an
/// Unknown while stopped gives the same observed phase, ticks and anchor presence at every step.
#[test]
fn the_mark_changes_what_is_said_never_what_can_be_done() {
    // It begins with Continue, so the marked retained position is resumed (and run, and retained
    // again by the Stop) before any Start or Song Position clears it (review C3).
    let script = [Input::Continue, Input::Stop, Input::Continue, Input::SongPosition(3), Input::Start, Input::Stop, Input::Continue];
    let (mut a, mut b) = (R::new(), R::new());
    a.send(Input::Start).clocks(5).send(Input::Stop);
    b.send(Input::Start).clocks(5).send(Input::Stop).send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact });
    for (i, input) in script.iter().enumerate() {
        a.send(*input).clocks(3);
        b.send(*input).clocks(3);
        let view = |r: &R| (r.f.observed(), r.newest(), r.f.anchor().is_some(), r.retained().map(|p| (p.base, p.tick)));
        assert_eq!(view(&a), view(&b), "step {i}: the mark changed an outcome");
    }
}

/// Position exhaustion (review CRITICAL 1): at the top of `u64` the reference is exact up to the
/// last representable next tick, and the count that would pass it never publishes or retains a
/// saturated tick: it is a discontinuity of unknown size (anchor ended, marks set) and the
/// reference is withdrawn; a Stop then retains nothing new and Continue never repeats a tick.
#[test]
fn position_exhaustion_withdraws_the_reference_and_never_saturates() {
    let origin = Position { base: Base::Source, tick: 98_298, marked: false };
    // origin + clocks = u64::MAX - 1: one more Clock makes next() exactly u64::MAX.
    let near = u64::MAX - 1 - 98_298;
    let mut r = R { f: Received::running_for_test(origin, near), now: 1_000_000_000 };
    r.clocks(1);
    assert_eq!(r.newest(), Some(u64::MAX - 1), "the last representable newest tick");
    r.send(Input::Stop);
    assert_eq!(r.retained(), source(u64::MAX), "the last representable next tick is retained exactly");
    // One Clock past the representation.
    let mut r = R { f: Received::running_for_test(origin, near), now: 1_000_000_000 };
    r.clocks(2);
    assert_eq!((r.f.observed(), r.f.reference(), r.f.anchor()), (Observed::Running, None, None), "a saturated reference was published");
    r.clocks(5).send(Input::Stop);
    assert_eq!(r.retained(), None, "a Stop after exhaustion retained a tick");
    r.send(Input::Continue).clocks(1);
    assert_eq!(r.f.reference().unwrap().origin.base, Base::Transit, "Continue after exhaustion resumed a source tick");
    // A known omission past the representation, from a pending origin and from a running count.
    let mut r = R { f: Received::running_for_test(origin, near), now: 1_000_000_000 };
    r.send(Input::Discontinuity { omission: Omission::Known(2), transport: Transport::Intact });
    assert_eq!((r.f.reference(), r.f.anchor()), (None, None), "Known past the limit published a saturated tick");
    let mut big = R { f: Received::running_for_test(Position { tick: u64::MAX - 3, ..origin }, 1), now: 0 };
    big.send(Input::Stop).send(Input::Continue).send(Input::Discontinuity { omission: Omission::Known(3), transport: Transport::Intact });
    assert_eq!((big.f.reference(), big.f.anchor()), (None, None), "a pending origin plus Known past the limit");
    big.send(Input::Stop);
    assert_eq!(big.retained(), Some(Position { base: Base::Source, tick: u64::MAX - 2, marked: true }), "the retained position is kept, marked");
    // A Start re-establishes a representable reference.
    big.send(Input::Start).clocks(1);
    assert_eq!(big.newest(), Some(0));
}

/// Reading 4, RULED (the coordinator with the judge, 2026-12-16; the maintainer's standing rule
/// that edge cases follow what a musician expects): `FA, F8 x 10, F2 64, FC, FB, F8` retains the
/// Song Position's address (384), not the Start's count (10): the last explicit address
/// instruction wins retention when a Stop precedes that Locate's first Clock, and Continue resumes
/// there. The mark is per position (reading 2): the address is the Song Position's, so it is
/// marked only by a cause later in sequence than that Song Position. A marked predecessor
/// reference (an Unknown before the F2) does not mark it, because the Song Position is an
/// applicable address instruction later than the cause (B4); an Unknown after the F2 does.
#[test]
fn a_stop_before_a_running_song_positions_clock_retains_its_address_through_continue() {
    let mut r = R::new();
    r.send(Input::Start).clocks(10).send(Input::SongPosition(64)).send(Input::Stop);
    assert_eq!(r.retained(), source(384), "the Stop did not retain the Song Position's address");
    r.send(Input::Continue).clocks(1);
    assert_eq!((r.f.reference().unwrap().origin, r.newest()), (source(384).unwrap(), Some(384)), "Continue");
    // The predecessor reference was marked: the address is clean, and so is the resumed position.
    let mut r = R::new();
    r.send(Input::Start).clocks(10).send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact });
    assert!(r.f.reference().unwrap().origin.marked);
    r.send(Input::SongPosition(64)).send(Input::Stop).send(Input::Continue).clocks(1);
    assert_eq!(r.f.reference().unwrap().origin, source(384).unwrap(), "a mark older than the address marked it");
    assert!(r.f.anchor().is_some());
    // A cause after the address marks it, and the resumed position carries the mark.
    let mut r = R::new();
    r.send(Input::Start)
        .clocks(10)
        .send(Input::SongPosition(64))
        .send(Input::Discontinuity { omission: Omission::Unknown, transport: Transport::Intact });
    r.send(Input::Stop).send(Input::Continue).clocks(1);
    assert_eq!(r.f.reference().map(|x| x.origin), marked(Base::Source, 384), "a cause after the address");
}

fn known(n: u32, transport: Transport) -> Input {
    Input::Discontinuity { omission: Omission::Known(n), transport }
}

/// Gap 4 / Q4 as qualified: an exact Clock count in which a transport instruction may have been
/// lost is NOT continued as if nothing happened. The unit requests the safe Stop (with its cause),
/// does not advance the reference by the count (B3: an omission that cannot be placed relative to
/// the instructions is not Known), ends the running anchor and marks (a discontinuity of unknown
/// size), and cancels a pending Start or Continue (section 6: queued starts invalidated). The
/// reference then counts received Clocks only. While stopped, the request is made as well.
#[test]
fn an_exact_clock_count_with_a_possibly_lost_transport_instruction_requests_the_safe_stop() {
    let mut r = R::new();
    r.send(Input::Start).clocks(5);
    let outcome = r.f.apply(known(3, Transport::MaybeLost));
    assert_eq!(outcome.safe_stop, Some(SafeStop::TransportMaybeLost), "no safe Stop for a possibly lost instruction");
    assert_eq!((r.newest(), r.f.anchor()), (Some(4), None), "the count was continued as if nothing happened");
    assert!(r.f.reference().unwrap().origin.marked, "not marked");
    r.clocks(2).send(Input::Stop);
    assert_eq!(r.retained(), marked(Base::Source, 7));
    // A pending Start is canceled: the next Clock begins no run.
    let mut r = R::new();
    r.send(Input::Start);
    assert_eq!(r.f.apply(known(2, Transport::MaybeLost)).safe_stop, Some(SafeStop::TransportMaybeLost));
    r.clocks(3);
    assert_eq!((r.f.observed(), r.newest(), r.f.anchor()), (Observed::Stopped, None, None), "a queued Start survived");
    // Unknown with transport possibly lost; and while stopped.
    let mut r = R::new();
    r.send(Input::Start).clocks(4).send(Input::Stop);
    let unknown = Input::Discontinuity { omission: Omission::Unknown, transport: Transport::MaybeLost };
    assert_eq!(r.f.apply(unknown).safe_stop, Some(SafeStop::TransportMaybeLost), "stopped: no request");
    assert_eq!(r.retained(), marked(Base::Source, 4));
    // A known omission and a transport overflow in the same intake pass: the first is counted,
    // the second requests the safe Stop.
    let mut r = R::new();
    r.send(Input::Start).clocks(5);
    assert_eq!(r.f.apply(known(2, Transport::Intact)).safe_stop, None);
    assert_eq!(r.f.apply(known(4, Transport::MaybeLost)).safe_stop, Some(SafeStop::TransportMaybeLost));
    assert_eq!(r.newest(), Some(6), "the intact count, and only it");
}

/// Gap 4 / Q4 as qualified: the same exact count with the transport lane established intact
/// continues: the reference advances by exactly n, no mark, the anchor kept, no safe Stop.
#[test]
fn an_exact_clock_count_with_transport_intact_continues_unmarked() {
    let mut r = R::new();
    r.send(Input::Start).clocks(5);
    let anchor = r.f.anchor();
    let outcome = r.f.apply(known(3, Transport::Intact));
    assert_eq!(outcome, Outcome::default(), "an intact exact count requested something");
    assert_eq!((r.newest(), r.f.anchor()), (Some(7), anchor), "Known(3) with transport intact");
    assert!(!r.f.reference().unwrap().origin.marked, "an intact exact count marked");
    r.clocks(1).send(Input::Stop);
    assert_eq!(r.retained(), source(9));
}
