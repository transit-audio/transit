#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Received-pulse following, criterion 3: HONEST ABOUT UNCERTAINTY, and the property test of the
//! contract. The property test drives the unit with generated input sequences (fixed seeds) and,
//! after every input, compares it with an independent reference written here from D (a), (c) and
//! B1 to B4: it never calls the unit's code. The reference is computed by locating the instruction
//! each position counts from and counting the Clocks and known omissions after it in the sequence
//! (prefix sums), rather than by stepping a counter.
use super::received::{Base, Input, MAX_PERIOD_NS, MIN_PERIOD_NS, Observed, Omission, Position, Received, StallEnd, Transport};

/// A fixed-seed generator (xorshift64*).
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000_000_000;
/// The two decidable bands of every receipt age and every event-time step across a stall, written
/// here and not taken from the unit: below [`SHORT`] never expires and never breaks (the shortest
/// expiry limit is 24 ticks at 1000 BPM, 60 ms); at least [`LONG`] always does (the longest limit is
/// one beat at 5 BPM, 12 s). The generator never produces a value between them.
const SHORT: u64 = 60 * MS;
const LONG: u64 = 13 * SECOND;

/// A receipt (or a poll's host time) relative to the newest receipt so far: ordinary (0 to 9 ms
/// later), earlier (0 to 49 ms: callback order), or, when `stalls`, a stall (13 s or more later).
fn receipt_after(g: &mut Gen, newest: u64, stalls: bool) -> u64 {
    match g.below(20) {
        0..=2 => newest - g.below(50 * MS),
        3 if stalls => newest + LONG + g.below(SECOND),
        _ => newest + g.below(10 * MS),
    }
}

/// One generated sequence: Clocks with ordinary, equal, rolled-back, extreme and (with `stalls`)
/// far-later stamps and receipts; every instruction; known omissions small and at the
/// representation's edge, with transport intact or possibly lost; Unknown; reopen; polls. Stamps
/// and receipts start at 20 s or later.
fn sequence(g: &mut Gen, len: usize, stalls: bool) -> Vec<Input> {
    let mut stamp = 20 * SECOND + g.below(1 << 40);
    let mut receipt = 20 * SECOND + g.below(1 << 40);
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        let input = match g.below(100) {
            0..=59 => {
                let s = match g.below(20) {
                    0 => stamp,                                                  // equal stamp
                    1 => stamp.saturating_sub(1 + g.below(19 * MS)),             // rollback
                    2 => u64::MAX - g.below(3),                                  // the u64 edge
                    3 => g.below(3),                                             // zero
                    4 if stalls => stamp.saturating_add(LONG + g.below(SECOND)), // an event-time break
                    _ => stamp.saturating_add(1 + g.below(40 * MS)),
                };
                stamp = stamp.max(s);
                let r = receipt_after(g, receipt, stalls);
                receipt = receipt.max(r);
                Input::Clock { stamp_ns: s, receipt_ns: r }
            }
            60..=66 => Input::Start,
            67..=73 => Input::Stop,
            74..=79 => Input::Continue,
            80..=85 => Input::SongPosition(g.below(16_384) as u16),
            86..=90 => Input::Discontinuity {
                omission: Omission::Known(match g.below(4) {
                    0 => 0,
                    1 => u32::MAX - g.below(2) as u32,
                    _ => g.below(5) as u32,
                }),
                transport: if g.below(4) == 0 { Transport::MaybeLost } else { Transport::Intact },
            },
            91..=96 => Input::Discontinuity {
                omission: Omission::Unknown,
                transport: if g.below(4) == 0 { Transport::MaybeLost } else { Transport::Intact },
            },
            97..=98 => Input::Poll { now_receipt_ns: receipt_after(g, receipt, stalls) },
            _ => Input::Reopen { provisional_ns_per_tick: (g.below(2) == 0).then(|| g.below(1_000_000_000)) },
        };
        out.push(input);
    }
    out
}

/// What the contract says after a prefix of a sequence.
#[derive(Debug, PartialEq)]
struct Expect {
    observed: Observed,
    /// (origin, running Clocks since it) of the reference.
    reference: Option<(Position, u64)>,
    pending: Option<Position>,
    retained: Option<Position>,
    anchored: bool,
    /// The index of the input that established the current anchor.
    established: Option<usize>,
}

/// A discontinuity of unknown size for the contract: Unknown, or any discontinuity in which a
/// transport instruction may have been lost (B3 and Q4 as qualified).
fn unknown_size(input: &Input) -> bool {
    matches!(input, Input::Discontinuity { omission: Omission::Unknown, .. } | Input::Discontinuity { transport: Transport::MaybeLost, .. })
}

/// The receipt-expiry contract at one input (D (d)3, B5, Q2).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Freshness {
    expired: bool,
    end: Option<StallEnd>,
    /// A stall is open after this input.
    stalled: bool,
}

/// Stage 1 of the reference: a forward walk of the source's phase, the newest receipt of the
/// opening and the newest usable stamp since the tempo window's last restart, giving the expiry,
/// the stall and how each stall ends. Expiry: the source runs, no stall is open, and the age from
/// the newest receipt is in the long band. A return continues the stamps when its stamp is not
/// earlier than the newest usable one before the stall and within the short band of it; it is
/// Restored when it continues them and nothing (a positive omission, an Unknown, a possible
/// transport loss) arrived during the stall; else Broken, which restarts the window like an
/// Unknown. Start, Stop and reopen end a stall by instruction.
fn freshness(inputs: &[Input]) -> Vec<Freshness> {
    #[derive(PartialEq)]
    enum Phase {
        Stopped,
        Pending,
        Running,
    }
    let decided = |age: u64| {
        assert!(!(SHORT..LONG).contains(&age), "the generator left an undecidable interval: {age} ns");
        age >= LONG
    };
    let (mut phase, mut newest_receipt, mut window_stamp) = (Phase::Stopped, None::<u64>, None::<u64>);
    // (the newest usable stamp before the stall, interrupted)
    let mut stall: Option<(Option<u64>, bool)> = None;
    let mut out = Vec::with_capacity(inputs.len());
    for input in inputs {
        let mut step = Freshness::default();
        let expires = |phase: &Phase, stall: &Option<(Option<u64>, bool)>, now: u64| {
            *phase == Phase::Running && stall.is_none() && newest_receipt.is_some_and(|n: u64| decided(now.saturating_sub(n)))
        };
        match *input {
            Input::Clock { stamp_ns, receipt_ns } => {
                if expires(&phase, &stall, receipt_ns) {
                    step.expired = true;
                    stall = Some((window_stamp, false));
                }
                if let Some((before, interrupted)) = stall.take() {
                    let continues = before.is_some_and(|b| stamp_ns >= b && !decided(stamp_ns - b));
                    if continues && !interrupted {
                        step.end = Some(StallEnd::Restored);
                    } else {
                        step.end = Some(StallEnd::Broken);
                        window_stamp = None;
                    }
                }
                newest_receipt = Some(newest_receipt.map_or(receipt_ns, |n| n.max(receipt_ns)));
                if window_stamp.is_none_or(|w| stamp_ns >= w) {
                    window_stamp = Some(stamp_ns);
                }
                if phase == Phase::Pending {
                    phase = Phase::Running;
                }
            }
            Input::Poll { now_receipt_ns } => {
                if expires(&phase, &stall, now_receipt_ns) {
                    step.expired = true;
                    stall = Some((window_stamp, false));
                }
            }
            Input::Start | Input::Stop | Input::Reopen { .. } => {
                if stall.take().is_some() {
                    step.end = Some(StallEnd::Instruction);
                }
                window_stamp = if matches!(input, Input::Stop) { window_stamp } else { None };
                if matches!(input, Input::Reopen { .. }) {
                    newest_receipt = None;
                }
                phase = if matches!(input, Input::Start) { Phase::Pending } else { Phase::Stopped };
            }
            Input::Continue => {
                if phase == Phase::Stopped {
                    phase = Phase::Pending;
                }
            }
            Input::SongPosition(_) | Input::Discontinuity { omission: Omission::Known(0), transport: Transport::Intact } => {}
            Input::Discontinuity { omission: Omission::Known(_), transport: Transport::Intact } => {
                if let Some((_, interrupted)) = stall.as_mut() {
                    *interrupted = true;
                }
                if phase == Phase::Pending {
                    phase = Phase::Running;
                }
            }
            // Unknown, or any discontinuity with transport possibly lost: of unknown size.
            Input::Discontinuity { transport, .. } => {
                if let Some((_, interrupted)) = stall.as_mut() {
                    *interrupted = true;
                }
                window_stamp = None;
                if transport == Transport::MaybeLost && phase == Phase::Pending {
                    phase = Phase::Stopped;
                }
            }
        }
        step.stalled = stall.is_some();
        out.push(step);
    }
    out
}

/// The contract over `inputs[..=end]`. `clocks[i]` is the number of Clocks plus known omissions
/// (transport intact) in `inputs[..i]`, `unknowns[i]` the number of discontinuities of unknown
/// size (a Broken stall return included) in `inputs[..i]`; `stalled` says whether a receipt stall
/// is open after `inputs[end]`.
fn expect(inputs: &[Input], clocks: &[u64], unknowns: &[u64], end: usize, stalled: bool) -> Expect {
    // Strictly after `a`, up to `end`.
    let unknown_after = |a: usize| unknowns[end + 1] > unknowns[a + 1];
    let counted_after = |a: usize| clocks[end + 1] - clocks[a + 1];
    let from = inputs[..=end].iter().rposition(|i| matches!(i, Input::Reopen { .. })).map_or(0, |i| i + 1);

    // The transport walk: which instruction each position counts from (its index), its base and
    // target, and a mark it inherited.
    #[derive(Clone, Copy)]
    enum Walk {
        Stopped,
        Pending { start: bool, at: usize, origin: Position },
        Running { at: usize, origin: Position, established: usize, relocate: Option<(usize, u64)> },
    }
    let mut walk = Walk::Stopped;
    // (index written, position as written).
    let mut retained: Option<(usize, Position)> = None;
    let src = |tick| Position { base: Base::Source, tick, marked: false };
    for (i, input) in inputs.iter().enumerate().take(end + 1).skip(from) {
        let between = |a: usize| unknowns[i] > unknowns[a + 1];
        let counted = |a: usize| clocks[i] - clocks[a + 1];
        walk = match (*input, walk) {
            (Input::Start, _) => Walk::Pending { start: true, at: i, origin: src(0) },
            (Input::Discontinuity { transport: Transport::MaybeLost, .. }, Walk::Pending { .. }) => Walk::Stopped,
            (Input::Stop, Walk::Running { at, origin, relocate, .. }) => {
                retained = Some(match relocate {
                    Some((r, tick)) => (i, Position { marked: between(r), ..src(tick) }),
                    None => (i, Position { tick: origin.tick + counted(at), marked: origin.marked || between(at), ..origin }),
                });
                Walk::Stopped
            }
            (Input::Stop, _) => Walk::Stopped,
            (Input::Continue, Walk::Stopped) => {
                let origin = match retained {
                    Some((w, p)) => Position { marked: p.marked || between(w), ..p },
                    None => Position { base: Base::Transit, tick: 0, marked: false },
                };
                Walk::Pending { start: false, at: i, origin }
            }
            (Input::SongPosition(p), Walk::Running { at, origin, established, .. }) => {
                Walk::Running { at, origin, established, relocate: Some((i, u64::from(p) * 6)) }
            }
            (Input::SongPosition(p), w) => {
                retained = Some((i, src(u64::from(p) * 6)));
                w
            }
            (
                Input::Clock { .. } | Input::Discontinuity { omission: Omission::Known(1..), transport: Transport::Intact },
                Walk::Pending { at, origin, .. },
            ) => Walk::Running { at, origin, established: i, relocate: None },
            (
                Input::Clock { .. } | Input::Discontinuity { omission: Omission::Known(1..), transport: Transport::Intact },
                Walk::Running { relocate: Some((r, tick)), .. },
            ) => Walk::Running { at: r, origin: src(tick), established: i, relocate: None },
            (_, w) => w,
        };
    }
    let retained = retained.map(|(w, p)| Position { marked: p.marked || unknown_after(w), ..p });
    match walk {
        Walk::Stopped => Expect { observed: Observed::Stopped, reference: None, pending: None, retained, anchored: false, established: None },
        Walk::Pending { start, at, origin } => Expect {
            observed: if start { Observed::StartPending } else { Observed::ContinuePending },
            reference: None,
            pending: Some(Position { marked: origin.marked || unknown_after(at), ..origin }),
            retained,
            anchored: false,
            established: None,
        },
        Walk::Running { at, origin, established, relocate } => Expect {
            observed: Observed::Running,
            reference: Some((Position { marked: origin.marked || unknown_after(at), ..origin }, counted_after(at))),
            pending: relocate.map(|(r, tick)| Position { marked: unknown_after(r), ..src(tick) }),
            retained,
            anchored: !unknown_after(established) && !stalled,
            established: Some(established),
        },
    }
}

/// After any input sequence, the unit's reference, retained position, pending origin, observed
/// transport and anchor equal the contract's, the anchor's identity changes exactly at each new
/// establishment, and the estimate and held period are absent or finite and in range. No input
/// panics.
#[test]
fn the_reference_after_any_sequence_is_the_contracts_count() {
    // How often the reference expected each stall outcome over all seeds: (expired, Restored,
    // Broken, ended by instruction). Each must occur, or the generator stopped reaching it.
    let mut reached = [0_u32; 4];
    for seed in 1..=400_u64 {
        let mut g = Gen(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let inputs = sequence(&mut g, 160, true);
        let fresh = freshness(&inputs);
        for step in &fresh {
            reached[0] += u32::from(step.expired);
            for (k, end) in [StallEnd::Restored, StallEnd::Broken, StallEnd::Instruction].into_iter().enumerate() {
                reached[k + 1] += u32::from(step.end == Some(end));
            }
        }
        let mut clocks = vec![0_u64];
        let mut unknowns = vec![0_u64];
        for (i, step) in inputs.iter().zip(&fresh) {
            let c = match *i {
                Input::Clock { .. } => 1,
                Input::Discontinuity { omission: Omission::Known(n), transport: Transport::Intact } => u64::from(n),
                _ => 0,
            };
            clocks.push(clocks.last().unwrap() + c);
            let broken = step.end == Some(StallEnd::Broken);
            unknowns.push(unknowns.last().unwrap() + u64::from(unknown_size(i) || broken));
        }
        let mut f = Received::open(None);
        let (mut last_established, mut last_anchor) = (None, None);
        for (end, input) in inputs.iter().enumerate() {
            let outcome = f.apply(*input);
            let want = expect(&inputs, &clocks, &unknowns, end, fresh[end].stalled);
            let ctx = format!("seed {seed}, input {end} ({input:?})");
            let safe_stop = matches!(input, Input::Discontinuity { transport: Transport::MaybeLost, .. });
            assert_eq!(outcome.safe_stop.is_some(), safe_stop, "{ctx}: the safe Stop request");
            assert_eq!((outcome.expired, outcome.stall_end), (fresh[end].expired, fresh[end].end), "{ctx}: expiry and stall end");
            assert_eq!(f.stalled(), fresh[end].stalled, "{ctx}: stalled");
            assert_eq!(f.observed(), want.observed, "{ctx}: observed");
            assert_eq!(f.reference().map(|r| (r.origin, r.clocks)), want.reference, "{ctx}: reference");
            // The derived ticks, computed here: the newest running Clock is offset clocks - 1 from
            // the origin, and a Stop would retain offset clocks (B1).
            let derived = want.reference.map(|(o, c)| (o.tick + c - 1, o.tick + c));
            assert_eq!(f.reference().map(|r| (r.newest(), r.next())), derived, "{ctx}: newest and next");
            assert_eq!(f.pending_origin(), want.pending, "{ctx}: pending origin");
            assert_eq!(f.retained(), want.retained, "{ctx}: retained");
            assert_eq!(f.anchor().is_some(), want.anchored, "{ctx}: anchor presence");
            if want.established != last_established && want.established == Some(end) {
                assert_ne!(f.anchor(), last_anchor, "{ctx}: a new establishment kept the old anchor identity");
            } else if want.anchored {
                assert_eq!(f.anchor(), last_anchor, "{ctx}: the anchor identity changed without an establishment");
            }
            if f.anchor().is_some() {
                last_anchor = f.anchor();
            }
            last_established = want.established;
            for p in [f.estimate(), f.held_period(), Some(f.expiry_period())].into_iter().flatten() {
                assert!(p.is_finite() && (MIN_PERIOD_NS..=MAX_PERIOD_NS).contains(&p), "{ctx}: period {p}");
            }
        }
    }
    assert!(reached.iter().all(|&n| n > 0), "a stall outcome was never reached (expired, Restored, Broken, Instruction): {reached:?}");
}

/// Honest about uncertainty: no API of the unit can state the master's position. Every public
/// position is transit's own count from an instruction it received (or transit's own position, Q1),
/// and nothing is named for the master. Read from the unit's source.
#[test]
fn no_api_of_the_unit_states_the_masters_position() {
    let source = include_str!("received.rs");
    for line in source.lines().map(str::trim_start).filter(|l| l.starts_with("pub ")) {
        let l = line.to_ascii_lowercase();
        for word in ["master", "verified", "certain", "exact", "authoritative"] {
            assert!(!l.contains(word), "a public item claims what transit cannot know: {line}");
        }
    }
}

/// Honest about uncertainty: the mark is set exactly when a known discontinuity of unknown size
/// occurred after the instruction a position counts from (an Unknown, a possible transport loss, or
/// a receipt stall that returned without qualifying: the property test above); timing alone never
/// sets it (a stream of jitter, equal stamps, rollbacks, extreme stamps, polls and intact known
/// omissions, with no receipt stall, never marks).
#[test]
fn only_an_unknown_discontinuity_marks() {
    for seed in 1..=200_u64 {
        let mut g = Gen(seed.wrapping_mul(0xd1b5_4a32_d192_ed03) | 1);
        let inputs = sequence(&mut g, 160, false);
        let mut f = Received::open(None);
        for (end, input) in inputs.iter().filter(|i| !unknown_size(i)).enumerate() {
            f.apply(*input);
            let marks = [f.reference().map(|r| r.origin), f.retained(), f.pending_origin()];
            assert!(marks.iter().flatten().all(|p| !p.marked), "seed {seed}, input {end}: marked with no Unknown");
        }
    }
}

/// The unit allocates nothing per input after construction.
#[test]
fn the_received_unit_allocates_nothing() {
    let mut g = Gen(77);
    let inputs = sequence(&mut g, 4000, true);
    let mut f = Received::open(Some(20_833_333));
    let ((), stats) = transit_rt::testing::measure(|| {
        for i in &inputs {
            f.apply(*i);
        }
    });
    assert!(stats.is_zero(), "{stats:?}");
}
