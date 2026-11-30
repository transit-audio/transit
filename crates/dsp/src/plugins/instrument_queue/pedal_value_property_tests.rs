//! ADR 0059, Decision 1, "Pedals": a property-style test of delivery-time validation against an
//! independent reference model.
//!
//! Short command sequences over {press, down value, up value, release, CC 121, the panic, Stop, a
//! call, a call in sub-calls, a call in one-frame sub-calls, a skipped call}, frames from a small
//! set, run through the shared hosted queue as an adapter drives it. What a command is comes from
//! admission, not from the generator: a "down value" admitted while its pedal is up is a press. The
//! model keeps its own reservations with identities never reused (a counter), ties each value to
//! the reservation it was admitted under, and follows every event the queue hands, in order, as the
//! plug-in applies it. After every handed event it asserts:
//!
//! 1. a pedal the plug-in holds down has a live reservation (its press handed, its release not yet)
//!    that will release it, and a down-class value admitted before the panic or Stop is never
//!    handed after it; at the end, after a panic and enough calls, every pedal is up, every
//!    reservation has been released and the queue owns nothing;
//! 2. an up-class value is never handed while a reservation other than its own is live, and (time
//!    order) an old release never lifts a press admitted after the boundary that retired its own;
//! 3. ordinary playing is preserved: with admission in time order and no boundary, the queue hands
//!    exactly what the base's delivery hands, in the same call and sub-call at the same offset (the
//!    base's ordering modelled independently: offsets clamped to the call, then offset and arrival;
//!    a skipped call moves everything to offset 0 in arrival order), and with admission in time
//!    order every value admitted after the last boundary is handed (an implementation that drops
//!    every value fails both).
//!
//! It also checks after every command that the queue's own accounting holds (tokens, active
//! counts, ordinary slots) and, at the end, that every discarded value was counted exactly once.
//!
//! Coverage: every sequence of four commands over a 20-command alphabet (one pedal, frames 0, 2
//! and 3 of a 4-frame block: 160,000 sequences), with and without VST3's separation (3b), and
//! 20,000 sequences of 6 to 18 commands from a fixed-seed generator over three pedals on two
//! channels, frames up to 7 of an 8-frame block, both separations. Time order is reckoned per
//! block (a call, a skipped call, the panic and Stop start a new timeline, as they fall between
//! blocks). Sequences whose admissions are not in time order are run too, and asserted on 1 and on
//! the up-value half of 2 only. Finite enumeration is regression evidence, not a proof over all lengths; the argument for
//! all lengths is the token lifetime invariant (a token maps to its reservation until that ends,
//! and is reused only when no queued value holds it) and the sequential projection, both checked
//! here at every step.

use super::delivery::{Delivery, Item};
use crate::event::{Message, PluginEvent};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Debug)]
enum Cmd {
    /// Pedal `.0` of [`PEDALS`] gets value `.1` at frame `.2`.
    Val(usize, u8, u32),
    /// CC 121 on channel `.0` at frame `.1`.
    Reset(u8, u32),
    Panic,
    Stop,
    /// The pending block as one call.
    Call,
    /// The pending block as two sub-calls, split at `.0`.
    Sub(u32),
    /// The pending block as one-frame sub-calls.
    Ones,
    /// A skipped call.
    Skip,
}

const PEDALS: [(u8, u8); 3] = [(0, 64), (0, 66), (1, 64)];

#[derive(Clone, Copy, Debug)]
enum What {
    Press(usize),
    Release(usize),
    Value { owner: Option<usize>, down: bool, idx: usize },
}

#[derive(Clone, Debug)]
struct Res {
    p: usize,
    adm: usize,
    /// The native id the queue gave its press (its release carries the same).
    native: i32,
    handed: bool,
    released: bool,
    cancelled: bool,
    /// The admission counter of the boundary that retired it.
    retired: Option<usize>,
}

#[derive(Clone, Debug)]
struct Val {
    down: bool,
    /// Panics and Stops admitted before it.
    epoch: usize,
    adm: usize,
    seq: u64,
    queued: bool,
    delivered: bool,
    stop_dropped: bool,
    discarded: bool,
}

#[derive(Default)]
struct Model {
    res: Vec<Res>,
    latest_down: [bool; 3],
    open: [Option<usize>; 3],
    latest: [Option<usize>; 3],
    owed: [VecDeque<usize>; 3],
    by_seq: BTreeMap<u64, What>,
    vals: Vec<Val>,
    plugin_down: [bool; 3],
    adm: usize,
    epoch: usize,
    last_boundary: usize,
    boundaries: usize,
    fails: Vec<String>,
}

fn pedal_of(ch: u8, cc: u8) -> Option<usize> {
    PEDALS.iter().position(|&(c, n)| c == ch && n == cc)
}

impl Model {
    fn outstanding(&self, id: usize) -> bool {
        self.res.get(id).is_some_and(|r| !r.cancelled && !r.released)
    }

    fn live(&self, id: usize) -> bool {
        self.res.get(id).is_some_and(|r| r.handed && !r.released && !r.cancelled)
    }

    fn fail(&mut self, what: String) {
        if self.fails.len() < 8 {
            self.fails.push(what);
        }
    }

    /// Classifies an admitted pedal event from the model's own admission state.
    fn admitted(&mut self, p: usize, value: u8, seq: u64, native: i32) {
        self.adm += 1;
        let down = value >= 64;
        let what = if down && !self.latest_down[p] {
            let id = self.res.len();
            self.res.push(Res { p, adm: self.adm, native, handed: false, released: false, cancelled: false, retired: None });
            self.open[p] = Some(id);
            self.latest[p] = Some(id);
            self.latest_down[p] = true;
            What::Press(id)
        } else if !down && self.latest_down[p] {
            let id = self.open[p].take().unwrap_or(usize::MAX);
            self.latest_down[p] = false;
            What::Release(id)
        } else {
            let owner = if down { self.open[p] } else { self.latest[p].filter(|&id| self.outstanding(id)) };
            self.vals.push(Val {
                down,
                epoch: self.epoch,
                adm: self.adm,
                seq,
                queued: true,
                delivered: false,
                stop_dropped: false,
                discarded: false,
            });
            What::Value { owner, down, idx: self.vals.len() - 1 }
        };
        self.by_seq.insert(seq, what);
    }

    fn boundary(&mut self) {
        self.adm += 1;
        self.last_boundary = self.adm;
        self.boundaries += 1;
    }

    /// CC 121 on `ch`: its open presses get implied releases; every outstanding reservation of its
    /// pedals is retired.
    fn reset(&mut self, ch: u8) {
        self.boundary();
        for (p, &(c, _)) in PEDALS.iter().enumerate() {
            if c != ch {
                continue;
            }
            if let Some(id) = self.open[p].take() {
                self.owed[p].push_back(id);
            }
            self.latest_down[p] = false;
            for id in 0..self.res.len() {
                if self.res[id].p == p && self.outstanding(id) && self.res[id].retired.is_none() {
                    self.res[id].retired = Some(self.adm);
                }
            }
        }
    }

    /// The panic (and Stop's share): presses never handed are cancelled with their releases; every
    /// other open press is owed its release; every reservation is retired; values admitted so far
    /// lose their eligibility.
    fn panic(&mut self) {
        self.boundary();
        self.epoch += 1;
        for p in 0..PEDALS.len() {
            self.open[p] = None;
            self.latest_down[p] = false;
        }
        for id in 0..self.res.len() {
            if !self.outstanding(id) {
                continue;
            }
            let p = self.res[id].p;
            if !self.res[id].handed {
                self.res[id].cancelled = true;
                self.owed[p].retain(|&o| o != id);
                continue;
            }
            if self.res[id].retired.is_none() {
                self.res[id].retired = Some(self.adm);
            }
            let release_admitted = self.by_seq.values().any(|w| matches!(w, What::Release(r) if *r == id));
            if !release_admitted && !self.owed[p].contains(&id) {
                self.owed[p].push_back(id);
            }
        }
    }

    /// After a call: a value no longer queued and never handed was discarded.
    fn settle(&mut self, q: &Delivery) {
        for v in &mut self.vals {
            if v.queued && !q.items().iter().any(|it| it.seq == v.seq) {
                v.queued = false;
                v.discarded = !v.delivered;
            }
        }
    }

    fn stop(&mut self) {
        self.panic();
        for v in &mut self.vals {
            if v.queued && v.down {
                v.queued = false;
                v.stop_dropped = true;
            }
        }
    }

    /// One handed event, as the plug-in applies it; the invariants after it.
    fn handed(&mut self, it: &Item, in_order: bool) {
        let Message::Control { cc, value } = it.event.message else { return };
        let ch = it.event.channel & 0x0F;
        if cc == 121 {
            for (p, &(c, _)) in PEDALS.iter().enumerate() {
                if c == ch {
                    self.plugin_down[p] = false;
                }
            }
            return;
        }
        let Some(p) = pedal_of(ch, cc) else { return };
        match self.by_seq.get(&it.seq).copied() {
            Some(What::Press(id)) => {
                if self.res[id].cancelled {
                    self.fail(format!("a cancelled press {id} was handed"));
                }
                self.res[id].handed = true;
            }
            Some(What::Release(id)) => self.release(p, id, in_order),
            Some(What::Value { owner, down, idx }) => {
                self.vals[idx].queued = false;
                self.vals[idx].delivered = true;
                if down {
                    if self.vals[idx].epoch != self.epoch {
                        self.fail(format!("a down value admitted before the panic or Stop was handed after it ({value})"));
                    }
                    if !owner.is_some_and(|o| self.live(o)) {
                        self.fail(format!("a down value {value} was handed outside its reservation's interval (owner {owner:?})"));
                    }
                } else {
                    let other = (0..self.res.len()).find(|&id| self.res[id].p == p && Some(id) != owner && self.live(id));
                    if let Some(o) = other {
                        self.fail(format!("an up value {value} was handed while reservation {o} was live (owner {owner:?})"));
                    }
                }
            }
            None => {
                // A release the queue generated: implied by CC 121 or owed at the panic or Stop.
                if value >= 64 {
                    self.fail(format!("a generated down event {value}"));
                }
                match self.owed[p].iter().position(|&id| self.res[id].native == it.native) {
                    Some(k) => {
                        let id = self.owed[p].remove(k).unwrap_or(usize::MAX);
                        self.release(p, id, in_order);
                    }
                    None => self.fail(format!("a generated release of pedal {p} that nothing owed")),
                }
            }
        }
        self.plugin_down[p] = value >= 64;
        for q in 0..PEDALS.len() {
            if self.plugin_down[q] && !(0..self.res.len()).any(|id| self.res[id].p == q && self.live(id)) {
                self.fail(format!("pedal {q} is down with no live reservation"));
            }
        }
    }

    fn release(&mut self, p: usize, id: usize, in_order: bool) {
        let Some(r) = self.res.get(id).cloned() else {
            self.fail(format!("a release of an unknown reservation {id}"));
            return;
        };
        if r.released || r.cancelled || !r.handed {
            self.fail(format!("reservation {id} released twice, cancelled or before its press"));
        }
        if in_order && let Some(b) = r.retired {
            let lifted = (0..self.res.len()).find(|&o| o != id && self.res[o].p == p && self.res[o].adm > b && self.live(o));
            if let Some(o) = lifted {
                self.fail(format!("reservation {id}'s old release lifted {o}, pressed after the boundary that retired it"));
            }
        }
        if let Some(r) = self.res.get_mut(id) {
            r.released = true;
        }
    }
}

/// Where and what was handed: (call, sub-call, offset in the call, arrival number).
type Handed = (u32, usize, u32, u64);

/// The base's delivery for ordinary playing, modelled independently: (offset, arrival) per event,
/// and what it hands with its coordinates.
#[derive(Default)]
struct Base {
    items: Vec<(u32, u64)>,
    out: Vec<Handed>,
    calls: u32,
}

impl Base {
    fn admit(&mut self, offset: u32, seq: u64) {
        self.items.push((offset, seq));
    }
    fn call(&mut self, frames: u32, ends: &[u32]) {
        for it in &mut self.items {
            it.0 = it.0.min(frames - 1);
        }
        let k = self.calls;
        self.calls += 1;
        for (j, &end) in ends.iter().enumerate() {
            let mut now: Vec<(u32, u64)> = self.items.iter().copied().filter(|it| it.0 < end).collect();
            now.sort_unstable();
            self.out.extend(now.iter().map(|it| (k, j, it.0, it.1)));
            self.items.retain(|it| it.0 >= end);
        }
        self.skip();
    }
    fn skip(&mut self) {
        for it in &mut self.items {
            it.0 = 0;
        }
    }
}

fn ev(ch: u8, cc: u8, value: u8) -> PluginEvent {
    PluginEvent { channel: ch, note_id: PluginEvent::NO_ID, message: Message::Control { cc, value } }
}

/// What a sequence exercised: in time order, values handed, values discarded.
#[derive(Default)]
struct Seen {
    sequences: usize,
    in_order: usize,
    handed: u64,
    discarded: u64,
}

/// Runs one sequence; what failed, if anything.
fn run(cmds: &[Cmd], frames: u32, separate: bool, seen: &mut Seen) -> Option<String> {
    let mut q = Delivery::new(separate);
    let mut m = Model::default();
    let mut base = Base::default();
    // Time order within a block, and whether any boundary occurred.
    let (mut in_order, mut last_frame) = (true, 0u32);
    for c in cmds {
        if let Cmd::Val(_, _, f) | Cmd::Reset(_, f) = *c {
            in_order &= f >= last_frame;
            last_frame = f;
        }
        // A call, a skipped call, the panic and Stop fall between blocks: what is admitted after
        // them starts a new timeline.
        if matches!(c, Cmd::Call | Cmd::Sub(_) | Cmd::Ones | Cmd::Skip | Cmd::Panic | Cmd::Stop) {
            last_frame = 0;
        }
    }
    let mut delivered: Vec<Handed> = Vec::new();
    let step = |q: &mut Delivery, m: &mut Model, base: &mut Base, delivered: &mut Vec<Handed>, c: Cmd| {
        match c {
            Cmd::Val(p, v, f) => {
                let (ch, n) = PEDALS[p];
                assert!(q.admit(f, &ev(ch, n, v)), "admitted");
                let it = q.items().iter().max_by_key(|it| it.seq).copied();
                let (seq, native) = it.map_or((0, PluginEvent::NO_ID), |it| (it.seq, it.native));
                m.admitted(p, v, seq, native);
                base.admit(f, seq);
            }
            Cmd::Reset(ch, f) => {
                assert!(q.admit(f, &ev(ch, 121, 0)));
                m.reset(ch);
            }
            Cmd::Panic => {
                m.panic();
                q.all_notes_off();
            }
            Cmd::Stop => {
                m.stop();
                q.all_notes_off();
                q.reset();
            }
            Cmd::Skip => {
                q.carry();
                base.skip();
            }
            Cmd::Call | Cmd::Sub(_) | Cmd::Ones => {
                let ends: Vec<u32> = match c {
                    Cmd::Sub(s) if s > 0 && s < frames => vec![s, frames],
                    Cmd::Ones => (1..=frames).collect(),
                    _ => vec![frames],
                };
                q.prepare(frames);
                for (j, &end) in ends.iter().enumerate() {
                    let batch = q.batch(end).to_vec();
                    for it in &batch {
                        m.handed(it, in_order);
                        if m.by_seq.contains_key(&it.seq) {
                            delivered.push((base.calls, j, it.offset, it.seq));
                        }
                    }
                    q.finish(true);
                }
                q.carry();
                m.settle(q);
                base.call(frames, &ends);
            }
        }
        if let Err(e) = q.check_invariants() {
            m.fail(format!("queue accounting after {c:?}: {e}"));
        }
    };
    for &c in cmds {
        step(&mut q, &mut m, &mut base, &mut delivered, c);
    }
    let boundaries = m.boundaries;
    let last_boundary = m.last_boundary;
    // Drain: enough calls, the panic, enough calls.
    for c in [Cmd::Call, Cmd::Call, Cmd::Panic, Cmd::Call, Cmd::Call] {
        step(&mut q, &mut m, &mut base, &mut delivered, c);
    }
    if m.plugin_down.iter().any(|&d| d) {
        m.fail("a pedal is still down after the panic".into());
    }
    if (0..m.res.len()).any(|id| m.live(id)) {
        m.fail("a reservation is still live after the panic".into());
    }
    if q.ledger().outstanding() != 0 || !q.items().is_empty() || q.ordinary() != 0 || q.values().tokens_in_use() != 0 {
        m.fail("the queue still owns something after the panic".into());
    }
    let admitted = m.vals.len() as u64;
    let handed = m.vals.iter().filter(|v| v.delivered).count() as u64;
    let stop = m.vals.iter().filter(|v| v.stop_dropped).count() as u64;
    let discarded = m.vals.iter().filter(|v| v.discarded).count() as u64;
    if q.discarded() != discarded || admitted != handed + stop + discarded {
        m.fail(format!(
            "discarded {} ({discarded} seen leaving unhanded), {admitted} values admitted, {handed} handed, {stop} dropped at Stop",
            q.discarded()
        ));
    }
    if in_order {
        for v in &m.vals {
            if v.adm > last_boundary && !v.delivered && !v.stop_dropped {
                m.fail("a value admitted in time order after the last boundary was not handed".into());
                break;
            }
        }
        if boundaries == 0 && !separate {
            // The base's trace for the sequence itself (the drain adds only a panic's releases).
            let n = base.out.len();
            if delivered.get(..n) != Some(&base.out[..]) {
                m.fail(format!("ordinary playing differs from the base: {:?} against {:?}", delivered, base.out));
            }
        }
    }
    seen.sequences += 1;
    seen.in_order += usize::from(in_order);
    seen.handed += handed;
    seen.discarded += discarded;
    if m.fails.is_empty() { None } else { Some(m.fails.join("; ")) }
}

fn alphabet_small() -> Vec<Cmd> {
    let mut a = Vec::new();
    for v in [127u8, 100, 30, 0] {
        for f in [0u32, 2, 3] {
            a.push(Cmd::Val(0, v, f));
        }
    }
    for f in [0u32, 2, 3] {
        a.push(Cmd::Reset(0, f));
    }
    a.extend([Cmd::Panic, Cmd::Stop, Cmd::Call, Cmd::Sub(2), Cmd::Skip]);
    a
}

#[test]
fn every_four_command_sequence_keeps_the_pedal_invariants() {
    let a = alphabet_small();
    assert_eq!(a.len(), 20);
    let mut seen = Seen::default();
    for separate in [false, true] {
        for i in 0..a.len().pow(4) {
            let cmds: Vec<Cmd> = (0..4).map(|d| a[i / a.len().pow(d) % a.len()]).collect();
            if let Some(f) = run(&cmds, 4, separate, &mut seen) {
                panic!("separate {separate}, {cmds:?}: {f}");
            }
        }
    }
    eprintln!("sequences {}, in time order {}, values handed {}, discarded {}", seen.sequences, seen.in_order, seen.handed, seen.discarded);
    assert_eq!(seen.sequences, 2 * 160_000);
    assert!(seen.handed > 0 && seen.discarded > 0 && seen.in_order > 0 && seen.in_order < seen.sequences);
}

/// A fixed-seed xorshift generator (no clock).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn generated_sequences_keep_the_pedal_invariants() {
    let mut rng = Rng(0x5EED_0059_0F0F_1234);
    let frames = [0u32, 1, 2, 3, 5, 7];
    let values = [127u8, 100, 64, 63, 30, 0];
    let mut seen = Seen::default();
    for k in 0..20_000 {
        let len = 6 + rng.below(13);
        let cmds: Vec<Cmd> = (0..len)
            .map(|_| match rng.below(20) {
                0..=10 => Cmd::Val(rng.below(3), values[rng.below(6)], frames[rng.below(6)]),
                11 => Cmd::Reset(rng.below(2) as u8, frames[rng.below(6)]),
                12 => Cmd::Panic,
                13 => Cmd::Stop,
                14 | 15 => Cmd::Call,
                16 => Cmd::Sub(1 + rng.below(7) as u32),
                17 => Cmd::Ones,
                _ => Cmd::Skip,
            })
            .collect();
        let separate = k % 2 == 1;
        if let Some(f) = run(&cmds, 8, separate, &mut seen) {
            panic!("sequence {k}, separate {separate}, {cmds:?}: {f}");
        }
    }
    eprintln!("sequences {}, in time order {}, values handed {}, discarded {}", seen.sequences, seen.in_order, seen.handed, seen.discarded);
    assert!(seen.handed > 0 && seen.discarded > 0 && seen.in_order > 0 && seen.in_order < seen.sequences);
}
